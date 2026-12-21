//! A cacheable input view derived from one exact composed Project Snapshot.
//! Omitted components are never opened or made visible to the runner.
use crate::{
    io::publish_new,
    materialize::{PATH_BUDGET, ScopedInputs},
    object::ObjectId,
    path::RepoPath,
    project::{Project, bindings},
    repository::Repository,
    snapshots::{SnapshotSelector, bound_repository},
};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};
use uuid::Uuid;

pub(crate) struct ProjectInputs {
    pub(crate) identity: ObjectId,
    project: Uuid,
    mounts: BTreeMap<String, (Repository, ScopedInputs)>,
}

impl ProjectInputs {
    pub(crate) fn admit_source_bytes(&self, remaining: &mut u64) -> io::Result<()> {
        for (repo, projection) in self.mounts.values() {
            repo.admit_scoped_input_bytes(projection, remaining)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct MountSelection {
    whole: bool,
    paths: Vec<RepoPath>,
}

impl Project {
    /// Scoped fresh and deterministic isolated tasks already receive only
    /// declared files before dependency overlays. A common capture can be
    /// the union without widening or narrowing any admitted task.
    pub(crate) fn capture_declared_source(
        &self,
        plan: &crate::pipeline::PipelinePlan,
        selection: Option<&crate::impact::Impact>,
    ) -> io::Result<Option<(ProjectInputs, crate::pipeline::SourceProjection)>> {
        if plan.definition.isolated_jobs.is_none() || plan.definition.uses_oci() {
            return Ok(None);
        }
        let selected: Option<BTreeSet<&str>> = selection.map(|impact| {
            impact
                .tasks
                .iter()
                .filter(|task| task.selected)
                .map(|task| task.name.as_str())
                .collect()
        });
        let mut paths = BTreeSet::new();
        let mut tasks = 0u64;
        for task in &plan.definition.tasks {
            if selected
                .as_ref()
                .is_some_and(|names| !names.contains(task.name.as_str()))
            {
                continue;
            }
            if !(task.deterministic_host_cache || task.inputs_only) {
                return Ok(None);
            }
            tasks += 1;
            for input in &task.inputs {
                let path = task
                    .directory
                    .as_ref()
                    .map_or_else(|| input.clone(), |dir| format!("{dir}/{input}"));
                let Ok(path) = path.parse::<RepoPath>() else {
                    return Ok(None);
                };
                paths.insert(path);
            }
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let paths: Vec<_> = paths.into_iter().collect();
        // Missing or unsupported selections retain ordinary capture and its
        // existing independent-task diagnostics. The caller records the scope;
        // this helper never authorizes absent or unchecked ordinary inputs.
        let Ok(capture) = self.scoped_project_inputs_policy(plan.history, &paths, true) else {
            return Ok(None);
        };
        // Every path in the union belongs to at least one selected task.
        // If the union cannot fit the sum of the existing task budgets,
        // at least one task cannot run. Refuse before writing source files
        // instead of falling back to a full Project checkout.
        let byte_limit = plan
            .definition
            .isolated_checkout
            .unwrap_or_default()
            .bytes
            .saturating_mul(tasks);
        let mut remaining = byte_limit;
        capture
            .admit_source_bytes(&mut remaining)
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("cannot admit focused source before checkout: {error}"),
                )
            })?;
        let receipt = crate::pipeline::SourceProjection {
            input_view: capture.identity.to_string(),
            declared_paths: paths.iter().map(|path| path.as_str().to_owned()).collect(),
            source_bytes: byte_limit - remaining,
        };
        Ok(Some((capture, receipt)))
    }

    pub(crate) fn scoped_project_inputs(
        &self,
        snapshot: ObjectId,
        picks: &[RepoPath],
    ) -> io::Result<ProjectInputs> {
        self.scoped_project_inputs_policy(snapshot, picks, false)
    }

    fn scoped_project_inputs_policy(
        &self,
        snapshot: ObjectId,
        picks: &[RepoPath],
        checked_links: bool,
    ) -> io::Result<ProjectInputs> {
        let mut declared_weight = PATH_BUDGET;
        let mut distinct = BTreeSet::new();
        for path in picks {
            declared_weight = declared_weight
                .checked_sub(path.as_str().len() + 96)
                .ok_or_else(|| invalid("Project projection exceeds its declared path budget"))?;
            if !distinct.insert(path) {
                return Err(invalid("Project projection repeats a declared path"));
            }
        }
        if distinct.is_empty() {
            return Err(invalid("Project projection requires a declared path"));
        }
        drop(distinct);
        let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(snapshot))?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?;
        let mount_index: BTreeMap<_, _> = manifest
            .manifest
            .components
            .iter()
            .enumerate()
            .map(|(index, component)| (component.mount.as_str(), index))
            .collect();
        let chosen = select_mounts(&mount_index, picks)?;
        let local = bindings(&self.connection()?)?;
        let mut mounts = BTreeMap::new();
        let mut remaining = PATH_BUDGET;
        for (index, selection) in chosen {
            let component = &manifest.manifest.components[index];
            let pin = snapshot.pins[index];
            let repo = bound_repository(&local, component.id, component.repository)?;
            let inputs = repo.scoped_inputs_for_mount(
                pin.commit,
                &selection.paths,
                selection.whole,
                checked_links,
            )?;
            if inputs.tree != pin.tree {
                return Err(invalid(
                    "Project projection pin does not match the mounted commit tree",
                ));
            }
            remaining = remaining
                .checked_sub(inputs.path_weight())
                .ok_or_else(|| invalid("Project projection exceeds its combined path budget"))?;
            mounts.insert(component.mount.clone(), (repo, inputs));
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"RAVEL\0PIPELINE-SCOPED-PROJECT-INPUTS\0v1\0");
        hasher.update(&(mounts.len() as u32).to_le_bytes());
        for (mount, (_, inputs)) in &mounts {
            hasher.update(&(mount.len() as u32).to_le_bytes());
            hasher.update(mount.as_bytes());
            hasher.update(&inputs.identity.0);
        }
        Ok(ProjectInputs {
            identity: ObjectId(*hasher.finalize().as_bytes()),
            project: self.info().id,
            mounts,
        })
    }

    pub(crate) fn materialize_scoped_project_inputs(
        &self,
        scoped: ProjectInputs,
        into: &Path,
    ) -> io::Result<()> {
        if scoped.project != self.info().id {
            return Err(invalid("Project projection belongs to a different Project"));
        }
        fs::create_dir(into)?;
        let flag = into.join(".ravel");
        publish_new(&flag, b"Ravel Project input projection incomplete.\n")?;
        let root = Dir::open_ambient_dir(into, ambient_authority())?;
        for (mount, (repo, inputs)) in scoped.mounts {
            let path = Path::new(&mount);
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                root.create_dir_all(parent)?;
            }
            repo.materialize_scoped_inputs(inputs, &into.join(path))?;
        }
        fs::remove_file(&flag)?;
        fs::File::open(into)?.sync_all()?;
        Ok(())
    }
}

/// An exact selector can name one mount, lie inside one non-overlapping
/// mount, or name an ancestor of several mounts. Seek by component boundary
/// rather than testing every declared task path against every component.
fn select_mounts(
    index: &BTreeMap<&str, usize>,
    paths: &[RepoPath],
) -> io::Result<BTreeMap<usize, MountSelection>> {
    let mut chosen = BTreeMap::<usize, MountSelection>::new();
    for path in paths {
        let full = path.as_str();
        if let Some(&mount) = index.get(full) {
            chosen.entry(mount).or_default().whole = true;
            continue;
        }
        if let Some((mount, suffix)) = full.rmatch_indices('/').find_map(|(cut, _)| {
            index
                .get(&full[..cut])
                .map(|&mount| (mount, &full[cut + 1..]))
        }) {
            chosen
                .entry(mount)
                .or_default()
                .paths
                .push(suffix.parse().map_err(io::Error::other)?);
            continue;
        }
        let prefix = format!("{full}/");
        let mut descendants = index
            .range(prefix.as_str()..)
            .take_while(|(mount, _)| mount.starts_with(&prefix))
            .peekable();
        if descendants.peek().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Project projection path is outside published component mounts: {full}"),
            ));
        }
        for (_, &mount) in descendants {
            chosen.entry(mount).or_default().whole = true;
        }
    }
    Ok(chosen)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, selector::Revision};

    #[test]
    fn project_projection_uses_only_selected_mounts_and_exact_visible_files() {
        let t = tempfile::tempdir().unwrap();
        let source = t.path().join("app");
        let unrelated = t.path().join("library");
        let root = t.path().join("project");
        for dir in [&source, &unrelated, &root] {
            fs::create_dir(dir).unwrap();
        }
        let app = Repository::initialize(&source).unwrap();
        let lib = Repository::initialize(&unrelated).unwrap();
        let project = Project::initialize(&root, "projection").unwrap();
        for (name, mount, repo) in [("app", "apps/site", &app), ("lib", "deps/lib", &lib)] {
            project
                .add_component(
                    repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: mount.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let main = "main".parse().unwrap();
        let capture = |repo: &Repository, text: &[u8]| {
            fs::write(repo.info().root.join("input"), text).unwrap();
            repo.stage_files(vec!["input".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                text.to_vec(),
            )
            .unwrap();
        };
        let advance = |prior, pins| {
            let intent = project.prepare_snapshot(&main, prior, &pins).unwrap();
            project.resume_snapshot(intent.operation).unwrap().id
        };
        capture(&app, b"exact app");
        capture(&lib, b"old omitted library");
        let initial = advance(None, BTreeMap::new());
        capture(&lib, b"new omitted library");
        let edited_lib = advance(
            Some(initial),
            BTreeMap::from([("lib".into(), Revision::Current)]),
        );
        capture(&app, b"changed app");
        let edited_app = advance(
            Some(edited_lib),
            BTreeMap::from([("app".into(), Revision::Current)]),
        );
        fs::rename(&unrelated, t.path().join("unavailable")).unwrap();

        let selected = ["apps/site/input".parse().unwrap()];
        let first = project.scoped_project_inputs(initial, &selected).unwrap();
        let second = project
            .scoped_project_inputs(edited_lib, &selected)
            .unwrap();
        assert_eq!(first.identity, second.identity);
        assert_ne!(
            second.identity,
            project
                .scoped_project_inputs(edited_app, &selected)
                .unwrap()
                .identity
        );
        let whole_virtual = project
            .scoped_project_inputs(edited_lib, &["apps".parse().unwrap()])
            .unwrap();
        assert_eq!(whole_virtual.identity, second.identity);
        assert!(
            project
                .scoped_project_inputs(edited_lib, &["deps".parse().unwrap()])
                .is_err()
        );
        assert!(
            project
                .scoped_project_inputs(edited_lib, &["apps/site/missing".parse().unwrap()])
                .is_err()
        );
        assert!(
            project
                .scoped_project_inputs(
                    edited_lib,
                    &[
                        "apps".parse().unwrap(),
                        "apps/site/missing".parse().unwrap()
                    ]
                )
                .is_err()
        );

        let into = t.path().join("selected");
        project
            .materialize_scoped_project_inputs(second, &into)
            .unwrap();
        assert_eq!(
            fs::read(into.join("apps/site/input")).unwrap(),
            b"exact app"
        );
        assert!(!into.join("deps").exists());
        assert!(!into.join(".ravel").exists());
    }
}
