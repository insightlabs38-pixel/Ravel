//! Private, per-service views of explicitly chosen immutable source paths.
use crate::{
    dev_spec::{DevSource, DevSpec, PinnedDevDefinition},
    materialize::ScopedInputs,
    object::ObjectId,
    path::RepoPath,
    project::Project,
    project_projection::ProjectInputs,
    repository::Repository,
    restore::open_parent,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const PATH_BYTES: usize = 64 << 20;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InputStage {
    generation: Uuid,
    logical_bytes: u64,
    services: BTreeMap<String, String>,
}

enum Projection {
    Repository(Box<(Repository, ScopedInputs)>),
    Project(Box<(Project, ProjectInputs)>),
}

impl Projection {
    fn admit(&self, remaining: &mut u64) -> io::Result<()> {
        match self {
            Self::Repository(pair) => pair.0.admit_scoped_input_bytes(&pair.1, remaining),
            Self::Project(pair) => pair.1.admit_source_bytes(remaining),
        }
    }

    fn materialize(self, into: &Path) -> io::Result<()> {
        match self {
            Self::Repository(pair) => pair.0.materialize_scoped_inputs(pair.1, into).map(|_| ()),
            Self::Project(pair) => pair.0.materialize_scoped_project_inputs(pair.1, into),
        }
    }
}

impl InputStage {
    pub(super) fn prepare(
        root: &Path,
        plan: &PinnedDevDefinition,
        budget: u64,
    ) -> io::Result<Self> {
        let mut remaining = budget;
        let mut projections = BTreeMap::new();
        for (service, spec) in &plan.definition().services {
            if spec.tracked_inputs.is_empty() {
                continue;
            }
            let paths = spec
                .tracked_inputs
                .iter()
                .map(|p| p.parse::<RepoPath>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?;
            let projection = plan_projection(plan, &paths)?;
            projection.admit(&mut remaining)?;
            projections.insert(service.clone(), projection);
        }
        if projections.is_empty() {
            return Err(invalid(
                "a private source stage needs at least one service view",
            ));
        }
        let logical_bytes = budget - remaining;
        let generation = Uuid::new_v4();
        let into = stage_path(root, generation);
        let services = crate::bundle::restore_new(
            &into,
            |stage| {
                let directory = Dir::open_ambient_dir(stage, ambient_authority())?;
                let mut left = logical_bytes;
                let mut digests = BTreeMap::new();
                for (name, projection) in projections {
                    projection.materialize(&stage.join(&name))?;
                    let source = directory.open_dir_nofollow(&name)?;
                    digests.insert(name, fingerprint(&source, &mut left)?.to_string());
                }
                if left != 0 {
                    return Err(invalid(
                        "private development source does not use its admitted size",
                    ));
                }
                Ok(digests)
            },
            || crate::bundle::restore_cut("before-development-input-stage"),
        )?;
        Ok(Self {
            generation,
            logical_bytes,
            services,
        })
    }

    pub(super) fn logical_bytes(&self) -> u64 {
        self.logical_bytes
    }

    pub(super) fn mounts(
        &self,
        root: &Path,
        spec: &DevSpec,
    ) -> io::Result<BTreeMap<String, PathBuf>> {
        if self.generation.is_nil()
            || self.services.is_empty()
            || !spec
                .services
                .iter()
                .filter(|(_, s)| !s.tracked_inputs.is_empty())
                .map(|(n, _)| n)
                .eq(self.services.keys())
        {
            return Err(invalid(
                "development input state does not match its exact services",
            ));
        }
        for witness in self.services.values() {
            if !witness
                .parse::<ObjectId>()
                .is_ok_and(|id| id.to_string() == *witness)
            {
                return Err(invalid("invalid development input identity"));
            }
        }
        let stage = stage_path(root, self.generation);
        Ok(self
            .services
            .keys()
            .map(|name| (name.clone(), stage.join(name)))
            .collect())
    }

    pub(super) fn check(&self, root: &Path, spec: &DevSpec, budget: u64) -> io::Result<()> {
        self.mounts(root, spec)?;
        if self.logical_bytes > budget {
            return Err(invalid(
                "retained development inputs exceed this logical byte budget",
            ));
        }
        let parent = Dir::open_ambient_dir(root, ambient_authority())?;
        let source = parent.open_dir_nofollow(stage_name(self.generation))?;
        let mut entries = source.entries()?;
        for _ in 0..self.services.len() {
            // Listing order is not authority; each expected directory is
            // reopened without following links before its bytes are read.
            if entries.next().transpose()?.is_none() {
                return Err(invalid("one development source view is missing"));
            }
        }
        if entries.next().transpose()?.is_some() {
            return Err(invalid("development input stage has extra entries"));
        }
        let mut remaining = self.logical_bytes;
        for (name, expected) in &self.services {
            let view = source.open_dir_nofollow(name)?;
            if fingerprint(&view, &mut remaining)?.to_string() != *expected {
                return Err(invalid(
                    "private development source differs from its verified contents",
                ));
            }
        }
        if remaining != 0 {
            return Err(invalid("private development source changed length"));
        }
        Ok(())
    }

    pub(super) fn remove_verified(&self, root: &Path, spec: &DevSpec) -> io::Result<()> {
        self.check(root, spec, self.logical_bytes)?;
        let owner = Dir::open_ambient_dir(root, ambient_authority())?;
        owner.remove_dir_all(stage_name(self.generation))?;
        crate::io::sync_directory(root)
    }
}

fn stage_name(id: Uuid) -> String {
    format!("verified-source-{}", id.simple())
}

fn stage_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(stage_name(id))
}

fn plan_projection(plan: &PinnedDevDefinition, paths: &[RepoPath]) -> io::Result<Projection> {
    match plan.source() {
        DevSource::Repository {
            repository, commit, ..
        } => {
            let repo = Repository::open(plan.source_root())?;
            if repo.info().id != *repository {
                return Err(invalid("development source repository identity changed"));
            }
            let scope = repo.scoped_inputs(commit.parse().map_err(io::Error::other)?, paths)?;
            Ok(Projection::Repository(Box::new((repo, scope))))
        }
        DevSource::Project {
            project, snapshot, ..
        } => {
            let owner = Project::open(plan.source_root())?;
            if owner.info().id != *project {
                return Err(invalid("development source Project identity changed"));
            }
            let scope =
                owner.scoped_project_inputs(snapshot.parse().map_err(io::Error::other)?, paths)?;
            Ok(Projection::Project(Box::new((owner, scope))))
        }
    }
}

fn fingerprint(root: &Dir, remaining: &mut u64) -> io::Result<ObjectId> {
    let mut hash = blake3::Hasher::new_derive_key("ravel private dev inputs v1");
    let mut paths = vec![String::new()];
    let mut path_budget = PATH_BYTES;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    while let Some(path) = paths.pop() {
        let dir = if path.is_empty() {
            root.try_clone()?
        } else {
            open_parent(root.try_clone()?, &path)?
        };
        let mut names = Vec::new();
        for entry in dir.entries()? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| invalid("development source contains a non-portable name"))?;
            let relative = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            let parsed: RepoPath = relative.parse().map_err(io::Error::other)?;
            path_budget = path_budget
                .checked_sub(parsed.as_str().len() + 16)
                .ok_or_else(|| invalid("development source exceeds its path budget"))?;
            names.push((name, relative));
        }
        names.sort_unstable();
        hash.update(&(names.len() as u64).to_le_bytes());
        for (name, relative) in names {
            let observed = dir.symlink_metadata(&name)?;
            hash.update(&(relative.len() as u32).to_le_bytes());
            hash.update(relative.as_bytes());
            if observed.is_dir() {
                hash.update(&[0]);
                paths.push(relative);
            } else if observed.is_file() {
                let mut file = dir.open_with(&name, &options)?.into_std();
                let metadata = file.metadata()?;
                if !metadata.is_file() || metadata.len() != observed.len() {
                    return Err(invalid("development input changed during verification"));
                }
                *remaining = remaining.checked_sub(metadata.len()).ok_or_else(|| {
                    invalid("development source exceeds its verified byte budget")
                })?;
                hash.update(&[crate::index::mode(&metadata) as u8]);
                let id = crate::pool::copy_hashed(&mut file, &mut io::sink(), metadata.len())?;
                hash.update(&id.0);
            } else {
                return Err(invalid(
                    "development source must be ordinary directories and files",
                ));
            }
        }
    }
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, snapshots::SnapshotSelector};
    use std::fs;

    const SPEC: &str = "schema=1
[services.app]
image='busybox@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
argv=['/bin/true']
tracked_inputs=['app/page','lib/dep']
[services.lib]
image='busybox@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
argv=['/bin/true']
tracked_inputs=['lib/dep']
";

    fn native(root: &Path, name: &str, files: &[(&str, &str)]) -> Repository {
        let root = root.join(name);
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        let mut paths = Vec::new();
        for (path, bytes) in files {
            fs::write(root.join(path), bytes).unwrap();
            paths.push(path.parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"tracked service view".to_vec(),
        )
        .unwrap();
        repo
    }

    #[test]
    fn private_development_stage_cut_child() {
        let Some(base) = std::env::var_os("RAVEL_TEST_DEV_INPUT_STAGE_CUT") else {
            return;
        };
        let base = PathBuf::from(base);
        let project = Project::open(&base.join("project")).unwrap();
        let plan = project
            .dev_definition(
                &"main".parse().unwrap(),
                "app",
                &"dev.toml".parse().unwrap(),
            )
            .unwrap();
        InputStage::prepare(&base.join("development"), &plan, 18).unwrap();
        panic!("development input publication cut did not run");
    }

    #[test]
    fn separate_service_views_admit_exact_bytes_omit_worktrees_and_detect_rebinding() {
        let t = tempfile::tempdir().unwrap();
        let base = t.path();
        let app = native(
            base,
            "app",
            &[
                ("dev.toml", SPEC),
                ("page", "site"),
                ("other", "not mounted"),
            ],
        );
        let lib = native(base, "lib", &[("dep", "library"), ("other", "private")]);
        let root = base.join("project");
        let env = base.join("development");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&env).unwrap();
        let p = Project::initialize(&root, "initial").unwrap();
        for (owner, name) in [(&app, "app"), (&lib, "lib")] {
            p.add_component(
                owner,
                ComponentSpec {
                    name: name.to_owned(),
                    mount: name.to_owned(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
        }
        let desired = p
            .prepare_unprotected_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
            .unwrap();
        let approved = p.resume_snapshot(desired.operation).unwrap();
        let plan = p
            .dev_definition(
                &SnapshotSelector::Id(approved.id),
                "app",
                &"dev.toml".parse().unwrap(),
            )
            .unwrap();
        fs::write(app.info().root.join("page"), "dirty").unwrap();
        fs::write(lib.info().root.join("dep"), "dirty library").unwrap();
        assert!(InputStage::prepare(&env, &plan, 17).is_err());
        assert_eq!(fs::read_dir(&env).unwrap().count(), 0);
        let cut = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "dev_env::input_stage::tests::private_development_stage_cut_child",
            ])
            .env("RAVEL_TEST_DEV_INPUT_STAGE_CUT", base)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-development-input-stage")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(81), "{cut:?}");
        assert!(fs::read_dir(&env).unwrap().all(|item| {
            !item
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("verified-source-")
        }));
        let stage = InputStage::prepare(&env, &plan, 18).unwrap();
        stage.check(&env, plan.definition(), 18).unwrap();
        let mounts = stage.mounts(&env, plan.definition()).unwrap();
        assert_eq!(fs::read(mounts["app"].join("app/page")).unwrap(), b"site");
        assert_eq!(fs::read(mounts["app"].join("lib/dep")).unwrap(), b"library");
        assert!(!mounts["app"].join("app/other").exists());
        assert!(!mounts["lib"].join("app").exists());
        fs::rename(lib.info().root.as_path(), base.join("library-offline")).unwrap();
        stage.check(&env, plan.definition(), 18).unwrap();
        fs::write(mounts["lib"].join("lib/dep"), "changed").unwrap();
        assert!(stage.check(&env, plan.definition(), 18).is_err());
        assert!(stage.remove_verified(&env, plan.definition()).is_err());
        assert_eq!(fs::read(mounts["lib"].join("lib/dep")).unwrap(), b"changed");
    }
}
