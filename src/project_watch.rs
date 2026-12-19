//! Explicit foreground CI for a trusted published Project ref.
//! The exact rule and Run owner are claimed together before executing anything.
use crate::{
    object::ObjectId,
    path::RepoPath,
    project::Project,
    project_manifest::valid_name,
    refs::BranchName,
    repository::sql_error,
    run_store::{RunReceipt, RunStore},
    snapshots::SnapshotSelector,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions, OpenOptionsExt},
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::{fs::File, io};
use uuid::Uuid;

pub use crate::project_events::RefWake;

pub struct WatchSpec {
    pub reference: BranchName,
    pub component: String,
    pub path: RepoPath,
    pub pipeline: ObjectId,
    pub docker: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WatchEvent {
    Waiting,
    Blocked {
        snapshot: String,
        reason: String,
    },
    Observed {
        existing_receipt: bool,
        receipt: RunReceipt,
    },
    Recovered {
        receipt: RunReceipt,
    },
}

pub struct ProjectWatch<'a> {
    project: &'a Project,
    store: RunStore,
    spec: WatchSpec,
    rule: ObjectId,
    observed: Option<Option<ObjectId>>,
    recover: Option<Uuid>,
    _owner: File,
}

impl<'a> ProjectWatch<'a> {
    pub fn open(project: &'a Project, spec: WatchSpec) -> io::Result<Self> {
        if !valid_name(&spec.component) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid watch component name",
            ));
        }
        let mut hash = blake3::Hasher::new();
        hash.update(b"RAVEL\0PROJECT-CI-WATCH\0\x01");
        hash.update(project.info().id.as_bytes());
        hash.update(&spec.pipeline.0);
        hash.update(&[u8::from(spec.docker)]);
        for value in [
            spec.reference.as_str().as_bytes(),
            spec.component.as_bytes(),
            spec.path.as_str().as_bytes(),
        ] {
            hash.update(&(value.len() as u32).to_le_bytes());
            hash.update(value);
        }
        let rule = ObjectId(*hash.finalize().as_bytes());
        let store = RunStore::open(&project.info().root.join(crate::project::METADATA), true)?;
        let root = Dir::open_ambient_dir(store.root(), ambient_authority())?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .create(true)
            .follow(FollowSymlinks::No)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        let lock = root
            .open_with(format!("watch-{rule}.lock"), &options)?
            .into_std();
        if !lock.metadata()?.is_file() {
            return Err(io::Error::other("CI watch owner is not a regular file"));
        }
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    e.kind(),
                    "this Project CI rule already has an active watcher",
                )
            } else {
                e
            }
        })?;
        let db = store.connection()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS project_watch_runs(
            rule BLOB NOT NULL CHECK(length(rule)=32), history BLOB NOT NULL CHECK(length(history)=32),
            run TEXT NOT NULL UNIQUE REFERENCES runs(id), PRIMARY KEY(rule,history)
        ) WITHOUT ROWID, STRICT;").map_err(sql_error)?;
        let mut active = db.prepare("SELECT runs.id FROM project_watch_runs JOIN runs
            ON runs.id=project_watch_runs.run WHERE rule=?1 AND runs.state IN ('planned','running') LIMIT 2")
            .map_err(sql_error)?;
        let old = active
            .query_map([&rule.0[..]], |row| row.get::<_, String>(0))
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        if old.len() > 1 {
            return Err(io::Error::other(
                "multiple active Runs for one Project CI rule",
            ));
        }
        let recover = old
            .first()
            .map(|id| id.parse())
            .transpose()
            .map_err(io::Error::other)?;
        Ok(Self {
            project,
            store,
            spec,
            rule,
            observed: None,
            recover,
            _owner: lock,
        })
    }

    pub fn listen_for_ref_updates(&self) -> io::Result<RefWake<'a>> {
        RefWake::open(self.project, &self.spec.reference)
    }

    fn claimed_run(&self, history: ObjectId) -> io::Result<Option<RunReceipt>> {
        let id: Option<String> = self
            .store
            .connection()?
            .query_row(
                "SELECT run FROM project_watch_runs WHERE rule=?1 AND history=?2",
                params![&self.rule.0[..], &history.0[..]],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        id.map(|id| self.store.receipt(id.parse().map_err(io::Error::other)?))
            .transpose()
    }

    /// Observe an exact ref tip once, without retrying already claimed commands.
    /// Calls between observed tip changes do only a cheap ref lookup.
    pub fn step(&mut self) -> io::Result<Option<WatchEvent>> {
        if let Some(id) = self.recover {
            if !self.spec.docker && self.store.receipt(id)?.state == "running" {
                // A stopped host supervisor cannot prove its process group
                // is gone. A newer trusted build could have external effects.
                return Err(io::Error::other(format!(
                    "stopped host Run {id} may still own live commands; confirm they exited, then run pipeline recover {id} --project"
                )));
            }
            let receipt = self.store.recover_interrupted(id)?;
            if matches!(receipt.state.as_str(), "planned" | "running") {
                return Err(io::Error::other("owned watch Run could not be recovered"));
            }
            self.recover = None;
            return Ok(Some(WatchEvent::Recovered { receipt }));
        }
        let tip = self.project.snapshot_ref(&self.spec.reference)?;
        if self.observed == Some(tip) {
            return Ok(None);
        }
        self.observed = Some(tip);
        let Some(history) = tip else {
            return Ok(Some(WatchEvent::Waiting));
        };
        if let Some(receipt) = self.claimed_run(history)? {
            return Ok(Some(WatchEvent::Observed {
                existing_receipt: true,
                receipt,
            }));
        }
        let selected = SnapshotSelector::Id(history);
        let plan =
            match self
                .project
                .pipeline_plan(&selected, &self.spec.component, &self.spec.path)
            {
                Ok(plan) => plan,
                Err(error) => {
                    return Ok(Some(WatchEvent::Blocked {
                        snapshot: history.to_string(),
                        reason: error.to_string(),
                    }));
                }
            };
        if plan.pipeline != self.spec.pipeline || plan.definition.uses_oci() != self.spec.docker {
            return Ok(Some(WatchEvent::Blocked {
                snapshot: history.to_string(),
                reason: "pinned pipeline or provider is not authorized by this watch rule".into(),
            }));
        }
        let receipt = match self.store.run_watched(&plan, self.rule, |path| {
            self.project
                .materialize_snapshot(&selected, path)
                .map(|_| ())
        }) {
            Ok(receipt) => receipt,
            Err(error) => match self.claimed_run(history)? {
                Some(receipt) if matches!(receipt.state.as_str(), "failed" | "cancelled") => {
                    receipt
                }
                _ => return Err(error),
            },
        };
        Ok(Some(WatchEvent::Observed {
            existing_receipt: false,
            receipt,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, repository::Repository};
    use std::{collections::BTreeMap, fs, path::Path, process::Command};

    fn spec(pipeline: ObjectId) -> WatchSpec {
        WatchSpec {
            reference: "main".parse().unwrap(),
            component: "app".into(),
            path: "pipeline.toml".parse().unwrap(),
            pipeline,
            docker: false,
        }
    }

    #[test]
    fn prelaunch_watch_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_WATCH_PROJECT") else {
            return;
        };
        let project = Project::open(Path::new(&root)).unwrap();
        let pipeline = std::env::var("RAVEL_TEST_WATCH_PIPELINE")
            .unwrap()
            .parse()
            .unwrap();
        let _ = ProjectWatch::open(&project, spec(pipeline)).unwrap().step();
        panic!("watch process cut did not run");
    }

    #[test]
    fn claimed_watch_recovers_real_prelaunch_exit_without_repeating_same_tip() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let root = temp.path().join("project");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let project = Project::initialize(&root, "watched-cut").unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        let config = "schema=1\nname='test'\n[[tasks]]\nname='check'\nargv=['/bin/sh','-c','printf ready']\n";
        fs::write(source.join("pipeline.toml"), config).unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"fixture".to_vec(),
        )
        .unwrap();
        let reference = "main".parse().unwrap();
        let publish = || {
            let token = project
                .prepare_snapshot(
                    &reference,
                    project.snapshot_ref(&reference).unwrap(),
                    &BTreeMap::new(),
                )
                .unwrap();
            project.resume_snapshot(token.operation).unwrap().id
        };
        let old = publish();
        let pipeline = crate::pipeline::Pipeline::parse(config)
            .unwrap()
            .identity()
            .unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "project_watch::tests::prelaunch_watch_child"])
            .env("RAVEL_TEST_WATCH_PROJECT", &root)
            .env("RAVEL_TEST_WATCH_PIPELINE", pipeline.to_string())
            .env("RAVEL_TEST_RUN_BEFORE_START", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(87), "{:?}", child);
        let mut watch = ProjectWatch::open(&project, spec(pipeline)).unwrap();
        let Some(WatchEvent::Recovered { receipt }) = watch.step().unwrap() else {
            panic!("expected recovery");
        };
        assert_eq!(receipt.state, "interrupted");
        assert_eq!(receipt.history, old.to_string());
        let id = receipt.id;
        assert!(
            !watch
                .store
                .root()
                .join(id.to_string())
                .join("source")
                .exists()
        );
        let Some(WatchEvent::Observed {
            existing_receipt: true,
            receipt,
        }) = watch.step().unwrap()
        else {
            panic!("expected the existing interrupted Run");
        };
        assert_eq!(receipt.id, id);
        assert!(watch.step().unwrap().is_none());
        let new = publish();
        assert_ne!(new, old);
        let Some(WatchEvent::Observed {
            existing_receipt: false,
            receipt,
        }) = watch.step().unwrap()
        else {
            panic!("expected one independent new exact Run");
        };
        assert_eq!(receipt.history, new.to_string());
        assert_eq!(receipt.state, "succeeded");
        assert_eq!(
            watch.store.log(receipt.id, "check", false).unwrap(),
            b"ready"
        );
        assert_eq!(watch.store.recent(10).unwrap().len(), 2);
        drop(watch);

        let cut_tip = publish();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "project_watch::tests::prelaunch_watch_child"])
            .env("RAVEL_TEST_WATCH_PROJECT", &root)
            .env("RAVEL_TEST_WATCH_PIPELINE", pipeline.to_string())
            .env("RAVEL_TEST_RUN_AFTER_RUNNING", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(88), "{child:?}");
        let next_tip = publish();
        let mut watch = ProjectWatch::open(&project, spec(pipeline)).unwrap();
        let stopped = watch.claimed_run(cut_tip).unwrap().unwrap();
        assert_eq!(stopped.state, "running");
        assert!(
            watch
                .step()
                .unwrap_err()
                .to_string()
                .contains("may still own live commands")
        );
        assert!(watch.claimed_run(next_tip).unwrap().is_none());
        // The test's hard cut was before materialization/commands, so explicit recovery is safe.
        assert!(
            !watch
                .store
                .root()
                .join(stopped.id.to_string())
                .join("source")
                .exists()
        );
        assert_eq!(
            watch.store.recover_interrupted(stopped.id).unwrap().state,
            "interrupted"
        );
        assert!(matches!(
            watch.step().unwrap(),
            Some(WatchEvent::Recovered { .. })
        ));
        let Some(WatchEvent::Observed {
            existing_receipt: false,
            receipt,
        }) = watch.step().unwrap()
        else {
            panic!("expected newer exact Run after deliberate recovery");
        };
        assert_eq!(receipt.history, next_tip.to_string());
        assert_eq!(receipt.state, "succeeded");
    }
}
