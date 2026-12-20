//! Recover a private adaptive experiment from exact accepted Run records.
use super::{Planned, invalid, write_json};
use crate::{
    object::ObjectId,
    run_store::{RunReceipt, RunStore},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::Path,
};
use uuid::Uuid;

pub(super) fn acquire(root: &Path) -> io::Result<fs::File> {
    let root = Dir::open_ambient_dir(root, ambient_authority())?;
    let lock = root
        .open_with(
            "experiment.lock",
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .follow(FollowSymlinks::No),
        )?
        .into_std();
    if !lock.metadata()?.is_file() {
        return invalid("adaptive ledger lease is not an ordinary file");
    }
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("adaptive ledger already has a writer: {e}"),
        )
    })?;
    Ok(lock)
}

/// Reclaim only a verified probe's privately materialized checkout. The
/// pinned composition, receipts, bounded logs and declared artifacts stay.
pub(super) fn discard_capture(root: &Path, id: Uuid) -> io::Result<()> {
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("experimental ledger needs a parent"))?;
    let name = root
        .file_name()
        .ok_or_else(|| io::Error::other("experimental ledger needs a name"))?;
    let root = Dir::open_ambient_dir(parent, ambient_authority())?.open_dir_nofollow(name)?;
    let runs = root.open_dir_nofollow("runtime")?;
    let run = runs.open_dir_nofollow(id.to_string())?;
    let mut owner = run
        .open_with(
            "owner.lock",
            OpenOptions::new()
                .read(true)
                .write(true)
                .follow(FollowSymlinks::No),
        )?
        .into_std();
    let metadata = owner.metadata()?;
    if !metadata.is_file() || metadata.len() != crate::owned_run::OWNED_LAUNCH.len() as u64 {
        return invalid("experimental Run has no ordinary ownership marker");
    }
    fs2::FileExt::try_lock_exclusive(&owner)?;
    let mut marker = [0; crate::owned_run::OWNED_LAUNCH.len()];
    owner.read_exact(&mut marker)?;
    if &marker != crate::owned_run::OWNED_LAUNCH {
        return invalid("experimental Run has an unknown ownership marker");
    }
    match run.symlink_metadata("source") {
        Ok(metadata) if metadata.is_dir() => run.remove_dir_all("source"),
        Ok(_) => invalid("experimental checkout is not an ordinary directory"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn metadata(path: &Path, limit: u64) -> io::Result<Value> {
    let file = crate::io::open_regular_nofollow(path)?;
    serde_json::from_slice(&crate::io::read_bounded(file, limit)?).map_err(io::Error::other)
}

pub(super) fn check_plan(root: &Path, expected: &Value, budget: u32) -> io::Result<()> {
    let mut stored = metadata(&root.join("PLAN.json"), 256 << 10)?;
    let mut expected = expected.clone();
    let prior = stored
        .get("budget")
        .and_then(Value::as_u64)
        .ok_or_else(|| io::Error::other("adaptive plan lacks its budget"))?;
    if prior == 0 || u64::from(budget) < prior {
        return invalid("resuming an adaptive ledger cannot lower its original Run budget");
    }
    stored["budget"] = Value::Null;
    expected["budget"] = Value::Null;
    if stored != expected {
        return invalid("adaptive ledger does not match the exact independently supplied plan");
    }
    Ok(())
}

fn probe_data(row: &Planned, names: &[String]) -> Value {
    json!({
        "schema":1,"mask":format!("{:016x}", row.mask),"selected":names,
        "identity":row.pipeline.history.to_string(),
        "effective_content":row.pipeline.content.to_string(),
    })
}

pub(super) fn record_probe(root: &Path, row: &Planned, names: &[String]) -> io::Result<()> {
    let path = root.join(format!("PROBE-{:016x}.json", row.mask));
    let expected = probe_data(row, names);
    match metadata(&path, 32 << 10) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => write_json(&path, &expected),
        Ok(actual) if actual == expected => Ok(()),
        Ok(_) => {
            invalid("retained probe does not match the independently reconstructed composition")
        }
        Err(error) => Err(error),
    }
}

pub(super) fn known_probes(
    root: &Path,
    all: u64,
    budget: u32,
    plan: impl Fn(u64) -> io::Result<Planned>,
    names: impl Fn(u64) -> Vec<String>,
) -> io::Result<BTreeMap<ObjectId, Planned>> {
    let mut probes = BTreeMap::new();
    for (index, item) in fs::read_dir(root)?.enumerate() {
        // An admitted Run may contribute one probe. Allow unrelated ledger
        // bookkeeping separately, without imposing the old fixed probe ceiling.
        if index as u64 >= u64::from(budget) + 1024 {
            return invalid("adaptive ledger directory exceeds its entry budget");
        }
        let item = item?;
        let leaf = item.file_name();
        let Some(key) = leaf
            .to_str()
            .and_then(|name| name.strip_prefix("PROBE-"))
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        if probes.len() as u64 >= u64::from(budget) {
            return invalid("adaptive ledger has more probes than the admitted Run budget");
        }
        let mask = u64::from_str_radix(key, 16).map_err(io::Error::other)?;
        if key != format!("{mask:016x}") || mask == 0 || mask == all || mask & !all != 0 {
            return invalid("adaptive ledger has an invalid probe mask");
        }
        let current = plan(mask)?;
        let actual = metadata(&item.path(), 32 << 10)?;
        if actual != probe_data(&current, &names(mask))
            || probes.insert(current.pipeline.history, current).is_some()
        {
            return invalid("adaptive ledger probe is inconsistent or duplicated");
        }
    }
    Ok(probes)
}

pub(super) fn verify_receipt(row: &Planned, receipt: &RunReceipt) -> io::Result<()> {
    let expected = row.pipeline.history.to_string();
    if receipt.full_coverage
        || receipt.history != expected
        || receipt.content != row.pipeline.content.to_string()
        || receipt.pipeline != row.pipeline.pipeline.to_string()
        || receipt.config != row.pipeline.config.to_string()
        || receipt
            .impact
            .as_ref()
            .and_then(|x| x.get("composition_experiment"))
            .and_then(Value::as_str)
            != Some(expected.as_str())
    {
        return invalid("adaptive Run has an unexpected scope or identity");
    }
    Ok(())
}

pub(super) fn visit_retained_runs(
    store: &RunStore,
    probes: &BTreeMap<ObjectId, Planned>,
    budget: u32,
    mut visit: impl FnMut(u64, RunReceipt) -> io::Result<()>,
) -> io::Result<()> {
    let conn = store.connection()?;
    let mut ask = conn
        .prepare("SELECT id FROM runs ORDER BY id LIMIT ?1")
        .map_err(crate::repository::sql_error)?;
    let ids = ask
        .query_map([i64::from(budget) + 1], |row| row.get::<_, String>(0))
        .map_err(crate::repository::sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(crate::repository::sql_error)?;
    if ids.len() as u64 > u64::from(budget) {
        return invalid("retained adaptive ledger has already used more than the total Run budget");
    }
    for id in ids {
        let id = id.parse::<Uuid>().map_err(io::Error::other)?;
        let mut receipt = store.receipt(id)?;
        let probe = probes
            .get(&receipt.history.parse().map_err(io::Error::other)?)
            .ok_or_else(|| {
                io::Error::other("retained adaptive Run has no independently checked probe")
            })?;
        verify_receipt(probe, &receipt)?;
        if matches!(receipt.state.as_str(), "planned" | "running") {
            receipt = store.recover_interrupted(id)?;
            verify_receipt(probe, &receipt)?;
            if matches!(receipt.state.as_str(), "planned" | "running") {
                return invalid("retained adaptive Run still lacks a terminal receipt");
            }
        }
        visit(probe.mask, receipt)?;
    }
    Ok(())
}

pub(super) fn prove_report(path: &Path, report: &super::CompositionReport) -> io::Result<()> {
    let expected = serde_json::to_value(report).map_err(io::Error::other)?;
    // The independently derived report supplies its own admissible size
    // instead of imposing a fixed ceiling on resuming larger experiments.
    let limit = serde_json::to_vec_pretty(&expected)
        .map_err(io::Error::other)?
        .len() as u64;
    match metadata(path, limit.max(4 << 20)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => write_json(path, report),
        Ok(actual) if actual == expected => Ok(()),
        Ok(_) => invalid("existing adaptive report differs from recomputed evidence"),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pipeline::{Pipeline, PipelinePlan},
        run_store::RunScope,
        snapshot_identity::Snapshot,
    };
    use std::process::Command;

    #[test]
    fn compact_capture_checks_ownership_and_preserves_independent_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("ledger");
        let id = Uuid::new_v4();
        let run = root.join("runtime").join(id.to_string());
        let source = run.join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("tracked"), b"discard after verification").unwrap();
        let log = run.join("probe.log");
        fs::write(&log, b"retain exact failure or success evidence").unwrap();
        let outside = temp.path().join("unrelated");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"never inside capture").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, source.join("link")).unwrap();

        let owner = run.join("owner.lock");
        fs::write(&owner, b"unrecognized run").unwrap();
        assert!(discard_capture(&root, id).is_err());
        assert!(source.join("tracked").exists());
        fs::write(&owner, crate::owned_run::OWNED_LAUNCH).unwrap();
        discard_capture(&root, id).unwrap();
        discard_capture(&root, id).unwrap();
        assert!(!source.exists());
        assert_eq!(
            fs::read(log).unwrap(),
            b"retain exact failure or success evidence"
        );
        assert_eq!(
            fs::read(outside.join("keep")).unwrap(),
            b"never inside capture"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &source).unwrap();
            assert!(discard_capture(&root, id).is_err());
            assert_eq!(
                fs::read(outside.join("keep")).unwrap(),
                b"never inside capture"
            );
        }
    }

    fn fixture() -> Planned {
        let definition =
            Pipeline::parse("schema=1\nname='probe'\n[[tasks]]\nname='check'\nargv=['true']\n")
                .unwrap();
        let history = ObjectId([1; 32]);
        let content = ObjectId([2; 32]);
        Planned {
            mask: 1,
            snapshot: Snapshot {
                id: ObjectId([3; 32]),
                content,
                project: Uuid::from_u128(15),
                manifest: ObjectId([4; 32]),
                parents: Vec::new(),
                pins: Vec::new(),
            },
            pipeline: PipelinePlan {
                pipeline: definition.identity().unwrap(),
                order: definition.order().unwrap(),
                definition,
                config: ObjectId([5; 32]),
                history,
                content,
            },
        }
    }

    #[test]
    fn reserved_probe_child() {
        let Some(root) = std::env::var_os("RAVEL_ADAPTIVE_TEST_PROCESS_CUT") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        let _lease = acquire(&root).unwrap();
        let probe = fixture();
        record_probe(&root, &probe, &["app".to_owned()]).unwrap();
        let store = RunStore::open(&root, true).unwrap();
        let _owner = store
            .begin_owned_execution(
                &probe.pipeline,
                RunScope::Composition(probe.pipeline.history),
                None,
                None,
            )
            .unwrap();
        // Exit after the Run reservation is durable, before any task starts.
        std::process::exit(73);
    }

    #[test]
    fn an_owner_exit_recovers_the_exact_probe_without_reexecuting_it() {
        let root = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_bisect::composition::ledger::tests::reserved_probe_child",
            ])
            .env("RAVEL_ADAPTIVE_TEST_PROCESS_CUT", root.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(73));
        let _lease = acquire(root.path()).unwrap();
        let probes = known_probes(
            root.path(),
            3,
            3,
            |_| Ok(fixture()),
            |_| vec!["app".to_owned()],
        )
        .unwrap();
        let store = RunStore::open(root.path(), false).unwrap();
        let mut runs = Vec::new();
        visit_retained_runs(&store, &probes, 3, |mask, receipt| {
            runs.push((mask, receipt));
            Ok(())
        })
        .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, 1);
        assert_eq!(runs[0].1.state, "interrupted");
        assert!(!runs[0].1.full_coverage);
        assert_eq!(runs[0].1.history, fixture().pipeline.history.to_string());
        assert_eq!(store.recent(3).unwrap().len(), 1);
    }
}
