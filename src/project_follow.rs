//! Opt-in local Project rollout follow rules. Manual desired changes fence the rule.
use crate::{
    object::ObjectId,
    project::Project,
    project_release::ReleaseSpec,
    project_rollout::{Promotion, status},
    refs::BranchName,
    repository::sql_error,
    run_store::{RunStore, version},
    snapshots::SnapshotSelector,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ProjectRolloutFollow {
    pub reference: String,
    pub pipeline: String,
    pub expected: Option<Uuid>,
    pub last_run: Option<Uuid>,
    pub problem: Option<String>,
    pub paused: bool,
}

struct Rule {
    token: Uuid,
    reference: BranchName,
    pipeline: ObjectId,
    specification: String,
    expected: Option<Uuid>,
    last_run: Option<Uuid>,
    problem: Option<String>,
}
impl Rule {
    fn status(self, desired: Option<Uuid>) -> ProjectRolloutFollow {
        ProjectRolloutFollow {
            reference: self.reference.as_str().into(),
            pipeline: self.pipeline.to_string(),
            expected: self.expected,
            last_run: self.last_run,
            problem: self.problem,
            paused: self.expected != desired,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Witness<'a> {
    pub(crate) reference: &'a BranchName,
    pub(crate) snapshot: ObjectId,
    token: Uuid,
    run: Uuid,
    previous: Option<Uuid>,
}

impl Project {
    /// Arm exact-source promotion for an explicitly selected published ref and pipeline.
    pub fn follow_rollout(
        &self,
        name: &str,
        reference: &BranchName,
        pipeline: ObjectId,
        specification: &str,
        expected: Option<Uuid>,
    ) -> io::Result<ProjectRolloutFollow> {
        ReleaseSpec::parse(specification)?.validate_automatic()?;
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if version(&tx)? < 3 {
            return Err(invalid(
                "Project rollout following needs current Run coverage receipts",
            ));
        }
        let active = status(&tx, name)?;
        if active.desired != expected {
            return Err(stale(
                "Project rollout desired generation changed before arming follow",
            ));
        }
        ensure_follow_table(&tx)?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS rollout_full_run_inputs
             ON runs(history,content,pipeline) WHERE state='succeeded' AND impact IS NULL;",
        )
        .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO project_rollout_follows VALUES(?1,?2,?3,?4,?5,?6,NULL,NULL)
             ON CONFLICT(name) DO UPDATE SET token=excluded.token,reference=excluded.reference,
                pipeline=excluded.pipeline,specification=excluded.specification,
                expected=excluded.expected,last_run=NULL,problem=NULL",
            params![
                active.name,
                Uuid::new_v4().to_string(),
                reference.as_str(),
                &pipeline.0[..],
                specification,
                expected.map(|id| id.to_string())
            ],
        )
        .map_err(sql_error)?;
        let installed = rule(&tx, &active.name)?
            .ok_or_else(|| invalid("Project rollout follow rule was not installed"))?
            .status(active.desired);
        crate::deployment_events::project_epoch(&tx, &active.name)?;
        tx.commit().map_err(sql_error)?;
        crate::deployment_events::project_committed(&c, &active.name);
        Ok(installed)
    }

    pub fn rollout_follow_status(&self, name: &str) -> io::Result<Option<ProjectRolloutFollow>> {
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let active = status(&tx, name)?;
        observed_follow(&tx, &active)
    }

    pub fn unfollow_rollout(&self, name: &str) -> io::Result<bool> {
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let active = status(&tx, name)?;
        if rule(&tx, &active.name)?.is_none() {
            return Ok(false);
        }
        let removed = tx
            .execute(
                "DELETE FROM project_rollout_follows WHERE name=?1",
                [&active.name],
            )
            .map_err(sql_error)?
            == 1;
        if removed {
            crate::deployment_events::project_epoch(&tx, &active.name)?;
        }
        tx.commit().map_err(sql_error)?;
        if removed {
            crate::deployment_events::project_committed(&c, &active.name);
        }
        Ok(removed)
    }

    /// Admit at most one exact new candidate. It does not open a listener or start Docker.
    pub fn refresh_rollout_follow(&self, name: &str) -> io::Result<()> {
        let store = self.rollout_store(false)?;
        self.refresh_rollout_follow_with(&store, name)
    }

    pub(crate) fn background_refresh_project_follow(
        &self,
        store: &RunStore,
        name: &str,
        prior: &mut Option<String>,
    ) {
        match self.refresh_rollout_follow_with(store, name) {
            Ok(()) => *prior = None,
            Err(error) => {
                let detail = error.to_string();
                if prior.as_ref() != Some(&detail) {
                    eprintln!(
                        "Project rollout follow check failed: {}",
                        detail.escape_debug()
                    );
                    *prior = Some(detail);
                }
            }
        }
    }

    pub(crate) fn refresh_rollout_follow_with(
        &self,
        store: &RunStore,
        name: &str,
    ) -> io::Result<()> {
        let mut c = store.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let Some(rule) = rule(&tx, name)? else {
            return Ok(());
        };
        if status(&tx, name)?.desired != rule.expected {
            return Ok(());
        }
        tx.commit().map_err(sql_error)?;
        let Some(id) = self.snapshot_ref(&rule.reference)? else {
            return Ok(());
        };
        let selection = SnapshotSelector::Id(id);
        let snapshot = self.resolve_snapshot(&selection)?;
        let Some(run) = store.latest_full_success(snapshot.id, snapshot.content, rule.pipeline)?
        else {
            return Ok(());
        };
        if rule.last_run == Some(run) {
            return Ok(());
        }
        let witness = Witness {
            reference: &rule.reference,
            snapshot: id,
            token: rule.token,
            run,
            previous: rule.last_run,
        };
        let outcome = (|| {
            let spec = ReleaseSpec::parse(&rule.specification)?;
            let plan = self.plan_recorded_release(&selection, run, &spec)?;
            self.rollout_activate(
                name,
                rule.expected,
                &plan.id,
                &plan.evidence,
                Promotion::Follow(witness),
            )?;
            Ok::<_, io::Error>(())
        })();
        if let Err(error) = outcome {
            // A concurrent operator, ref advance, or unfollow must not be counted as a failed candidate.
            if error.kind() != io::ErrorKind::WouldBlock {
                let problem: String = error.to_string().chars().take(1024).collect();
                let mut authority = self.connection()?;
                let fence = authority
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                if crate::snapshots::read_ref(&fence, witness.reference)? == Some(witness.snapshot)
                {
                    c.execute(
                        "UPDATE project_rollout_follows SET last_run=?1,problem=?2
                         WHERE name=?3 AND token=?4 AND expected IS ?5 AND last_run IS ?6
                           AND EXISTS(SELECT 1 FROM project_rollouts WHERE name=?3 AND desired IS ?5)",
                        params![
                            run.to_string(),
                            problem,
                            name,
                            rule.token.to_string(),
                            rule.expected.map(|id| id.to_string()),
                            witness.previous.map(|id| id.to_string())
                        ],
                    )
                    .map_err(sql_error)?;
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn check_witness(
    c: &Connection,
    name: &str,
    expected: Option<Uuid>,
    witness: Witness<'_>,
) -> io::Result<()> {
    if !rule(c, name)?.is_some_and(|rule| {
        rule.token == witness.token
            && rule.expected == expected
            && rule.last_run == witness.previous
    }) {
        return Err(stale(
            "Project rollout follow rule changed before promotion",
        ));
    }
    Ok(())
}

pub(crate) fn mark_seen(
    c: &Connection,
    name: &str,
    desired: Uuid,
    witness: Witness<'_>,
) -> io::Result<()> {
    if c.execute(
        "UPDATE project_rollout_follows SET expected=?1,last_run=?2,problem=NULL WHERE name=?3 AND token=?4",
        params![desired.to_string(),witness.run.to_string(),name,witness.token.to_string()],
    ).map_err(sql_error)? != 1 {
        return Err(stale("Project rollout follow rule disappeared before promotion"));
    }
    Ok(())
}

pub(crate) fn ensure_follow_table(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS project_rollout_follows(
        name TEXT PRIMARY KEY COLLATE NOCASE REFERENCES project_rollouts(name),
        token TEXT NOT NULL UNIQUE, reference TEXT NOT NULL, pipeline BLOB NOT NULL CHECK(length(pipeline)=32),
        specification TEXT NOT NULL CHECK(length(CAST(specification AS BLOB))<=65536),
        expected TEXT REFERENCES project_generations(id), last_run TEXT REFERENCES runs(id), problem TEXT
    ) WITHOUT ROWID, STRICT;").map_err(sql_error)
}

pub(crate) fn observed_follow(
    c: &Connection,
    rollout: &crate::project_rollout::ProjectRolloutStatus,
) -> io::Result<Option<ProjectRolloutFollow>> {
    Ok(rule(c, &rollout.name)?.map(|rule| rule.status(rollout.desired)))
}

fn rule(c: &Connection, name: &str) -> io::Result<Option<Rule>> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='project_rollout_follows')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(None);
    }
    let row = c
        .query_row(
            "SELECT token,reference,pipeline,specification,expected,last_run,problem
         FROM project_rollout_follows WHERE name=?1",
            [name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    row.map(
        |(token, reference, pipeline, specification, expected, last_run, problem)| {
            let optional_uuid = |value: Option<String>| {
                value
                    .map(|id| id.parse().map_err(io::Error::other))
                    .transpose()
            };
            let pipeline = ObjectId(
                pipeline
                    .try_into()
                    .map_err(|_| invalid("invalid Project follow pipeline identity"))?,
            );
            Ok(Rule {
                token: token.parse().map_err(io::Error::other)?,
                reference: reference.parse().map_err(io::Error::other)?,
                pipeline,
                specification,
                expected: optional_uuid(expected)?,
                last_run: optional_uuid(last_run)?,
                problem,
            })
        },
    )
    .transpose()
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(all(test, unix))]
mod source_fence_tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, repository::Repository};
    use std::{collections::BTreeMap, fs};

    #[test]
    fn stale_exact_ref_candidate_never_acquires_the_desired_slot() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app");
        let location = root.path().join("project");
        fs::create_dir(&app).unwrap();
        fs::create_dir(&location).unwrap();
        let repository = Repository::initialize(&app).unwrap();
        fs::write(app.join("pipeline.toml"), b"schema=1\nname='static'\n[[tasks]]\nname='page'\nargv=['/bin/sh','-c','printf stable > index.html']\noutputs=['index.html']\n").unwrap();
        repository
            .stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let main = "main".parse().unwrap();
        repository
            .commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"site".to_vec(),
            )
            .unwrap();
        let project = Project::initialize(&location, "fence").unwrap();
        project
            .add_component(
                &repository,
                ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        let first = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(first.operation).unwrap();
        let port = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        project
            .rollout_init("site", port.local_addr().unwrap().port())
            .unwrap();
        let runtime = project.rollout_store(false).unwrap();
        let path = "pipeline.toml".parse().unwrap();
        let spec_text = "schema=1\nmigration='none'\n[[services]]\nname='web'\ntask='page'\n";
        let spec = ReleaseSpec::parse(spec_text).unwrap();
        let build = |id| {
            let selector = SnapshotSelector::Id(id);
            let plan = project.pipeline_plan(&selector, "app", &path).unwrap();
            let run = runtime
                .run_trusted_host(&plan, |dir| {
                    project.materialize_snapshot(&selector, dir).map(|_| ())
                })
                .unwrap();
            assert_eq!(run.state, "succeeded");
            (
                plan.pipeline,
                project.release_plan(&selector, run.id, &spec).unwrap(),
            )
        };
        let (pipeline, stale_plan) = build(first.id);
        project
            .follow_rollout("site", &main, pipeline, spec_text, None)
            .unwrap();
        let db = runtime.connection().unwrap();
        let initial = rule(&db, "site").unwrap().unwrap();
        let witness = Witness {
            reference: &main,
            snapshot: first.id,
            token: initial.token,
            run: stale_plan.evidence.run,
            previous: None,
        };
        let wake = crate::deployment_events::Wake::register_project(&runtime, "site").unwrap();
        project
            .fork_snapshot(
                &"unrelated".parse().unwrap(),
                &SnapshotSelector::Id(first.id),
            )
            .unwrap();
        assert!(!wake.receive(std::time::Duration::from_millis(30)).unwrap());
        let next = project
            .prepare_snapshot(&main, Some(first.id), &BTreeMap::new())
            .unwrap();
        let next = project.resume_snapshot(next.operation).unwrap();
        assert!(wake.receive(std::time::Duration::from_secs(2)).unwrap());
        assert_ne!(first.id, next.id);
        assert_eq!(first.content, next.content);
        let error = project
            .rollout_activate(
                "site",
                None,
                &stale_plan.id,
                &stale_plan.evidence,
                Promotion::Follow(witness),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(project.rollout_status("site").unwrap().desired.is_none());
        assert!(rule(&db, "site").unwrap().unwrap().last_run.is_none());

        let (_, valid) = build(next.id);
        let witness = Witness {
            snapshot: next.id,
            run: valid.evidence.run,
            ..witness
        };
        let admitted = project
            .rollout_activate(
                "site",
                None,
                &valid.id,
                &valid.evidence,
                Promotion::Follow(witness),
            )
            .unwrap();
        assert_eq!(
            project.rollout_status("site").unwrap().desired,
            Some(admitted.id)
        );
        assert_eq!(
            rule(&db, "site").unwrap().unwrap().last_run,
            Some(valid.evidence.run)
        );
    }
}
