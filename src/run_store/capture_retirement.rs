//! Explicit retirement of only one successful Run's private capture.
//! Immutable artifacts, logs, the Run, and checked-out repositories stay put.
use super::RunStore;
use crate::{object::ObjectId, restore::open_directory};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rustix::fs::{AtFlags, RenameFlags, StatxFlags, renameat_with, statx};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    path::Path,
};
use uuid::Uuid;

const SOURCE: &str = "source";
const RETIRING: &str = "source-retiring";
const INTENT: &str = "source-retirement.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureIdentity {
    mount: u64,
    inode: u64,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    schema: u8,
    run: Uuid,
    history: String,
    pipeline: String,
    source: CaptureIdentity,
}

#[derive(Debug, Serialize)]
pub struct CaptureRetirement {
    pub run: Uuid,
    pub history: String,
    pub pipeline: String,
    pub retained_artifacts: Vec<String>,
    pub status: &'static str,
    pub verified_artifacts: bool,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn identity(dir: &Dir) -> io::Result<CaptureIdentity> {
    let wanted = StatxFlags::MNT_ID | StatxFlags::INO;
    let found = statx(dir, "", AtFlags::EMPTY_PATH, wanted)?;
    if found.stx_mask & wanted.bits() != wanted.bits() {
        return Err(invalid(
            "cannot prove capture mount and inode on this kernel",
        ));
    }
    Ok(CaptureIdentity {
        mount: found.stx_mnt_id,
        inode: found.stx_ino,
    })
}

fn optional(root: &Dir, name: &str) -> io::Result<Option<(Dir, CaptureIdentity)>> {
    match open_directory(root.try_clone()?, name) {
        Ok(directory) => {
            let id = identity(&directory)?;
            Ok(Some((directory, id)))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_intent(dir: &Dir) -> io::Result<Option<Intent>> {
    match dir.open_with(
        INTENT,
        OpenOptions::new().read(true).follow(FollowSymlinks::No),
    ) {
        Ok(file) => {
            let bytes = crate::io::read_bounded(file.into_std(), 4096)?;
            let data: Intent = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if data.schema != 1
                || !data
                    .history
                    .parse::<ObjectId>()
                    .is_ok_and(|id| id.to_string() == data.history)
                || !data
                    .pipeline
                    .parse::<ObjectId>()
                    .is_ok_and(|id| id.to_string() == data.pipeline)
            {
                return Err(invalid("unrecognized capture retirement intent"));
            }
            Ok(Some(data))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn persist_intent(dir: &Dir, record: &Intent) -> io::Result<()> {
    let candidate = format!("source-retirement-{}.tmp", Uuid::new_v4());
    let result = (|| {
        let mut file =
            dir.open_with(&candidate, OpenOptions::new().write(true).create_new(true))?;
        serde_json::to_writer(&mut file, record).map_err(io::Error::other)?;
        file.flush()?;
        file.into_std().sync_all()?;
        renameat_with(dir, &candidate, dir, INTENT, RenameFlags::NOREPLACE)?;
        dir.open(".")?.into_std().sync_all()
    })();
    if result.is_err() {
        let _ = dir.remove_file(&candidate);
    }
    result
}

fn clear_private(dir: &Dir, mount: u64, depth: usize) -> io::Result<()> {
    if depth > 256 || identity(dir)?.mount != mount {
        return Err(invalid(
            "capture cleanup crosses its directory or mount boundary",
        ));
    }
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("capture contains a non-UTF-8 name"))?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let nested = open_directory(dir.try_clone()?, name)?;
            clear_private(&nested, mount, depth + 1)?;
            drop(nested);
            dir.remove_dir(name)?;
        } else if kind.is_file() || kind.is_symlink() {
            // Unlink the entry itself. A link is never a traversal route.
            dir.remove_file(name)?;
        } else {
            return Err(invalid("capture contains an unsupported nonordinary entry"));
        }
    }
    Ok(())
}

impl RunStore {
    /// Dry-run by default; only an exact source and definition may be retired.
    pub fn retire_capture(
        &self,
        run: Uuid,
        history: ObjectId,
        pipeline: ObjectId,
        apply: bool,
    ) -> io::Result<CaptureRetirement> {
        self.retire_capture_with(run, history, pipeline, apply, |_| Ok(()))
    }

    fn retire_capture_with(
        &self,
        run: Uuid,
        history: ObjectId,
        pipeline: ObjectId,
        apply: bool,
        mut step: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<CaptureRetirement> {
        let runtime = Dir::open_ambient_dir(self.root(), ambient_authority())?;
        let owned = open_directory(runtime, &run.to_string())?;
        let mut owner = owned
            .open_with(
                "owner.lock",
                OpenOptions::new()
                    .read(true)
                    .write(apply)
                    .follow(FollowSymlinks::No),
            )?
            .into_std();
        if apply {
            fs2::FileExt::try_lock_exclusive(&owner)?;
        }
        let mut ownership = [0; crate::owned_run::OWNED_LAUNCH.len()];
        owner.read_exact(&mut ownership)?;
        if &ownership != crate::owned_run::OWNED_LAUNCH || !owner.metadata()?.is_file() {
            return Err(invalid(
                "Run does not have the expected owned capture record",
            ));
        }
        let receipt = self.receipt(run)?;
        if receipt.history != history.to_string()
            || receipt.pipeline != pipeline.to_string()
            || receipt.state != "succeeded"
            || !receipt.full_coverage
            || receipt.cache_of.is_some()
            || !receipt.task_replays.is_empty()
            || receipt.attempts.iter().any(|a| a.state != "succeeded")
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "retirement requires the exact successful fresh complete Run",
            ));
        }
        let expected_tasks: BTreeSet<_> = self
            .definition(run)?
            .tasks
            .into_iter()
            .filter(|task| !task.outputs.is_empty())
            .map(|task| task.name)
            .collect();
        let outputs = self.run_artifacts(run)?;
        let mut observed = BTreeSet::new();
        let mut artifacts = BTreeSet::new();
        for (task, artifact) in outputs {
            if !observed.insert(task) {
                return Err(invalid("duplicate Run artifact provenance"));
            }
            artifacts.insert(artifact.id);
        }
        if observed != expected_tasks {
            return Err(invalid(
                "Run artifact provenance does not cover the exact output tasks",
            ));
        }
        let mut report = CaptureRetirement {
            run,
            history: receipt.history,
            pipeline: receipt.pipeline,
            retained_artifacts: artifacts.iter().cloned().collect(),
            status: "absent",
            verified_artifacts: false,
        };
        let previous = read_intent(&owned)?;
        let source = optional(&owned, SOURCE)?;
        let retiring = optional(&owned, RETIRING)?;
        if previous.as_ref().is_some_and(|record| {
            record.run != run
                || record.history != history.to_string()
                || record.pipeline != pipeline.to_string()
        }) {
            return Err(invalid(
                "capture retirement journal belongs to a different Run",
            ));
        }
        let (current, key) = match (source, retiring) {
            (Some(capture), None) => (capture, SOURCE),
            (None, Some(capture)) if previous.is_some() => (capture, RETIRING),
            (None, None) => {
                if previous.is_some() {
                    report.status = "retired";
                }
                return Ok(report);
            }
            _ => return Err(invalid("unrecognized or competing capture directories")),
        };
        let record = Intent {
            schema: 1,
            run,
            history: history.to_string(),
            pipeline: pipeline.to_string(),
            source: current.1,
        };
        if previous.as_ref().is_some_and(|old| *old != record)
            || current.1.mount != identity(&owned)?.mount
        {
            return Err(invalid(
                "private Run capture identity changed before retirement",
            ));
        }
        report.status = if key == SOURCE { "ready" } else { "pending" };
        if !apply {
            return Ok(report);
        }
        for id in artifacts {
            self.verify_artifact(id.parse().map_err(io::Error::other)?)?;
        }
        report.verified_artifacts = true;
        if previous.is_none() {
            persist_intent(&owned, &record)?;
            step("intent-durable")?;
        }
        if key == SOURCE {
            renameat_with(&owned, SOURCE, &owned, RETIRING, RenameFlags::NOREPLACE)?;
            owned.open(".")?.into_std().sync_all()?;
            step("source-detached")?;
        }
        let (retiring, actual) = optional(&owned, RETIRING)?
            .ok_or_else(|| invalid("prepared Run capture disappeared"))?;
        if actual != record.source {
            return Err(invalid(
                "retiring Run capture is not the recorded directory",
            ));
        }
        clear_private(&retiring, record.source.mount, 0)?;
        drop(retiring);
        owned.remove_dir(Path::new(RETIRING))?;
        owned.open(".")?.into_std().sync_all()?;
        report.status = "retired";
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{Pipeline, PipelinePlan};
    use std::{fs, process::Command};

    fn plan(exit: u8) -> PipelinePlan {
        let definition = Pipeline::parse(&format!(
            "schema=1\nname='retire'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','printf exact > out.txt; printf trace; exit {exit}']\noutputs=['out.txt']\n"
        )).unwrap();
        PipelinePlan {
            pipeline: definition.identity().unwrap(),
            definition,
            config: ObjectId([3; 32]),
            history: ObjectId([5; 32]),
            content: ObjectId([7; 32]),
            order: vec!["build".into()],
        }
    }

    fn materialize(into: &Path) -> io::Result<()> {
        fs::create_dir(into)?;
        fs::write(into.join("private-input.txt"), b"not a retained artifact")
    }

    #[test]
    fn process_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_RETIRE_META") else {
            return;
        };
        let stage = std::env::var("RAVEL_TEST_RETIRE_STEP").unwrap();
        let id = std::env::var("RAVEL_TEST_RETIRE_ID")
            .unwrap()
            .parse()
            .unwrap();
        let store = RunStore::open(Path::new(&root), false).unwrap();
        let plan = plan(0);
        let _ = store.retire_capture_with(id, plan.history, plan.pipeline, true, |cut| {
            if cut == stage {
                std::process::exit(73);
            }
            Ok(())
        });
        panic!("fixture did not reach the requested process cut");
    }

    #[test]
    fn exact_successful_source_retirement_resumes_after_both_durable_cuts() {
        for stage in ["intent-durable", "source-detached"] {
            let temp = tempfile::tempdir().unwrap();
            let store = RunStore::open(temp.path(), true).unwrap();
            let plan = plan(0);
            let done = store.run_trusted_host(&plan, materialize).unwrap();
            let dir = store.root().join(done.id.to_string());
            let output = store.run_artifacts(done.id).unwrap()[0]
                .1
                .id
                .parse()
                .unwrap();
            assert!(dir.join("source/private-input.txt").is_file());
            assert_eq!(
                store
                    .retire_capture(done.id, plan.history, plan.pipeline, false)
                    .unwrap()
                    .status,
                "ready"
            );
            assert!(
                store
                    .retire_capture(done.id, ObjectId([9; 32]), plan.pipeline, true)
                    .is_err()
            );
            let cut = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "run_store::capture_retirement::tests::process_child",
                ])
                .env("RAVEL_TEST_RETIRE_META", temp.path())
                .env("RAVEL_TEST_RETIRE_STEP", stage)
                .env("RAVEL_TEST_RETIRE_ID", done.id.to_string())
                .output()
                .unwrap();
            assert_eq!(cut.status.code(), Some(73), "{cut:?}");
            let state = store
                .retire_capture(done.id, plan.history, plan.pipeline, true)
                .unwrap();
            assert_eq!((state.status, state.verified_artifacts), ("retired", true));
            assert!(!dir.join(SOURCE).exists() && !dir.join(RETIRING).exists());
            assert!(dir.join(INTENT).is_file());
            assert_eq!(store.receipt(done.id).unwrap().state, "succeeded");
            store.verify_artifact(output).unwrap();
            let again = store
                .retire_capture(done.id, plan.history, plan.pipeline, true)
                .unwrap();
            assert_eq!(again.status, "retired");
            assert!(dir.join("owner.lock").is_file());
        }
    }

    #[test]
    fn failed_run_capture_and_output_diagnostics_remain_available() {
        let temp = tempfile::tempdir().unwrap();
        let store = RunStore::open(temp.path(), true).unwrap();
        let plan = plan(7);
        let failed = store.run_trusted_host(&plan, materialize).unwrap();
        assert_eq!(failed.state, "failed");
        let owned = store.root().join(failed.id.to_string());
        assert!(
            store
                .retire_capture(failed.id, plan.history, plan.pipeline, true)
                .is_err()
        );
        assert!(owned.join("source/private-input.txt").is_file());
        assert!(!owned.join(INTENT).exists());
    }
}
