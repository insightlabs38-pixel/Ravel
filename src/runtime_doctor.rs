//! A bounded snapshot of recorded local runtime state. Does not start a provider.
use crate::{project::METADATA, repository::sql_error};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::{collections::BTreeMap, fs, io, path::Path, time::Duration};
use uuid::Uuid;

const MAX_RUNS: u64 = 100_000;
const MAX_DEPLOYMENTS: usize = 4096;

#[derive(Debug, Serialize)]
pub struct RuntimeDiagnosis {
    pub initialized: bool,
    pub run_sample_truncated: bool,
    pub runs: BTreeMap<String, u64>,
    pub deployments: Vec<RecordedDeployment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<crate::artifacts::ArtifactCensus>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Static,
    Backend,
    ProjectStatic,
    ProjectBackend,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordedStatus {
    InvalidGeneration,
    FailedWithRecordedServing,
    FailedWithoutRecordedServing,
    ReconciliationPending,
    RecordedServing,
    Stopped,
}

impl RecordedStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::InvalidGeneration => "generation record missing or mismatched",
            Self::FailedWithRecordedServing => {
                "update failed; prior generation last recorded serving"
            }
            Self::FailedWithoutRecordedServing => "update failed; no generation recorded serving",
            Self::ReconciliationPending => "desired generation has not been observed",
            Self::RecordedServing => "desired generation last recorded serving",
            Self::Stopped => "no active generation recorded",
        }
    }

    pub fn next_step(&self) -> Option<&'static str> {
        match self {
            Self::InvalidGeneration => Some(
                "Review the runtime records and a verified backup before changing this deployment.",
            ),
            Self::FailedWithRecordedServing | Self::FailedWithoutRecordedServing => Some(
                "Check the recorded failure before retrying or rolling back the exact generation.",
            ),
            Self::ReconciliationPending => {
                Some("Check that the matching local supervisor is running.")
            }
            Self::RecordedServing | Self::Stopped => None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RecordedDeployment {
    pub name: String,
    pub port: u16,
    pub profile: Profile,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub last_healthy: Option<Uuid>,
    pub problem: Option<String>,
    pub recorded_status: RecordedStatus,
}

impl RuntimeDiagnosis {
    pub fn inspect(root: &Path, project: bool) -> io::Result<Self> {
        Self::inspect_with_artifacts(root, project, None)
    }

    /// Observe runtime rows and artifact roles from the same SQLite read view.
    pub fn inspect_with_artifacts(
        root: &Path,
        project: bool,
        artifact_deep: Option<bool>,
    ) -> io::Result<Self> {
        let location = root
            .join(if project { METADATA } else { ".ravel" })
            .join("runtime");
        let mut report = Self {
            initialized: false,
            run_sample_truncated: false,
            runs: BTreeMap::new(),
            deployments: Vec::new(),
            artifacts: None,
        };
        match fs::symlink_metadata(&location) {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(invalid("runtime path is not an ordinary directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
            Err(error) => return Err(error),
        }
        for file in [
            "state.sqlite",
            "state.sqlite-wal",
            "state.sqlite-shm",
            "state.sqlite-journal",
        ] {
            match fs::symlink_metadata(location.join(file)) {
                Ok(meta) if meta.is_file() => (),
                Ok(_) => return Err(invalid("runtime metadata contains a non-regular file")),
                Err(error) if error.kind() == io::ErrorKind::NotFound && file != "state.sqlite" => {
                }
                Err(error) => return Err(error),
            }
        }
        let mut db = Connection::open_with_flags(
            location.join("state.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(sql_error)?;
        db.busy_timeout(Duration::from_secs(2)).map_err(sql_error)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let version: u32 = snapshot
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        if !(1..=crate::run_store::SPOOLED_RUNTIME_SCHEMA).contains(&version) {
            return Err(invalid("runtime schema is unsupported"));
        }
        report.initialized = true;
        {
            let mut q = snapshot
                .prepare(
                    "SELECT state, count(*) FROM
                 (SELECT state FROM runs ORDER BY id LIMIT ?1) GROUP BY state ORDER BY state",
                )
                .map_err(sql_error)?;
            let mut rows = q.query([MAX_RUNS + 1]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                report.runs.insert(
                    row.get(0).map_err(sql_error)?,
                    row.get(1).map_err(sql_error)?,
                );
            }
        }
        report.run_sample_truncated = report.runs.values().sum::<u64>() > MAX_RUNS;
        if has_table(&snapshot, "deployments")? {
            collect(&snapshot, "SELECT d.name,d.port,d.desired,d.serving,NULL,substr(d.error,1,1024),0,
                (d.desired IS NOT NULL AND NOT EXISTS(SELECT 1 FROM static_generations g WHERE g.id=d.desired AND g.deployment=d.name)) OR
                (d.serving IS NOT NULL AND NOT EXISTS(SELECT 1 FROM static_generations g WHERE g.id=d.serving AND g.deployment=d.name))
                FROM deployments d ORDER BY d.name LIMIT ?1", |_| Profile::Static, &mut report.deployments)?;
        }
        if has_table(&snapshot, "backend_services")? {
            collect(&snapshot, "SELECT d.name,d.public_port,d.desired,d.serving,d.last_healthy,substr(d.problem,1,1024),0,
                (d.desired IS NOT NULL AND NOT EXISTS(SELECT 1 FROM backend_generations g WHERE g.id=d.desired AND g.backend=d.id)) OR
                (d.serving IS NOT NULL AND NOT EXISTS(SELECT 1 FROM backend_generations g WHERE g.id=d.serving AND g.backend=d.id)) OR
                (d.last_healthy IS NOT NULL AND NOT EXISTS(SELECT 1 FROM backend_generations g WHERE g.id=d.last_healthy AND g.backend=d.id))
                FROM backend_services d ORDER BY d.name LIMIT ?1", |_| Profile::Backend, &mut report.deployments)?;
        }
        if has_table(&snapshot, "project_rollouts")? {
            // Early static-only runtime databases have no optional backend table.
            let backend = if has_table(&snapshot, "project_runtime_rollouts")? {
                "EXISTS(SELECT 1 FROM project_runtime_rollouts p WHERE p.name=d.name)"
            } else {
                "0"
            };
            collect(&snapshot, &format!(
                "SELECT d.name,d.port,d.desired,d.serving,NULL,substr(d.problem,1,1024),{backend},
                (d.desired IS NOT NULL AND NOT EXISTS(SELECT 1 FROM project_generations g WHERE g.id=d.desired AND g.rollout=d.name)) OR
                (d.serving IS NOT NULL AND NOT EXISTS(SELECT 1 FROM project_generations g WHERE g.id=d.serving AND g.rollout=d.name))
                FROM project_rollouts d ORDER BY d.name LIMIT ?1",
            ), |backend| if backend { Profile::ProjectBackend } else { Profile::ProjectStatic }, &mut report.deployments)?;
        }
        let census = artifact_deep
            .map(|deep| crate::artifacts::CensusObservation::capture(&snapshot, deep))
            .transpose()?;
        snapshot.commit().map_err(sql_error)?;
        report.artifacts = census
            .map(|observation| observation.finish(&location))
            .transpose()?;
        Ok(report)
    }
}

fn has_table(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn collect(
    db: &Connection,
    sql: &str,
    profile: impl Fn(bool) -> Profile,
    into: &mut Vec<RecordedDeployment>,
) -> io::Result<()> {
    let mut query = db.prepare(sql).map_err(sql_error)?;
    let mut rows = query
        .query([MAX_DEPLOYMENTS + 1 - into.len()])
        .map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        if into.len() == MAX_DEPLOYMENTS {
            return Err(invalid(
                "runtime deployments exceed diagnostic output budget",
            ));
        }
        let uuid = |n| -> io::Result<Option<Uuid>> {
            row.get::<_, Option<String>>(n)
                .map_err(sql_error)?
                .map(|value| value.parse().map_err(io::Error::other))
                .transpose()
        };
        let desired = uuid(2)?;
        let serving = uuid(3)?;
        let problem = row.get::<_, Option<String>>(5).map_err(sql_error)?;
        let recorded_status = if row.get::<_, bool>(7).map_err(sql_error)? {
            RecordedStatus::InvalidGeneration
        } else if problem.is_some() {
            if serving.is_some() {
                RecordedStatus::FailedWithRecordedServing
            } else {
                RecordedStatus::FailedWithoutRecordedServing
            }
        } else if desired != serving {
            RecordedStatus::ReconciliationPending
        } else if serving.is_some() {
            RecordedStatus::RecordedServing
        } else {
            RecordedStatus::Stopped
        };
        into.push(RecordedDeployment {
            name: row.get(0).map_err(sql_error)?,
            port: row.get(1).map_err(sql_error)?,
            profile: profile(row.get(6).map_err(sql_error)?),
            desired,
            serving,
            last_healthy: uuid(4)?,
            problem,
            recorded_status,
        });
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
