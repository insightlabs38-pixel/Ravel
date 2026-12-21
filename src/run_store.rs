//! Local Run and Attempt records. A receipt identifies inputs; it grants no authority.
#[cfg(target_os = "linux")]
mod capture_retirement;
#[cfg(target_os = "linux")]
pub use capture_retirement::CaptureRetirement;
mod compare;
pub use compare::{AttemptChange, RecordedAttempt, RunComparison};

use crate::{
    impact::{CompilerObservation, Impact},
    object::ObjectId,
    pipeline::{Pipeline, PipelinePlan},
    repository::{database, sql_error},
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) const VERIFIED_OCI_FAILURE: &str = "verified Docker task exited nonzero";
/// The owned Windows helper started a task and observed its exit.
pub(crate) const VERIFIED_WINDOWS_FAILURE: &str = "verified Windows command failure";

pub(crate) const PREVIEW_SKIP_REASON: &str = "outside selected preview task dependencies";
pub(crate) const IMPACT_SKIP_REASON: &str = "outside declared path impact";

#[derive(Clone, Copy)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) enum RunScope<'a> {
    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "linux-static-policy"
    ))]
    RestrictedStatic(Option<ObjectId>),
    Full,
    Focused(
        &'a Impact,
        &'a [CompilerObservation],
        Option<&'a crate::pipeline::SourceProjection>,
    ),
    Projected(ObjectId),
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    GitlinkInputs(&'a GitlinkInputs),
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    LfsInputs(&'a LfsInputs),
    Composition(ObjectId),
    ProposalPreview(Uuid, Option<&'a Impact>),
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    ArchiveRebuild(ObjectId, Option<&'a Impact>),
    #[cfg(any(test, all(windows, feature = "windows-host")))]
    WindowsProjectSnapshot(ObjectId),
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
impl<'a> RunScope<'a> {
    pub(crate) fn task_selection(self) -> Option<&'a Impact> {
        match self {
            Self::Focused(impact, _, _) => Some(impact),
            Self::ArchiveRebuild(_, selected) | Self::ProposalPreview(_, selected) => selected,
            _ => None,
        }
    }
}

pub(crate) fn projected_scope(id: ObjectId) -> serde_json::Value {
    serde_json::json!({"projected_inputs": id.to_string()})
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
#[derive(Debug, Serialize)]
pub struct GitlinkInputs {
    pub identity: String,
    pub history: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    pub bindings: Vec<crate::materialize::MaterializedGitlink>,
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
#[derive(Debug, Serialize)]
pub(crate) struct LfsInputs {
    pub identity: String,
    pub history: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    pub bytes: u64,
    pub paths: Vec<crate::materialize::LfsRunPath>,
}

pub struct RunStore {
    root: PathBuf,
    read_only_runtime: bool,
    pub(crate) artifact_byte_budget: u64,
    #[cfg(unix)]
    pub(crate) observe_isolated_cache: bool,
    #[cfg(unix)]
    pub(crate) cache_donor: Option<(Uuid, Box<RunStore>)>,
    #[cfg(all(unix, feature = "signing"))]
    pub(crate) cache_capsules: Option<crate::signing::ActionDonors>,
}
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct NativeProgramProof {
    pub os: String,
    pub arch: String,
    pub program_set: String,
}

impl NativeProgramProof {
    pub(crate) fn matches(&self, plan: &Pipeline) -> bool {
        !(self.os.is_empty() || self.os.len() > 32 || self.arch.is_empty() || self.arch.len() > 32)
            && self
                .os
                .bytes()
                .chain(self.arch.bytes())
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            && plan
                .host_program_set(&self.os, &self.arch)
                .is_some_and(|id| id.to_string() == self.program_set)
    }
}

#[derive(Debug, Serialize)]
pub struct RunReceipt {
    pub id: Uuid,
    pub history: String,
    pub content: String,
    pub pipeline: String,
    pub config: String,
    pub state: String,
    pub full_coverage: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_programs: Option<NativeProgramProof>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_of: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projected_inputs: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub task_replays: Vec<TaskReplay>,
    pub attempts: Vec<AttemptReceipt>,
}
#[derive(Debug, Serialize)]
pub struct RunPage {
    pub runs: Vec<RunReceipt>,
    pub next_before: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct TaskReplay {
    pub task: String,
    pub producer: Uuid,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub producer_project: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capsule: Option<CapsuleReplayProof>,
}

#[derive(Debug, Serialize)]
pub struct CapsuleReplayProof {
    pub statement: String,
    pub signer: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolatedCacheMiss {
    TaskNotOptedIn,
    ActionUnavailable,
    NoMatchingEvidence,
    ConflictingEvidence,
    UnverifiedArtifact,
    DonorUnavailable,
    ActionChanged,
    EvidenceChanged,
}

impl IsolatedCacheMiss {
    const ALL: [Self; 8] = [
        Self::TaskNotOptedIn,
        Self::ActionUnavailable,
        Self::NoMatchingEvidence,
        Self::ConflictingEvidence,
        Self::UnverifiedArtifact,
        Self::DonorUnavailable,
        Self::ActionChanged,
        Self::EvidenceChanged,
    ];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::TaskNotOptedIn => "task_not_opted_in",
            Self::ActionUnavailable => "action_unavailable",
            Self::NoMatchingEvidence => "no_matching_evidence",
            Self::ConflictingEvidence => "conflicting_evidence",
            Self::UnverifiedArtifact => "unverified_artifact",
            Self::DonorUnavailable => "donor_unavailable",
            Self::ActionChanged => "action_changed",
            Self::EvidenceChanged => "evidence_changed",
        }
    }
}

impl std::fmt::Display for IsolatedCacheMiss {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

#[derive(Debug, Serialize)]
pub struct IsolatedCacheMissReceipt {
    pub task: String,
    pub reason: IsolatedCacheMiss,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_basis: Option<Vec<&'static str>>,
}

#[derive(Debug, Serialize)]
pub struct IsolatedCacheReport {
    pub run: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compared_to: Option<Uuid>,
    pub state: String,
    pub replays: Vec<TaskReplay>,
    pub misses: Vec<IsolatedCacheMissReceipt>,
}

#[derive(Debug, Serialize)]
pub struct AttemptReceipt {
    pub task: String,
    pub attempt: u32,
    pub state: String,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
}
fn compare_action_basis(
    db: &Connection,
    task: &str,
    a: Uuid,
    b: Uuid,
) -> io::Result<Option<Vec<&'static str>>> {
    let mut query = db
        .prepare_cached("SELECT basis FROM isolated_cache_basis_v1 WHERE run=?1 AND task=?2")
        .map_err(sql_error)?;
    let mut read = |run: Uuid| -> io::Result<Option<Vec<u8>>> {
        let data: Option<Vec<u8>> = query
            .query_row(params![run.to_string(), task], |row| row.get(0))
            .optional()
            .map_err(sql_error)?;
        if data.as_ref().is_some_and(|data| data.len() != 6 * 32) {
            return Err(invalid("recorded isolated action basis has invalid width"));
        }
        Ok(data)
    };
    let (Some(a), Some(b)) = (read(a)?, read(b)?) else {
        return Ok(None);
    };
    Ok(Some(
        [
            "inputs",
            "pipeline_policy",
            "executable",
            "task_definition",
            "dependency_outputs",
            "runtime_scope",
        ]
        .into_iter()
        .zip(a.chunks_exact(32).zip(b.chunks_exact(32)))
        .filter_map(|(name, (a, b))| (a != b).then_some(name))
        .collect(),
    ))
}

/// Explicit spool deployments must not be silently interpreted by old Runtime readers.
pub(crate) const SPOOLED_RUNTIME_SCHEMA: u32 = 5;

impl RunStore {
    pub fn open(metadata: &Path, create: bool) -> io::Result<Self> {
        let root = metadata.join("runtime");
        if create {
            match fs::create_dir(&root) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err(invalid("runtime path is not an ordinary directory"));
        }
        let store = Self {
            root,
            read_only_runtime: false,
            artifact_byte_budget: crate::artifacts::DEFAULT_ARTIFACT_BYTES,
            #[cfg(unix)]
            observe_isolated_cache: false,
            #[cfg(unix)]
            cache_donor: None,
            #[cfg(all(unix, feature = "signing"))]
            cache_capsules: None,
        };
        if create {
            let mut c = database(&store.root, true)?;
            c.pragma_update(None, "journal_mode", "WAL")
                .map_err(sql_error)?;
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            if version(&tx)? == 0 {
                tx.execute_batch(
                    "CREATE TABLE runs(id TEXT PRIMARY KEY,history BLOB NOT NULL,content BLOB NOT NULL,
                       pipeline BLOB NOT NULL,config BLOB NOT NULL,definition TEXT NOT NULL,
                       state TEXT NOT NULL CHECK(state IN ('planned','running','succeeded','failed','interrupted','cancelled')),
                       CHECK(length(history)=32 AND length(content)=32 AND length(pipeline)=32 AND length(config)=32)) WITHOUT ROWID, STRICT;
                     CREATE TABLE attempts(run TEXT NOT NULL REFERENCES runs(id),task TEXT NOT NULL,ordinal INTEGER NOT NULL,
                        attempt INTEGER NOT NULL CHECK(attempt>0),
                        state TEXT NOT NULL CHECK(state IN ('queued','running','succeeded','failed','blocked','interrupted','cancelled')),
                        exit_code INTEGER,reason TEXT,PRIMARY KEY(run,task,attempt)) WITHOUT ROWID, STRICT;
                     PRAGMA user_version=1;"
                ).map_err(sql_error)?;
            }
            if version(&tx)? == 1 {
                tx.execute_batch("ALTER TABLE runs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1));
                    ALTER TABLE runs ADD COLUMN created_seconds INTEGER NOT NULL DEFAULT 0;
                    PRAGMA user_version=2;").map_err(sql_error)?;
            }
            if version(&tx)? == 2 {
                tx.execute_batch("ALTER TABLE runs ADD COLUMN impact TEXT; PRAGMA user_version=3;")
                    .map_err(sql_error)?;
            }
            if version(&tx)? == 3 {
                tx.execute_batch(
                    "ALTER TABLE runs ADD COLUMN retry_of TEXT REFERENCES runs(id);
                    PRAGMA user_version=4;",
                )
                .map_err(sql_error)?;
            }
            if !matches!(version(&tx)?, 4..=SPOOLED_RUNTIME_SCHEMA) {
                return Err(invalid("unknown runtime schema"));
            }
            tx.execute_batch("CREATE INDEX IF NOT EXISTS runs_by_history ON runs(history);")
                .map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
        }
        if !matches!(
            version(&database(&store.root, false)?)?,
            1..=SPOOLED_RUNTIME_SCHEMA
        ) {
            return Err(invalid("unknown runtime schema"));
        }
        Ok(store)
    }
    pub fn open_read_only(metadata: &Path) -> io::Result<Self> {
        let store = Self {
            root: metadata.join("runtime"),
            read_only_runtime: true,
            artifact_byte_budget: crate::artifacts::DEFAULT_ARTIFACT_BYTES,
            #[cfg(unix)]
            observe_isolated_cache: false,
            #[cfg(unix)]
            cache_donor: None,
            #[cfg(all(unix, feature = "signing"))]
            cache_capsules: None,
        };
        if !matches!(version(&store.connection()?)?, 1..=SPOOLED_RUNTIME_SCHEMA) {
            return Err(invalid("read-only runtime schema is unsupported"));
        }
        Ok(store)
    }

    /// Set an independent operator budget for this RunStore handle's streamed
    /// output capture, verification, and materialization. Metadata identity,
    /// configured rollout budgets, and the Run's provider are unchanged.
    pub fn with_artifact_byte_budget(mut self, bytes: Option<u64>) -> Self {
        if let Some(bytes) = bytes {
            self.artifact_byte_budget = bytes;
        }
        self
    }

    /// Collect best-effort diagnostics for isolated host cache Runs only.
    #[cfg(unix)]
    pub fn with_isolated_cache_observations(mut self) -> Self {
        self.observe_isolated_cache = true;
        self
    }

    #[cfg(unix)]
    pub(crate) fn set_host_cache_donor(
        &mut self,
        destination: &crate::project::Project,
        donor: &crate::project::ReadOnlyProjectIdentity,
    ) -> io::Result<()> {
        if self.root
            != destination
                .info()
                .root
                .join(".ravel-project")
                .join("runtime")
        {
            return Err(invalid(
                "cache recipient runtime is not attached to the selected Project",
            ));
        }
        if destination.info().id == donor.id() {
            return Err(invalid("trusted cache donor must be a different Project"));
        }
        match Self::open_read_only(&donor.root().join(".ravel-project")) {
            Ok(donor_store) => {
                self.cache_donor = Some((donor.id(), Box::new(donor_store)));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub fn record(&self, plan: &PipelinePlan) -> io::Result<Uuid> {
        let id = Uuid::new_v4();
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        Self::insert_execution(&tx, id, plan, RunScope::Full, None)?;
        tx.commit().map_err(sql_error)?;
        Ok(id)
    }

    pub(crate) fn insert_execution(
        tx: &Transaction<'_>,
        id: Uuid,
        plan: &PipelinePlan,
        scope: RunScope<'_>,
        retry_of: Option<Uuid>,
    ) -> io::Result<()> {
        if plan.definition.identity()? != plan.pipeline || plan.definition.order()? != plan.order {
            return Err(invalid("Run plan does not match its pipeline identity"));
        }
        let impact = match scope {
            RunScope::Full => None,
            #[cfg(all(
                target_os = "linux",
                target_arch = "x86_64",
                feature = "linux-static-policy"
            ))]
            RunScope::RestrictedStatic(snapshot) => {
                let mut scope = serde_json::json!({"development_policy":"linux-static-v1"});
                if let Some(snapshot) = snapshot {
                    scope["static_policy_snapshot"] =
                        serde_json::Value::String(snapshot.to_string());
                }
                Some(scope.to_string())
            }
            RunScope::Focused(impact, [], None) => {
                Some(serde_json::to_string(impact).map_err(io::Error::other)?)
            }
            RunScope::Focused(impact, observed, projection) => {
                fn no_observations(items: &[CompilerObservation]) -> bool {
                    items.is_empty()
                }
                #[derive(Serialize)]
                struct ObservedImpact<'a> {
                    #[serde(flatten)]
                    decision: &'a Impact,
                    #[serde(skip_serializing_if = "no_observations")]
                    observed: &'a [CompilerObservation],
                    #[serde(skip_serializing_if = "Option::is_none")]
                    source_projection: Option<&'a crate::pipeline::SourceProjection>,
                }
                Some(
                    serde_json::to_string(&ObservedImpact {
                        decision: impact,
                        observed,
                        source_projection: projection,
                    })
                    .map_err(io::Error::other)?,
                )
            }
            RunScope::Projected(id) => Some(projected_scope(id).to_string()),
            #[cfg(any(
                target_os = "linux",
                target_os = "macos",
                all(windows, feature = "windows-host")
            ))]
            RunScope::GitlinkInputs(inputs) => {
                Some(serde_json::json!({"gitlink_inputs": inputs}).to_string())
            }
            #[cfg(any(
                target_os = "linux",
                target_os = "macos",
                all(windows, feature = "windows-host")
            ))]
            RunScope::LfsInputs(inputs) => {
                Some(serde_json::json!({"lfs_inputs": inputs}).to_string())
            }
            RunScope::Composition(id) => {
                Some(serde_json::json!({"composition_experiment":id.to_string()}).to_string())
            }
            #[cfg(any(unix, all(windows, feature = "windows-host")))]
            RunScope::ArchiveRebuild(archive, selected) => {
                let mut card = serde_json::json!({"archive_rebuild": archive.to_string()});
                if let Some(selected) = selected {
                    card["archived_task_selection"] =
                        serde_json::to_value(selected).map_err(io::Error::other)?;
                }
                Some(card.to_string())
            }
            RunScope::ProposalPreview(operation, selected) => {
                let mut scope = serde_json::json!({"proposal_preview": operation.to_string()});
                if let Some(selected) = selected {
                    scope["preview_task_selection"] =
                        serde_json::to_value(selected).map_err(io::Error::other)?;
                }
                Some(scope.to_string())
            }
            #[cfg(any(test, all(windows, feature = "windows-host")))]
            RunScope::WindowsProjectSnapshot(snapshot) => Some(
                serde_json::json!({"windows_project_snapshot": snapshot.to_string()}).to_string(),
            ),
        };
        if let Some(prior) = retry_of {
            let retry_error = match scope {
                RunScope::Full => {
                    "retry requires an unsuccessful terminal full Run with exact pinned inputs"
                }
                #[cfg(any(test, all(windows, feature = "windows-host")))]
                RunScope::WindowsProjectSnapshot(_) => {
                    "retry requires an unsuccessful Windows Project development Run with exact pinned inputs"
                }
                _ => return Err(invalid("cannot combine retry and this scoped coverage")),
            };
            let eligible: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1
                    AND history=?2 AND content=?3 AND pipeline=?4 AND config=?5
                    AND state IN ('failed','interrupted','cancelled') AND impact IS ?6)",
                    params![
                        prior.to_string(),
                        &plan.history.0[..],
                        &plan.content.0[..],
                        &plan.pipeline.0[..],
                        &plan.config.0[..],
                        impact.as_deref(),
                    ],
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            if !eligible {
                return Err(invalid(retry_error));
            }
        }
        tx.execute(
            "INSERT INTO runs(id,history,content,pipeline,config,definition,state,created_seconds) VALUES(?1,?2,?3,?4,?5,?6,'planned',unixepoch())",
            params![
                id.to_string(),
                &plan.history.0[..],
                &plan.content.0[..],
                &plan.pipeline.0[..],
                &plan.config.0[..],
                plan.definition.canonical()?,
            ],
        )
        .map_err(sql_error)?;
        if let Some(impact) = impact {
            tx.execute(
                "UPDATE runs SET impact=?1 WHERE id=?2",
                params![impact, id.to_string()],
            )
            .map_err(sql_error)?;
        }
        if let Some(prior) = retry_of {
            tx.execute(
                "UPDATE runs SET retry_of=?1 WHERE id=?2",
                params![prior.to_string(), id.to_string()],
            )
            .map_err(sql_error)?;
        }
        crate::deployment_follow::ensure_run_sequence(tx)?;
        tx.execute("INSERT INTO ordered_runs(run) VALUES(?1)", [id.to_string()])
            .map_err(sql_error)?;
        for (i, name) in plan.order.iter().enumerate() {
            tx.execute(
                "INSERT INTO attempts VALUES(?1,?2,?3,1,'queued',NULL,NULL)",
                params![id.to_string(), name, i],
            )
            .map_err(sql_error)?;
        }
        Ok(())
    }
    pub fn receipt(&self, id: Uuid) -> io::Result<RunReceipt> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        Self::receipt_in(&tx, version(&tx)?, id)
    }

    pub(crate) fn receipt_in(c: &Connection, schema: u32, id: Uuid) -> io::Result<RunReceipt> {
        let mut encoded_id = Uuid::encode_buffer();
        let key: &str = id.hyphenated().encode_lower(&mut encoded_id);
        let query = match schema {
            4 => {
                "SELECT history,content,pipeline,config,state,impact,retry_of FROM runs WHERE id=?1"
            }
            3 => "SELECT history,content,pipeline,config,state,impact,NULL FROM runs WHERE id=?1",
            _ => "SELECT history,content,pipeline,config,state,NULL,NULL FROM runs WHERE id=?1",
        };
        let (history, content, pipeline, config, state, impact, retry_of) = c
            .prepare_cached(query)
            .map_err(sql_error)?
            .query_row([key], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Run not found"))?;
        let mut q=c.prepare_cached("SELECT task,attempt,state,exit_code,reason FROM attempts WHERE run=?1 ORDER BY ordinal,attempt").map_err(sql_error)?;
        let attempts = q
            .query_map([key], |r| {
                let state: String = r.get(2)?;
                let reason: Option<String> = r.get(4)?;
                let state = if impact.is_some()
                    && state == "blocked"
                    && matches!(
                        reason.as_deref(),
                        Some(IMPACT_SKIP_REASON | PREVIEW_SKIP_REASON)
                    ) {
                    "skipped".into()
                } else {
                    state
                };
                Ok(AttemptReceipt {
                    task: r.get(0)?,
                    attempt: r.get(1)?,
                    state,
                    exit_code: r.get(3)?,
                    reason,
                })
            })
            .map_err(sql_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?;
        let coverage: Option<serde_json::Value> = impact
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(io::Error::other)?;
        let cache_of = coverage
            .as_ref()
            .and_then(|v| v.get("cache_of"))
            .map(|id| {
                id.as_str()
                    .ok_or_else(|| invalid("cache replay Run UUID is not a string"))?
                    .parse::<Uuid>()
                    .map_err(io::Error::other)
            })
            .transpose()?;
        let projected_inputs = coverage
            .as_ref()
            .and_then(|v| v.get("projected_inputs"))
            .map(|value| {
                let id: ObjectId = value
                    .as_str()
                    .ok_or_else(|| invalid("projected input identity is not a string"))?
                    .parse()
                    .map_err(io::Error::other)?;
                Ok::<_, io::Error>(id.to_string())
            })
            .transpose()?;
        let mut task_replays = if coverage
            .as_ref()
            .and_then(|value| value.get("isolated_task_replays"))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            let mut query = c.prepare_cached(
                "SELECT task,producer,action FROM isolated_task_replays WHERE run=?1 ORDER BY task",
            ).map_err(sql_error)?;
            let rows = query
                .query_map([key], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(sql_error)?;
            rows.map(|row| {
                let (task, producer, action) = row.map_err(sql_error)?;
                Ok(TaskReplay {
                    task,
                    producer: producer.parse().map_err(io::Error::other)?,
                    action: hex(action)?,
                    producer_project: None,
                    capsule: None,
                })
            })
            .collect::<io::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        if coverage.as_ref()
            .and_then(|value| value.get("isolated_task_replays"))
            .and_then(serde_json::Value::as_bool) == Some(true)
            && c.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='external_isolated_task_replays' AND type='table')",
                [], |row| row.get::<_, bool>(0)
            ).map_err(sql_error)?
        {
            let has_cert: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='signed_isolated_task_replays' AND type='table')",
                [], |row| row.get(0)
            ).map_err(sql_error)?;
            let sql = if has_cert {
                "SELECT r.task,r.producer,r.action,r.project,c.statement,c.signer
                 FROM external_isolated_task_replays r
                 LEFT JOIN signed_isolated_task_replays c ON c.run=r.run AND c.task=r.task
                 WHERE r.run=?1 ORDER BY r.task"
            } else {
                "SELECT task,producer,action,project,NULL,NULL
                 FROM external_isolated_task_replays WHERE run=?1 ORDER BY task"
            };
            let mut query = c.prepare_cached(sql).map_err(sql_error)?;
            let rows = query.query_map([key], |row| Ok((
                row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?, row.get::<_, String>(3)?,
                row.get::<_, Option<Vec<u8>>>(4)?, row.get::<_, Option<String>>(5)?,
            ))).map_err(sql_error)?;
            for row in rows {
                let (task, producer, action, project, statement, signer) = row.map_err(sql_error)?;
                let capsule = match (statement, signer) {
                    (None, None) => None,
                    (Some(statement), Some(signer)) => {
                        if signer.parse::<ObjectId>().map_err(io::Error::other)?.to_string() != signer {
                            return Err(invalid("noncanonical signed cache signer identity"));
                        }
                        Some(CapsuleReplayProof { statement: hex(statement)?, signer })
                    }
                    _ => return Err(invalid("incomplete signed cache replay evidence")),
                };
                task_replays.push(TaskReplay {
                    task,
                    producer: producer.parse().map_err(io::Error::other)?,
                    action: hex(action)?,
                    producer_project: Some(project.parse().map_err(io::Error::other)?),
                    capsule,
                });
            }
            task_replays.sort_unstable_by(|a, b| a.task.cmp(&b.task));
            if task_replays.windows(2).any(|pair| pair[0].task == pair[1].task) {
                return Err(invalid("multiple reuse receipts for one task"));
            }
        }
        let native_programs = native_program_proof(c, id, &pipeline)?;
        Ok(RunReceipt {
            id,
            history: hex(history)?,
            content: hex(content)?,
            pipeline: hex(pipeline)?,
            config: hex(config)?,
            state,
            full_coverage: coverage.is_none(),
            native_programs,
            cache_of,
            retry_of: retry_of
                .map(|id| id.parse::<Uuid>().map_err(io::Error::other))
                .transpose()?,
            impact: if cache_of.is_some() || projected_inputs.is_some() || !task_replays.is_empty()
            {
                None
            } else {
                coverage
            },
            projected_inputs,
            task_replays,
            attempts,
        })
    }
    /// Read optional isolated host cache observations. This side table is
    /// deliberately outside the Run receipt used for validation authority.
    pub fn isolated_cache_report(&self, id: Uuid) -> io::Result<IsolatedCacheReport> {
        self.isolated_cache_report_against(id, None)
    }

    /// Explain observed action differences between two exact Runs. This
    /// optional evidence never decides reuse or qualifies a release.
    pub fn isolated_cache_report_against(
        &self,
        id: Uuid,
        baseline: Option<Uuid>,
    ) -> io::Result<IsolatedCacheReport> {
        let mut connection = self.connection()?;
        let db = connection.transaction().map_err(sql_error)?;
        let schema = version(&db)?;
        let run = Self::receipt_in(&db, schema, id)?;
        if let Some(baseline) = baseline {
            Self::receipt_in(&db, schema, baseline)?;
        }
        let has_basis = baseline.is_some()
            && db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema
              WHERE type='table' AND name='isolated_cache_basis_v1')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)?;
        let exists = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
              WHERE type='table' AND name='isolated_cache_misses')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
        let mut misses = Vec::new();
        if exists {
            let mut statement = db.prepare(
                "SELECT task,reason FROM isolated_cache_misses WHERE run=?1 ORDER BY task LIMIT 257"
            ).map_err(sql_error)?;
            let mut rows = statement.query([id.to_string()]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                if misses.len() == 256 {
                    return Err(invalid("isolated cache report exceeds task bound"));
                }
                let task: String = row.get(0).map_err(sql_error)?;
                if !run.attempts.iter().any(|attempt| attempt.task == task) {
                    return Err(invalid(
                        "isolated cache observation refers to an unknown task",
                    ));
                }
                let code: String = row.get(1).map_err(sql_error)?;
                let reason = IsolatedCacheMiss::ALL
                    .into_iter()
                    .find(|item| item.code() == code)
                    .ok_or_else(|| invalid("unrecognized isolated cache observation reason"))?;
                let changed_basis = match baseline.filter(|_| has_basis) {
                    Some(baseline) => compare_action_basis(&db, &task, baseline, id)?,
                    None => None,
                };
                misses.push(IsolatedCacheMissReceipt {
                    task,
                    reason,
                    changed_basis,
                });
            }
        }
        Ok(IsolatedCacheReport {
            run: id,
            compared_to: baseline,
            state: run.state,
            replays: run.task_replays,
            misses,
        })
    }

    pub fn recent(&self, limit: usize) -> io::Result<Vec<RunReceipt>> {
        if limit > 100 {
            return Err(invalid("Run listing limit cannot exceed 100"));
        }
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let schema = version(&tx)?;
        let ids = Self::recent_ids(&tx, schema, limit)?;
        ids.into_iter()
            .map(|id| Self::receipt_in(&tx, schema, id))
            .collect()
    }

    /// Page using stable Run identity rather than an offset. Each page reads
    /// its IDs and current receipts from one database snapshot.
    pub fn page(&self, limit: usize, before: Option<Uuid>) -> io::Result<RunPage> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Run page needs 1–100 receipts"));
        }
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let schema = version(&tx)?;
        let mut keys = Self::paged_ids(&tx, schema, limit + 1, before)?;
        let has_more = keys.len() > limit;
        keys.truncate(limit);
        let next_before = keys.last().copied().filter(|_| has_more);
        let runs = keys
            .into_iter()
            .map(|id| Self::receipt_in(&tx, schema, id))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(RunPage { runs, next_before })
    }

    fn recent_ids(c: &Connection, schema: u32, limit: usize) -> io::Result<Vec<Uuid>> {
        Self::paged_ids(c, schema, limit, None)
    }

    fn paged_ids(
        c: &Connection,
        schema: u32,
        limit: usize,
        before: Option<Uuid>,
    ) -> io::Result<Vec<Uuid>> {
        use rusqlite::OptionalExtension as _;

        fn read_ids(
            c: &Connection,
            sql: &str,
            params: impl rusqlite::Params,
        ) -> io::Result<Vec<Uuid>> {
            let mut q = c.prepare(sql).map_err(sql_error)?;
            let rows = q
                .query_map(params, |row| row.get::<_, String>(0))
                .map_err(sql_error)?;
            rows.map(|row| row.map_err(sql_error)?.parse().map_err(io::Error::other))
                .collect()
        }

        let before = before.map(|id| id.to_string());
        let missing = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Run cursor does not exist in this ledger",
            )
        };
        if schema < 2 {
            return match before {
                Some(before) => {
                    let present = c
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1)",
                            [&before],
                            |row| row.get::<_, bool>(0),
                        )
                        .map_err(sql_error)?;
                    if !present {
                        return Err(missing());
                    }
                    read_ids(
                        c,
                        "SELECT id FROM runs WHERE id>?1 ORDER BY id LIMIT ?2",
                        params![before, limit],
                    )
                }
                None => read_ids(c, "SELECT id FROM runs ORDER BY id LIMIT ?1", [limit]),
            };
        }
        let ordered = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='ordered_runs')",
            [], |row| row.get::<_, bool>(0),
        ).map_err(sql_error)?;
        let mut keys = Vec::new();
        let mut legacy_boundary = before.as_deref();
        if ordered {
            let sequence = before
                .as_ref()
                .map(|before| {
                    c.query_row(
                        "SELECT sequence FROM ordered_runs JOIN runs ON runs.id=ordered_runs.run WHERE run=?1",
                        [before],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()
                    .map_err(sql_error)
                })
                .transpose()?
                .flatten();
            keys = match (before.as_ref(), sequence) {
                (Some(_), Some(upper)) => {
                    legacy_boundary = None;
                    read_ids(
                        c,
                        "SELECT run FROM ordered_runs WHERE sequence<?1 ORDER BY sequence DESC LIMIT ?2",
                        params![upper, limit],
                    )?
                }
                (None, _) => read_ids(
                    c,
                    "SELECT run FROM ordered_runs ORDER BY sequence DESC LIMIT ?1",
                    [limit],
                )?,
                (Some(_), None) => Vec::new(),
            };
        }
        if keys.len() == limit {
            return Ok(keys);
        }
        // Legacy rows sort after all sequenced Runs. A cursor in legacy
        // space does not move back into the ordered sequence.
        let remaining = limit - keys.len();
        let legacy = if ordered {
            "NOT EXISTS (SELECT 1 FROM ordered_runs WHERE run=runs.id)"
        } else {
            "1"
        };
        let sql_base = format!("SELECT id FROM runs WHERE {legacy}");
        if let Some(before) = legacy_boundary {
            let seconds = c
                .query_row(
                    "SELECT created_seconds FROM runs WHERE id=?1",
                    [before],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(missing)?;
            keys.extend(read_ids(
                c,
                &format!(
                    "{sql_base} AND (created_seconds<?1 OR (created_seconds=?1 AND id>?2))
                 ORDER BY created_seconds DESC,id LIMIT ?3"
                ),
                params![seconds, before, remaining],
            )?);
        } else {
            keys.extend(read_ids(
                c,
                &format!("{sql_base} ORDER BY created_seconds DESC,id LIMIT ?1"),
                [remaining],
            )?);
        }
        Ok(keys)
    }

    /// Newest recorded full success for the exact source and intended pipeline.
    pub(crate) fn latest_full_success(
        &self,
        history: ObjectId,
        content: ObjectId,
        pipeline: ObjectId,
    ) -> io::Result<Option<Uuid>> {
        let c = self.connection()?;
        if version(&c)? < 3 || !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='ordered_runs')",
            [], |row| row.get::<_, bool>(0),
        ).map_err(sql_error)? {
            return Ok(None);
        }
        c.query_row(
            "SELECT runs.id FROM ordered_runs JOIN runs ON runs.id=ordered_runs.run
             WHERE runs.history=?1 AND runs.content=?2 AND runs.pipeline=?3
               AND runs.state='succeeded' AND runs.impact IS NULL
               AND EXISTS(SELECT 1 FROM attempts WHERE attempts.run=runs.id)
               AND NOT EXISTS(SELECT 1 FROM attempts WHERE attempts.run=runs.id AND attempts.state<>'succeeded')
             ORDER BY ordered_runs.sequence DESC LIMIT 1",
            params![&history.0[..], &content.0[..], &pipeline.0[..]],
            |row| row.get::<_, String>(0),
        ).optional().map_err(sql_error)?.map(|id| id.parse().map_err(io::Error::other)).transpose()
    }

    pub fn request_cancel(&self, id: Uuid) -> io::Result<bool> {
        let c = self.connection()?;
        if version(&c)? < 2 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "older run store has no cancellation support",
            ));
        }
        Ok(c.execute(
            "UPDATE runs SET cancel_requested=1 WHERE id=?1 AND state='running'",
            [id.to_string()],
        )
        .map_err(sql_error)?
            == 1)
    }

    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    pub(crate) fn cancellation_requested(&self, id: Uuid) -> io::Result<bool> {
        let c = self.connection()?;
        c.query_row(
            "SELECT cancel_requested FROM runs WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .map_err(sql_error)
    }

    pub fn log(&self, id: Uuid, name: &str, stderr: bool) -> io::Result<Vec<u8>> {
        crate::io::read_bounded(self.log_file(id, name, stderr)?, RUN_LOG_LIMIT)
    }

    /// The last recorded lines of one bounded stream, without reading an
    /// unrelated prefix. A growing log is read only to its observed length.
    pub fn log_tail(
        &self,
        id: Uuid,
        name: &str,
        stderr: bool,
        lines: usize,
    ) -> io::Result<Vec<u8>> {
        let mut file = self.log_file(id, name, stderr)?;
        let length = file.metadata()?.len();
        tail_lines(&mut file, length, lines)
    }

    /// A fixed byte suffix for private diagnostic receipts, even for a single very long line.
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    pub(crate) fn diagnostic_log_suffix(
        &self,
        id: Uuid,
        name: &str,
        stderr: bool,
        maximum: usize,
    ) -> io::Result<Option<(Vec<u8>, bool)>> {
        let mut file = match self.log_file(id, name, stderr) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let length = file.metadata()?.len();
        if length > RUN_LOG_LIMIT {
            return Err(invalid("Run log exceeds its recorded stream byte limit"));
        }
        let kept = length.min(maximum as u64);
        file.seek(SeekFrom::Start(length - kept))?;
        let mut bytes = vec![0; kept as usize];
        file.read_exact(&mut bytes)?;
        Ok(Some((bytes, length != kept)))
    }

    fn log_file(&self, id: Uuid, name: &str, stderr: bool) -> io::Result<fs::File> {
        let c = self.connection()?;
        let ordinal: u32 = c
            .query_row(
                "SELECT ordinal FROM attempts WHERE run=?1 AND task=?2 AND attempt=1",
                params![id.to_string(), name],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        let file = self.root.join(id.to_string()).join(format!(
            "{ordinal}.{}",
            if stderr { "stderr" } else { "stdout" }
        ));
        crate::io::open_regular_nofollow(&file)
    }

    pub fn definition(&self, id: Uuid) -> io::Result<Pipeline> {
        let c = self.connection()?;
        let (bytes, expected): (String, Vec<u8>) = c
            .query_row(
                "SELECT definition,pipeline FROM runs WHERE id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql_error)?;
        let pipeline = Pipeline::parse(&bytes)?;
        if pipeline.identity()?.to_string() != hex(expected)? {
            return Err(invalid("stored pipeline doesn't match Run identity"));
        }
        Ok(pipeline)
    }
    pub(crate) fn connection(&self) -> io::Result<Connection> {
        if self.read_only_runtime {
            if !fs::symlink_metadata(&self.root)?.is_dir() {
                return Err(invalid("read-only runtime is not an ordinary directory"));
            }
            return crate::repository::database_read_only(&self.root);
        }
        database(&self.root, false)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
}
fn native_program_proof(
    connection: &Connection,
    id: Uuid,
    expected_pipeline: &[u8],
) -> io::Result<Option<NativeProgramProof>> {
    let present = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='run_native_programs' AND type='table')",
        [],
        |row| row.get::<_, bool>(0),
    ).map_err(sql_error)?;
    if !present {
        return Ok(None);
    }
    let recorded = connection
        .query_row(
            "SELECT variants.os, variants.arch, variants.program_set, runs.definition
         FROM run_native_programs variants JOIN runs ON runs.id=variants.run WHERE variants.run=?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    let Some((os, arch, program_set, definition)) = recorded else {
        return Ok(None);
    };
    let definition = Pipeline::parse(&definition)?;
    let proof = NativeProgramProof {
        os,
        arch,
        program_set: hex(program_set)?,
    };
    if definition.identity()?.0.as_slice() != expected_pipeline || !proof.matches(&definition) {
        return Err(invalid(
            "recorded native programs do not match the frozen Pipeline",
        ));
    }
    Ok(Some(proof))
}
const RUN_LOG_LIMIT: u64 = (1 << 20) + 128;

fn tail_lines(log: &mut (impl Read + Seek), length: u64, lines: usize) -> io::Result<Vec<u8>> {
    if length > RUN_LOG_LIMIT {
        return Err(invalid("Run log exceeds its recorded stream byte limit"));
    }
    if lines == 0 || length == 0 {
        return Ok(Vec::new());
    }
    let mut remaining = lines;
    let mut end = length;
    let mut buffer = [0u8; 8192];
    let first = 'find_start: loop {
        if end == 0 {
            break 0;
        }
        let start = end.saturating_sub(buffer.len() as u64);
        let window = &mut buffer[..(end - start) as usize];
        log.seek(SeekFrom::Start(start))?;
        log.read_exact(window)?;
        for (index, &byte) in window.iter().enumerate().rev() {
            let after = start + index as u64 + 1;
            // A terminal newline ends the last line, not an extra empty line.
            if byte == b'\n' && after != length {
                remaining -= 1;
                if remaining == 0 {
                    break 'find_start after;
                }
            }
        }
        end = start;
    };
    log.seek(SeekFrom::Start(first))?;
    let mut output = vec![0; (length - first) as usize];
    log.read_exact(&mut output)?;
    Ok(output)
}

fn hex(bytes: Vec<u8>) -> io::Result<String> {
    Ok(ObjectId(
        bytes
            .try_into()
            .map_err(|_| invalid("invalid Run identity"))?,
    )
    .to_string())
}
pub(crate) fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

#[cfg(test)]
mod recent_snapshot_tests {
    use super::*;

    #[test]
    fn windows_project_retries_require_the_same_scope_and_all_exact_pins() {
        let temp = tempfile::tempdir().unwrap();
        let store = RunStore::open(temp.path(), true).unwrap();
        let definition =
            Pipeline::parse("schema=1\nname='retry'\n[[tasks]]\nname='build'\nargv=['build']\n")
                .unwrap();
        let mut plan = PipelinePlan {
            pipeline: definition.identity().unwrap(),
            order: definition.order().unwrap(),
            definition,
            history: ObjectId([1; 32]),
            content: ObjectId([2; 32]),
            config: ObjectId([3; 32]),
        };
        let project = Uuid::new_v4();
        let full = store.record(&plan).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        let scope = RunScope::WindowsProjectSnapshot(plan.history);
        RunStore::insert_execution(&tx, project, &plan, scope, None).unwrap();
        tx.execute("UPDATE runs SET state='failed'", []).unwrap();
        let next = Uuid::new_v4();
        let try_retry = |plan: &PipelinePlan, scope, id| {
            RunStore::insert_execution(&tx, next, plan, scope, Some(id))
        };
        assert!(try_retry(&plan, RunScope::Full, project).is_err());
        assert!(try_retry(&plan, scope, full).is_err());
        assert!(
            try_retry(
                &plan,
                RunScope::WindowsProjectSnapshot(ObjectId([4; 32])),
                project
            )
            .is_err()
        );
        plan.config = ObjectId([4; 32]);
        assert!(try_retry(&plan, scope, project).is_err());
        plan.config = ObjectId([3; 32]);
        try_retry(&plan, scope, project).unwrap();
        tx.commit().unwrap();
        let original = store.receipt(project).unwrap();
        let retried = store.receipt(next).unwrap();
        assert_eq!(original.state, "failed");
        assert_eq!(retried.state, "planned");
        assert_eq!(retried.retry_of, Some(project));
        assert_eq!(original.impact, retried.impact);
        assert!(!retried.full_coverage);
        assert_eq!(retried.attempts[0].state, "queued");
    }

    #[test]
    fn keyset_pages_walk_modern_and_legacy_runs_without_readmitting_newer_inserts() {
        let temp = tempfile::tempdir().unwrap();
        let store = RunStore::open(temp.path(), true).unwrap();
        let definition = Pipeline::parse(
            "schema=1\nname='pagination'\n[[tasks]]\nname='build'\nargv=['build']\n",
        )
        .unwrap();
        let plan = PipelinePlan {
            pipeline: definition.identity().unwrap(),
            order: definition.order().unwrap(),
            definition,
            history: ObjectId([1; 32]),
            content: ObjectId([2; 32]),
            config: ObjectId([3; 32]),
        };
        let expected_ids = (1..=218).map(Uuid::from_u128).collect::<Vec<_>>();
        let legacy = [expected_ids[1], expected_ids[19], expected_ids[87]];
        let mut db = store.connection().unwrap();
        let write = db.transaction().unwrap();
        for &id in &expected_ids {
            RunStore::insert_execution(&write, id, &plan, RunScope::Full, None).unwrap();
        }
        for id in legacy {
            write
                .execute("DELETE FROM ordered_runs WHERE run=?1", [id.to_string()])
                .unwrap();
        }
        write
            .execute("UPDATE runs SET created_seconds=42", [])
            .unwrap();
        write.commit().unwrap();

        let mut expected = expected_ids
            .into_iter()
            .rev()
            .filter(|id| !legacy.contains(id))
            .collect::<Vec<_>>();
        expected.extend(legacy);
        let mut cursor = None;
        let mut found = Vec::new();
        for size in [71, 100, 45, 12] {
            let page = store.page(size, cursor).unwrap();
            found.extend(page.runs.into_iter().map(|run| run.id));
            cursor = page.next_before;
            if found.len() == 71 {
                let newest = store.record(&plan).unwrap();
                assert!(!expected.contains(&newest));
            }
        }
        assert_eq!(found, expected);
        assert!(cursor.is_none());
        let only_legacy = store.page(1, Some(legacy[0])).unwrap();
        assert_eq!(only_legacy.runs[0].id, legacy[1]);
        assert_eq!(only_legacy.next_before, Some(legacy[1]));
        assert_eq!(store.page(1, Some(legacy[2])).unwrap().runs.len(), 0);
        assert_eq!(
            store.page(20, Some(Uuid::nil())).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn recent_run_set_and_attempts_use_the_same_database_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let store = RunStore::open(temp.path(), true).unwrap();
        let definition =
            Pipeline::parse("schema=1\nname='recent'\n[[tasks]]\nname='build'\nargv=['build']\n")
                .unwrap();
        let plan = PipelinePlan {
            pipeline: definition.identity().unwrap(),
            order: definition.order().unwrap(),
            definition,
            history: ObjectId([1; 32]),
            content: ObjectId([2; 32]),
            config: ObjectId([3; 32]),
        };
        let original = store.record(&plan).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        let schema = version(&tx).unwrap();
        assert_eq!(RunStore::recent_ids(&tx, schema, 10).unwrap(), [original]);

        // A separately committed writer finishes the existing Run and adds
        // another after the reader has selected its IDs.
        let mut other = store.connection().unwrap();
        let write = other.transaction().unwrap();
        write
            .execute(
                "UPDATE runs SET state='succeeded' WHERE id=?1",
                [original.to_string()],
            )
            .unwrap();
        write
            .execute(
                "UPDATE attempts SET state='succeeded',exit_code=0 WHERE run=?1",
                [original.to_string()],
            )
            .unwrap();
        // Force tied wall-clock stamps and UUID order opposite to insertion.
        let newer = Uuid::from_u128(u128::MAX);
        RunStore::insert_execution(&write, newer, &plan, RunScope::Full, None).unwrap();
        write
            .execute("UPDATE runs SET created_seconds=42", [])
            .unwrap();
        write.commit().unwrap();
        let old = RunStore::receipt_in(&tx, schema, original).unwrap();
        assert_eq!(old.state, "planned");
        assert_eq!(old.attempts[0].state, "queued");
        assert_eq!(RunStore::recent_ids(&tx, schema, 10).unwrap(), [original]);
        drop(tx);

        let keys = store.recent(10).unwrap();
        assert_eq!(
            keys.iter().map(|row| row.id).collect::<Vec<_>>(),
            [newer, original]
        );
        let db = store.connection().unwrap();
        db.execute(
            "DELETE FROM ordered_runs WHERE run=?1",
            [original.to_string()],
        )
        .unwrap();
        assert_eq!(
            RunStore::recent_ids(&db, schema, 2).unwrap(),
            [newer, original]
        );
        let updated = keys.iter().find(|row| row.id == original).unwrap();
        assert_eq!(updated.state, "succeeded");
        assert_eq!(updated.attempts[0].exit_code, Some(0));
        assert_eq!(
            serde_json::to_value(updated).unwrap(),
            serde_json::to_value(store.receipt(original).unwrap()).unwrap()
        );
        assert!(store.recent(0).unwrap().is_empty());
        assert!(store.recent(101).is_err());
    }
}

#[cfg(test)]
mod log_tail_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bounded_tail_preserves_exact_last_lines_and_limits_reads() {
        let words: &[&[u8]] = &[
            b"",
            b"one",
            b"one\n",
            b"one\n\n",
            b"\n\xFF\r\nlast",
            b"\n\n",
        ];
        for &text in words {
            let rows = text.split_inclusive(|&ch| ch == b'\n').collect::<Vec<_>>();
            for n in 0..8 {
                let expected = rows[rows.len().saturating_sub(n)..].concat();
                assert_eq!(
                    tail_lines(&mut Cursor::new(text), text.len() as u64, n).unwrap(),
                    expected
                );
            }
        }

        struct Count {
            cursor: Cursor<Vec<u8>>,
            loaded: usize,
        }
        impl Read for Count {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                let result = self.cursor.read(out)?;
                self.loaded += result;
                Ok(result)
            }
        }
        impl Seek for Count {
            fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
                self.cursor.seek(to)
            }
        }
        let tail = b"one\n\ntwo\nlast";
        let mut large = b"discard this line\n".repeat(58_000);
        large.extend_from_slice(tail);
        large.extend_from_slice(b"ignored concurrent append");
        let observed = (large.len() - b"ignored concurrent append".len()) as u64;
        let mut fixture = Count {
            cursor: Cursor::new(large),
            loaded: 0,
        };
        assert_eq!(tail_lines(&mut fixture, observed, 4).unwrap(), tail);
        assert!(fixture.loaded <= 8192 + tail.len());
        assert!(tail_lines(&mut fixture, RUN_LOG_LIMIT + 1, 0).is_err());
        assert!(tail_lines(&mut Cursor::new(b"short"), 8190, 1).is_err());
    }
}
