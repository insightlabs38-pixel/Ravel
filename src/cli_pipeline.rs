use clap::{Args, Subcommand};
use ravel::{
    path::RepoPath,
    pipeline::PipelinePlan,
    project::Project,
    repository::Repository,
    run_store::{RunReceipt, RunStore},
    selector::Revision,
    snapshots::SnapshotSelector,
};
use serde_json::json;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

// Keep the portable archive arguments on separate derived builder frames.
fn print_artifact_projection(
    projection: ravel::artifacts::ArtifactProjection,
    json: bool,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"artifact_projection":projection})
        )
    } else {
        writeln!(
            out,
            "Materialized {} selected files from {}.",
            projection.artifact.entries.len(),
            projection.original_id
        )
    }
}

#[derive(Args)]
pub(super) struct ArtifactFileArgs {
    id: ravel::object::ObjectId,
    path: RepoPath,
    #[arg(long)]
    into: PathBuf,
    #[arg(long)]
    project: bool,
    /// Maximum bytes of the one selected payload.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct ExportArtifactArgs {
    id: ravel::object::ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Read from the enclosing Project's Runtime instead of the repository.
    #[arg(long)]
    project: bool,
    /// Maximum logical bytes to write. Defaults to 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Export one exact relative file instead of the whole artifact (repeatable).
    #[arg(long = "select")]
    files: Vec<RepoPath>,
}

#[derive(Args)]
pub(super) struct BackupArtifactPinsArgs {
    #[arg(long, required = true)]
    pin: Vec<ravel::refs::BranchName>,
    #[arg(long)]
    into: PathBuf,
    #[arg(long)]
    project: bool,
    /// Maximum distinct logical payload bytes, default 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct VerifyArtifactPinBackupArgs {
    backup: PathBuf,
    /// Exact backup ID from an independent receipt, including its recorded origin.
    #[arg(long)]
    expect_backup: Option<ravel::object::ObjectId>,
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct RecoverArtifactPinArgs {
    backup: PathBuf,
    #[arg(long)]
    pin: ravel::refs::BranchName,
    #[arg(long)]
    expect_artifact: ravel::object::ObjectId,
    /// Also bind the backup manifest and recorded origin to an independent receipt.
    #[arg(long)]
    expect_backup: Option<ravel::object::ObjectId>,
    #[arg(long)]
    into: PathBuf,
    /// Maximum logical bytes admitted for this selected output.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Recover one exact relative file instead of the whole pinned artifact (repeatable).
    #[arg(long = "select")]
    files: Vec<RepoPath>,
}

#[derive(Args)]
pub(super) struct ImportArtifactPinArgs {
    backup: PathBuf,
    #[arg(long)]
    pin: ravel::refs::BranchName,
    #[arg(long)]
    expect_artifact: ravel::object::ObjectId,
    /// Exact backup ID from an independent receipt.
    #[arg(long)]
    expect_backup: ravel::object::ObjectId,
    /// Use a distinct local pin name; defaults to the selected backup pin name.
    #[arg(long = "as")]
    local_name: Option<ravel::refs::BranchName>,
    #[arg(long)]
    project: bool,
    /// Maximum logical bytes admitted for this selected output.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct ImportArtifactPinsArgs {
    backup: PathBuf,
    /// Exact complete backup ID from an independently retained receipt.
    #[arg(long)]
    expect_backup: ravel::object::ObjectId,
    /// Prefix every local pin name to keep sets from different sources separate.
    #[arg(long)]
    prefix: Option<ravel::refs::BranchName>,
    #[arg(long)]
    project: bool,
    /// Maximum distinct decoded payload bytes admitted for the entire backup.
    #[arg(long)]
    distinct_byte_budget: Option<u64>,
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
#[derive(Args)]
pub(super) struct RunGitlinksArgs {
    path: RepoPath,
    /// Full exact native Commit, never the worktree or an implicit Git ref.
    #[arg(
        long,
        required_unless_present = "snapshot",
        conflicts_with = "snapshot"
    )]
    from: Option<ravel::object::ObjectId>,
    /// Full published Project Snapshot ID; donor paths are relative to its mounts.
    #[arg(long, requires = "component")]
    snapshot: Option<ravel::object::ObjectId>,
    /// Name of the Project component holding the pipeline definition.
    #[arg(long, requires = "snapshot")]
    component: Option<String>,
    /// Supply the exact independent repository for each Gitlink as PATH=LOCAL_GIT_REPOSITORY.
    #[arg(long = "bind", required = true)]
    bindings: Vec<ravel::materialize::GitlinkBinding>,
    /// Required authorization for code running on the host, not a sandbox.
    #[arg(long)]
    trusted_host: bool,
    /// Independent scratch parent on the Runtime filesystem; defaults to the repo parent.
    #[arg(long)]
    scratch: Option<PathBuf>,
    /// Maximum decoded approved donor bytes (default: 512 MiB).
    #[arg(long)]
    donor_byte_budget: Option<u64>,
    /// Admit oversized Git donor Blobs under this separate byte budget.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    #[arg(long)]
    output_byte_budget: Option<u64>,
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
#[derive(Args)]
pub(super) struct RunLfsArgs {
    path: RepoPath,
    /// Full native Commit for a standalone repository.
    #[arg(
        long,
        required_unless_present = "snapshot",
        conflicts_with = "snapshot"
    )]
    from: Option<ravel::object::ObjectId>,
    /// Full published Project Snapshot ID. Mount paths are relative to its composition.
    #[arg(long, requires = "component")]
    snapshot: Option<ravel::object::ObjectId>,
    /// Name of the Project component holding the pipeline definition.
    #[arg(long, requires = "snapshot")]
    component: Option<String>,
    /// An explicitly approved local LFS object directory. Never fetches.
    #[arg(long)]
    lfs_objects: PathBuf,
    /// Replace only these named root-relative paths in the private checkout.
    #[arg(long = "hydrate", required = true)]
    hydrate: Vec<RepoPath>,
    /// Required authorization for code running on the host, not a sandbox.
    #[arg(long)]
    trusted_host: bool,
    /// Independent scratch parent on the Runtime filesystem; defaults to the repo parent.
    #[arg(long)]
    scratch: Option<PathBuf>,
    /// Maximum logical bytes of selected LFS data (default: 512 MiB).
    #[arg(long)]
    lfs_byte_budget: Option<u64>,
    #[arg(long)]
    output_byte_budget: Option<u64>,
}

// Separate argument builders keep native debug CLI stack use bounded.
#[derive(Args)]
pub(super) struct RunArgs {
    #[command(flatten)]
    source: SourceArgs,
    /// Run trusted commands directly on this host; not a sandbox.
    #[arg(long, conflicts_with = "docker")]
    trusted_host: bool,
    /// Use pinned Docker tasks rather than host execution.
    #[arg(long)]
    docker: bool,
    /// Run a pinned local static helper with explicit Linux filesystem/socket restrictions.
    #[arg(long, conflicts_with_all = ["trusted_host", "docker", "proposal", "focus_from", "retry_of"])]
    restricted_static: bool,
    /// Maximum logical bytes per captured task output. Defaults to 512 MiB.
    #[arg(long, conflicts_with_all = ["reuse", "reuse_scoped", "host_cache_scope"])]
    output_budget: Option<u64>,
    /// Run the conservative impact set only; never creates full validation evidence.
    #[arg(long, conflicts_with = "proposal")]
    focus_from: Option<String>,
    /// Widen a focused Run using this exact fresh baseline Run's compiler outputs.
    #[arg(long, requires_all = ["focus_from", "depfile"])]
    observed_from: Option<Uuid>,
    /// Use one declared compiler dependency output per selected task.
    #[arg(long, requires = "observed_from", value_name = "TASK=OUTPUT")]
    depfile: Vec<String>,
    /// Reuse verified outputs only for an explicitly deterministic single OCI task.
    #[arg(long, requires = "docker", conflicts_with_all = ["focus_from", "proposal"])]
    reuse: bool,
    /// Run a deterministic OCI task with only its declared inputs mounted.
    #[arg(long = "reuse-scoped", requires = "docker", conflicts_with_all = ["reuse", "focus_from", "proposal", "retry_of"])]
    reuse_scoped: bool,
    /// Reuse verified outputs under a local operator's explicit toolchain scope, not as validation.
    #[arg(long, requires = "trusted_host", conflicts_with_all = ["focus_from", "proposal", "retry_of"])]
    host_cache_scope: Option<String>,
    /// Retain best-effort cache-miss reasons for an isolated trusted-host Run.
    #[arg(long, requires = "host_cache_scope")]
    host_cache_observe: bool,
    /// Read eligible fresh outputs from one other explicitly trusted local Project.
    #[arg(long, requires = "host_cache_scope")]
    host_cache_from_project: Option<std::path::PathBuf>,
    /// Use trusted signed isolated-action capsules from another Project (repeatable).
    #[cfg(all(unix, feature = "signing"))]
    #[arg(long, requires_all = ["host_cache_scope", "host_cache_capsule_key", "host_cache_capsule_project", "snapshot"], conflicts_with = "host_cache_from_project")]
    host_cache_capsule: Vec<std::path::PathBuf>,
    /// Public key independently trusted to sign the selected capsule.
    #[cfg(all(unix, feature = "signing"))]
    #[arg(long, requires = "host_cache_capsule")]
    host_cache_capsule_key: Option<std::path::PathBuf>,
    /// Exact producer Project UUID trusted for this capsule.
    #[cfg(all(unix, feature = "signing"))]
    #[arg(long, requires = "host_cache_capsule")]
    host_cache_capsule_project: Option<Uuid>,
    /// Start a fresh full Run from the exact inputs of a failed, interrupted or cancelled Run.
    #[arg(long, conflicts_with_all = ["focus_from", "proposal", "reuse"])]
    retry_of: Option<Uuid>,
}

#[derive(Args)]
pub(super) struct ImpactArgs {
    #[command(flatten)]
    source: SourceArgs,
    /// Required for published sources; a prepared proposal always uses its recorded parent.
    #[arg(
        long,
        conflicts_with = "proposal",
        required_unless_present = "proposal"
    )]
    baseline: Option<String>,
    /// Use one fresh successful exact baseline Run as positive dependency evidence.
    #[arg(long, requires = "depfile", conflicts_with = "proposal")]
    observed_from: Option<Uuid>,
    /// Observe this declared task output as a supported compiler depfile.
    #[arg(long, requires = "observed_from", value_name = "TASK=OUTPUT")]
    depfile: Vec<String>,
}

#[derive(Args)]
pub(super) struct BisectArgs {
    #[arg(long)]
    good: Revision,
    #[arg(long)]
    bad: Revision,
    #[arg(long)]
    task: String,
    #[arg(long = "run", required = true)]
    runs: Vec<Uuid>,
    /// Execute additional exact probes under the provider recorded in the endpoint Runs.
    #[arg(long, requires = "pipeline", value_enum)]
    probe: Option<crate::cli_project::ProbeProvider>,
    /// Tracked pipeline path, relative to the repository root.
    #[arg(long, requires = "probe")]
    pipeline: Option<RepoPath>,
    /// Maximum additional Runs; default 4, maximum 12.
    #[arg(long, requires = "probe", value_parser = clap::value_parser!(u8).range(1..=12))]
    probe_budget: Option<u8>,
}

#[derive(Args)]
pub(super) struct ArtifactCensusArgs {
    /// Read from the enclosing Project's Runtime instead of the repository.
    #[arg(long)]
    project: bool,
    /// Also verify exact immutable payload bytes once per distinct Blob.
    #[arg(long)]
    deep: bool,
    /// Maximum distinct payload bytes admitted before deep verification. Defaults to 4 GiB.
    #[arg(long, requires = "deep")]
    verify_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct ArtifactPinArgs {
    name: ravel::refs::BranchName,
    id: ravel::object::ObjectId,
    #[arg(long)]
    project: bool,
    /// Maximum logical bytes to verify. Defaults to 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Args)]
pub(super) struct ArtifactPinSetArgs {
    /// TOML plan with exact expected and new artifact identities.
    plan: PathBuf,
    #[arg(long)]
    project: bool,
    /// Maximum aggregate logical payload bytes to verify. Defaults to 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

fn load_artifact_pin_set(plan: &Path) -> io::Result<Vec<ravel::artifacts::ArtifactPinChange>> {
    use std::io::Read;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        name: String,
        expected: Option<String>,
        artifact: Option<String>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Plan {
        schema: u8,
        pins: Vec<Entry>,
    }
    const LIMIT: u64 = 1 << 20;
    let mut text = String::new();
    std::fs::File::open(plan)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "artifact pin plan is larger than 1 MiB",
        ));
    }
    let plan: Plan = toml::from_str(&text).map_err(io::Error::other)?;
    if plan.schema != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported artifact pin plan schema",
        ));
    }
    plan.pins
        .into_iter()
        .map(|change| {
            Ok(ravel::artifacts::ArtifactPinChange {
                name: change.name.parse().map_err(io::Error::other)?,
                expected: change
                    .expected
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(io::Error::other)?,
                artifact: change
                    .artifact
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(io::Error::other)?,
            })
        })
        .collect()
}

#[derive(Args)]
pub(super) struct StandaloneArtifactLineageArgs {
    id: ravel::object::ObjectId,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// Continue after the exact artifact Run link returned on the previous page.
    #[arg(long)]
    after_run: Option<ravel::artifact_lineage::ArtifactRunCursor>,
    /// Also consider inactive retained deployment generations.
    #[arg(long)]
    history: bool,
}

#[derive(Subcommand)]
pub(super) enum PipelineCommand {
    /// Run explicitly trusted host tasks using a pinned native source with offline Gitlink donors.
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    RunGitlinks(RunGitlinksArgs),
    /// Run a pinned pipeline with explicitly hydrated local Git LFS paths.
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    RunLfs(RunLfsArgs),
    /// Parse and validate a pinned pipeline without executing it.
    Validate(SourceArgs),
    /// Explain task impact from an exact immutable baseline, without running commands.
    Impact(ImpactArgs),
    /// Preview schema-aware three-way integration of a committed Ravel pipeline.
    MergePlan {
        path: RepoPath,
        #[arg(long)]
        base: Revision,
        #[arg(long)]
        ours: Revision,
        #[arg(long)]
        theirs: Revision,
    },
    /// Locate an observed regression on one repository first-parent path.
    Bisect(BisectArgs),
    /// Run exact pinned source with an explicitly authorized provider.
    Run(RunArgs),
    /// Run full CI for newly observed published Project tips under one exact pipeline.
    #[cfg(unix)]
    Watch {
        path: RepoPath,
        #[arg(long)]
        component: String,
        #[arg(long = "ref", default_value = "main")]
        reference: ravel::refs::BranchName,
        #[arg(long)]
        pipeline: ravel::object::ObjectId,
        /// Trust native code in every observed Snapshot on this Project ref.
        #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
        trusted_host: bool,
        /// Run only digest-pinned Docker tasks, never on the host.
        #[arg(long)]
        docker: bool,
        /// Observe the current tip and exit, for a foreground check or external scheduler.
        #[arg(long)]
        once: bool,
    },
    /// Inspect a durable Run and its attempts.
    Status {
        id: Uuid,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// Inspect an independent Run ledger without opening a Project.
        #[arg(long, conflicts_with = "project")]
        ledger: Option<std::path::PathBuf>,
    },
    /// Compare exact recorded Run inputs and attempts without running or validating anything.
    Compare {
        before: Uuid,
        after: Uuid,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// Use an independent composition or preview evidence ledger.
        #[arg(long, conflicts_with = "project")]
        ledger: Option<PathBuf>,
    },
    /// List recent Run receipts.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// List an independent Run ledger without opening a Project.
        #[arg(long, conflicts_with = "project")]
        ledger: Option<std::path::PathBuf>,
        /// Emit the next cursor for paging through older Runs.
        #[arg(long)]
        page: bool,
        /// Continue from this exact Run ID, excluding it from the result.
        #[arg(long)]
        before: Option<Uuid>,
    },
    /// Request cooperative cancellation from an active runner.
    Cancel {
        id: Uuid,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
    },
    /// Read a capped task output stream.
    Logs {
        id: Uuid,
        task: String,
        /// Read the task's standard error instead of standard output.
        #[arg(long)]
        stderr: bool,
        /// Return only the last N lines retained in this capped stream.
        #[arg(long)]
        tail: Option<usize>,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
    },
    /// Explain recorded isolated host cache replays and misses for a Run.
    CacheReport {
        id: Uuid,
        /// Explain observed action changes relative to this exact Run.
        #[arg(long)]
        against: Option<Uuid>,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
    },
    /// List artifact content identities and task provenance.
    Artifacts {
        id: Uuid,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// Also report the observed storage of distinct outputs for this Run.
        #[arg(long)]
        usage: bool,
    },
    /// Follow an exact artifact back to native Runs, pins and standalone deployments.
    ArtifactLineage(StandaloneArtifactLineageArgs),
    /// Observe the local runtime artifact store without reclaiming anything.
    ArtifactCensus(ArtifactCensusArgs),
    /// Pin an exact verified artifact independently of its Run or deployment.
    ArtifactPin(ArtifactPinArgs),
    /// Atomically create, retarget, or remove independently retained outputs.
    ArtifactPinSet(ArtifactPinSetArgs),
    /// Observe a page of explicit artifact retention pins.
    ArtifactPins {
        #[arg(long)]
        project: bool,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        after: Option<ravel::refs::BranchName>,
    },
    /// Remove only the named, exactly matched retention pin. Keep all bytes.
    ArtifactUnpin {
        name: ravel::refs::BranchName,
        #[arg(long)]
        expect_artifact: ravel::object::ObjectId,
        #[arg(long)]
        project: bool,
    },
    /// Independently back up an explicit set of Runtime artifact pins.
    BackupArtifactPins(BackupArtifactPinsArgs),
    /// Verify every declared body in a standalone artifact pin backup.
    VerifyArtifactPinBackup(VerifyArtifactPinBackupArgs),
    /// Recover one named exact artifact without accessing its original Runtime.
    RecoverArtifactPin(RecoverArtifactPinArgs),
    /// Import one backed-up artifact as retained content, not a Run or deployment.
    ImportArtifactPin(ImportArtifactPinArgs),
    /// Import every verified artifact pin in one transaction, without importing Runs.
    ImportArtifactPins(ImportArtifactPinsArgs),
    /// Export exact verified artifact files without replacing an existing destination.
    ExportArtifact(ExportArtifactArgs),
    /// Extract exact bytes into an ordinary file, without applying the recorded mode.
    ArtifactFile(ArtifactFileArgs),
    /// Serve a verified static artifact on a loopback listener.
    Preview {
        id: ravel::object::ObjectId,
        /// Require the artifact to belong to one exact successful Run.
        #[arg(long, requires = "task")]
        run: Option<Uuid>,
        /// Verify this exact task's recorded output before opening the preview.
        #[arg(long, requires = "run")]
        task: Option<String>,
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// Stop serving after this many requests.
        #[arg(long)]
        requests: Option<usize>,
        /// Verify large assets into private scratch and stream them, within this byte budget.
        #[arg(long)]
        spool_budget: Option<u64>,
    },
    /// Preview disjoint verified artifacts on loopback with one private disk spool.
    PreviewComposed {
        /// One route prefix and verified artifact ID: NAME=ARTIFACT_ID.
        #[arg(long = "mount", required = true)]
        mounts: Vec<String>,
        #[arg(long)]
        spool_budget: u64,
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
        /// Stop serving after this many requests.
        #[arg(long)]
        requests: Option<usize>,
    },
    /// Plan or retire one exact successful Run's private capture; retain artifacts and logs.
    #[cfg(target_os = "linux")]
    RetireCapture {
        id: Uuid,
        /// Independently identify the Run's exact native Commit or Project Snapshot.
        #[arg(long)]
        expect_history: ravel::object::ObjectId,
        /// Independently identify the Run's immutable pipeline.
        #[arg(long)]
        expect_pipeline: ravel::object::ObjectId,
        /// Verify retained artifacts and apply the retirement; otherwise inspect only.
        #[arg(long)]
        apply: bool,
        /// Use the Project's Runtime.
        #[arg(long)]
        project: bool,
        /// Admit this many logical bytes per retained artifact when applying the plan.
        #[arg(long, requires = "apply")]
        artifact_budget: Option<u64>,
    },
    /// Mark a stopped runner interrupted; does not replay commands.
    Recover {
        id: Uuid,
        /// Select the enclosing Project's Runtime instead of the repository.
        #[arg(long)]
        project: bool,
    },
}
#[derive(Args)]
pub(super) struct SourceArgs {
    path: RepoPath,
    /// Repository revision whose committed pipeline and source to use (default: the current commit).
    #[arg(long, conflicts_with_all = ["snapshot","proposal"])]
    from: Option<Revision>,
    /// Project Snapshot ref or ID whose pinned components to use (requires --component).
    #[arg(long, requires = "component")]
    snapshot: Option<SnapshotSelector>,
    /// Prepared Project proposal operation ID to use (requires --component).
    #[arg(long, requires = "component", conflicts_with = "snapshot")]
    proposal: Option<Uuid>,
    /// Project component whose pinned source holds the pipeline file.
    #[arg(long)]
    component: Option<String>,
}
pub(super) enum Source {
    Native(Repository),
    Project(Project),
}
#[cfg(unix)]
enum ReuseRequest<'a> {
    None,
    Docker,
    ProjectedDocker,
    #[cfg(feature = "signing")]
    Capsule(
        &'a str,
        (Uuid, &'a [std::path::PathBuf], &'a std::path::Path),
    ),
    Host(&'a str, Option<&'a std::path::Path>),
}
impl Source {
    pub(super) fn context(cli: &crate::Cli, project: bool) -> io::Result<Self> {
        if project {
            let at = cli
                .at
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            Ok(Self::Project(crate::cli_project::project_at(&at)?))
        } else {
            Ok(Self::Native(crate::repository_at(cli)?))
        }
    }
    fn plan(&self, args: &SourceArgs) -> io::Result<PipelinePlan> {
        match self {
            Self::Native(repo) => {
                repo.pipeline_plan(args.from.as_ref().unwrap_or(&Revision::Current), &args.path)
            }
            Self::Project(project) => {
                let component = args
                    .component
                    .as_deref()
                    .ok_or_else(|| bad("Project pipeline needs a component"))?;
                if let Some(id) = args.proposal {
                    project.proposal_pipeline_plan(id, component, &args.path)
                } else {
                    project.pipeline_plan(
                        args.snapshot.as_ref().ok_or_else(|| {
                            bad("Project pipeline needs --snapshot REF or --proposal ID")
                        })?,
                        component,
                        &args.path,
                    )
                }
            }
        }
    }
    pub(super) fn metadata(&self) -> PathBuf {
        match self {
            Self::Native(repo) => repo.info().root.join(".ravel"),
            Self::Project(project) => project.info().root.join(".ravel-project"),
        }
    }
    fn impact(
        &self,
        source: &SourceArgs,
        baseline: &str,
        pinned: Option<ravel::object::ObjectId>,
    ) -> io::Result<ravel::impact::Impact> {
        match self {
            Self::Native(repo) => {
                let target = pinned
                    .map(Revision::Commit)
                    .or_else(|| source.from.clone())
                    .unwrap_or(Revision::Current);
                repo.pipeline_impact(&target, &baseline.parse::<Revision>()?, &source.path)
            }
            Self::Project(project) => {
                let target = pinned
                    .map(SnapshotSelector::Id)
                    .or_else(|| source.snapshot.clone())
                    .ok_or_else(|| bad("Project impact requires a Snapshot"))?;
                project.pipeline_impact(
                    &target,
                    &baseline.parse::<SnapshotSelector>()?,
                    source
                        .component
                        .as_deref()
                        .ok_or_else(|| bad("Project impact requires a component"))?,
                    &source.path,
                )
            }
        }
    }
    #[cfg(unix)]
    fn run(
        &self,
        plan: &PipelinePlan,
        proposal: Option<Uuid>,
        docker: bool,
        impact: Option<(
            &ravel::impact::Impact,
            &[ravel::impact::CompilerObservation],
        )>,
        (reuse, observe_cache, output_budget): (ReuseRequest<'_>, bool, Option<u64>),
        retry_of: Option<Uuid>,
    ) -> io::Result<RunReceipt> {
        if docker != plan.definition.uses_oci() {
            return Err(bad(
                "execution provider must match the pinned pipeline: OCI tasks never fall back to the host",
            ));
        }
        let donor = if let ReuseRequest::Host(_, Some(path)) = &reuse {
            let Self::Project(target) = self else {
                return Err(bad(
                    "cross-Project cache reuse needs a destination Project Snapshot",
                ));
            };
            if plan.definition.isolated_jobs.is_none() {
                return Err(bad(
                    "cross-Project cache reuse requires a pinned isolated host DAG",
                ));
            }
            let source = Project::read_only_identity(path)?;
            if target.info().id == source.id() {
                return Err(bad("trusted cache donor must be a different Project"));
            }
            Some((target, source))
        } else {
            None
        };
        if observe_cache && plan.definition.isolated_jobs.is_none() {
            return Err(bad("cache observations require a pinned isolated host DAG"));
        }
        let store =
            RunStore::open(&self.metadata(), true)?.with_artifact_byte_budget(output_budget);
        let store = if observe_cache {
            store.with_isolated_cache_observations()
        } else {
            store
        };
        let materialize = |path: &std::path::Path| match self {
            Self::Native(repo) => repo
                .materialize_run_source(&Revision::Commit(plan.history), path)
                .map(|_| ()),
            Self::Project(project) => match proposal {
                Some(id) => project.materialize_proposal(id, path).map(|_| ()),
                None => project
                    .materialize_snapshot(&SnapshotSelector::Id(plan.history), path)
                    .map(|_| ()),
            },
        };
        if let Some(prior) = retry_of {
            store.retry_full_run(plan, prior, docker, materialize)
        } else {
            match reuse {
                ReuseRequest::Docker => store.run_cached_docker(plan, materialize),
                ReuseRequest::ProjectedDocker => match self {
                    Self::Native(repo) => store.run_cached_projected_docker(plan, repo),
                    Self::Project(project) => {
                        store.run_cached_projected_project_docker(plan, project)
                    }
                },
                #[cfg(feature = "signing")]
                ReuseRequest::Capsule(scope, inputs) => {
                    let Self::Project(target) = self else {
                        return Err(bad(
                            "portable cache reuse requires a published Project Snapshot",
                        ));
                    };
                    store.run_cached_host_from_capsules(plan, scope, target, inputs, materialize)
                }
                ReuseRequest::Host(scope, _) => match donor {
                    Some((target, source)) => store.run_cached_host_from_project(
                        plan,
                        scope,
                        target,
                        &source,
                        materialize,
                    ),
                    None => store.run_cached_host(plan, scope, materialize),
                },
                ReuseRequest::None => {
                    if let Some((impact, observed)) = impact {
                        if let Self::Project(project) = self {
                            return store
                                .run_project_focused(project, plan, impact, observed, docker);
                        }
                        store.run_focused_with_observations(
                            plan,
                            impact,
                            observed,
                            docker,
                            materialize,
                        )
                    } else if docker {
                        store.run_local_docker(plan, materialize)
                    } else {
                        store.run_trusted_host(plan, materialize)
                    }
                }
            }
        }
    }
}
#[cfg(unix)]
fn write_watch_json(
    mut out: impl Write,
    event: &ravel::project_watch::WatchEvent,
    recovered: Option<&RunReceipt>,
) -> io::Result<()> {
    #[derive(serde::Serialize)]
    struct Output<'a> {
        schema: u8,
        watch: &'a ravel::project_watch::WatchEvent,
        #[serde(skip_serializing_if = "Option::is_none")]
        recovered: Option<&'a RunReceipt>,
    }
    serde_json::to_writer(
        &mut out,
        &Output {
            schema: 1,
            watch: event,
            recovered,
        },
    )
    .map_err(io::Error::other)?;
    writeln!(out)
}

pub(super) fn write_impact_tasks(
    out: &mut impl Write,
    impact: &ravel::impact::Impact,
) -> io::Result<()> {
    if let Some(reason) = impact.fallback {
        writeln!(out, "Full validation: {reason}.")?;
    }
    for task in &impact.tasks {
        let action = if task.selected { "select" } else { "skip" };
        if let Some(trigger) = &task.trigger {
            writeln!(out, "{action} {}: {} ({trigger})", task.name, task.reason)?;
        } else {
            writeln!(out, "{action} {}: {}", task.name, task.reason)?;
        }
    }
    writeln!(out, "No commands were run.")
}

pub(super) fn run(cli: &crate::Cli, c: &PipelineCommand) -> io::Result<()> {
    match c {
        PipelineCommand::Validate(args) => {
            let plan = Source::context(cli, args.snapshot.is_some() || args.proposal.is_some())?
                .plan(args)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"pipeline":plan.pipeline.to_string(),"config":plan.config.to_string(),
                "history":plan.history.to_string(),"content":plan.content.to_string(),"order":plan.order,"executed":false})
                )
            } else {
                writeln!(
                    out,
                    "Validated pipeline {}: {}. No commands were run.",
                    plan.pipeline,
                    plan.order.join(" -> ")
                )
            }
        }
        PipelineCommand::MergePlan {
            path,
            base,
            ours,
            theirs,
        } => {
            let Source::Native(repo) = Source::context(cli, false)? else {
                return Err(bad("pipeline merge planning requires a native repository"));
            };
            let plan = repo.plan_pipeline_merge(base, ours, theirs, path)?;
            let mut out = io::stdout().lock();
            if cli.json {
                return writeln!(out, "{}", json!({"schema":1,"merge":plan,"executed":false}));
            }
            if let Some(id) = plan.pipeline {
                writeln!(
                    out,
                    "Clean pipeline plan: {id}; no resolution was recorded."
                )
            } else {
                for row in plan.conflicts {
                    writeln!(
                        out,
                        "{}: {}",
                        row.subject,
                        row.detail.as_deref().unwrap_or(row.reason)
                    )?;
                }
                Ok(())
            }
        }
        PipelineCommand::Bisect(BisectArgs {
            good,
            bad: bad_revision,
            task,
            runs,
            probe,
            pipeline,
            probe_budget,
        }) => {
            let Source::Native(repo) = Source::context(cli, false)? else {
                return Err(crate::cli_pipeline::bad(
                    "repository bisect requires a native repository",
                ));
            };
            let (report, fresh) = if let Some(provider) = probe {
                #[cfg(any(unix, all(windows, feature = "windows-host")))]
                {
                    use ravel::project_bisect::RepositoryBisectProbe;
                    let result = repo.bisect_probe(
                        good,
                        bad_revision,
                        task,
                        runs,
                        RepositoryBisectProbe {
                            path: pipeline
                                .as_ref()
                                .ok_or_else(|| bad("probe requires a pipeline file"))?,
                            provider: (*provider).into(),
                            budget: probe_budget.unwrap_or(4),
                        },
                    )?;
                    (result.report, Some((result.runs, result.stop)))
                }
                #[cfg(not(any(unix, all(windows, feature = "windows-host"))))]
                {
                    let _ = (provider, pipeline, probe_budget);
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "repository bisect probe execution is not qualified on this platform",
                    ));
                }
            } else {
                (
                    repo.bisect_evidence(good, bad_revision, task, runs)?,
                    None::<(Vec<Uuid>, &'static str)>,
                )
            };
            let mut out = io::stdout().lock();
            if cli.json {
                if let Some((runs, stop)) = fresh {
                    return writeln!(
                        out,
                        "{}",
                        json!({"schema":1,"bisect":report,
                            "executed":!runs.is_empty(),"probes":{"runs":runs,"stop":stop}})
                    );
                }
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"bisect":report,"executed":false})
                )
            } else {
                writeln!(
                    out,
                    "Repository bisect: {} ({} first-parent commits)",
                    report.status, report.commits
                )?;
                for (label, id) in [
                    ("Latest observed pass", report.latest_good),
                    ("Earliest observed failure", report.earliest_bad),
                    ("Next exact probe", report.next),
                ] {
                    if let Some(id) = id {
                        writeln!(out, "{label}: {id}")?;
                    }
                }
                if let Some((runs, stop)) = fresh {
                    writeln!(out, "Probe stop: {stop}")?;
                    for id in runs {
                        writeln!(out, "Run: {id}")?;
                    }
                }
                Ok(())
            }
        }
        PipelineCommand::Impact(ImpactArgs {
            source,
            baseline,
            observed_from,
            depfile,
        }) => {
            let mode =
                Source::context(cli, source.snapshot.is_some() || source.proposal.is_some())?;
            let observed_plan = observed_from.map(|_| mode.plan(source)).transpose()?;
            let mut decision = if let Some(operation) = source.proposal {
                let Source::Project(project) = &mode else {
                    return Err(bad("proposal impact requires a Project"));
                };
                project.proposal_pipeline_impact(
                    operation,
                    source
                        .component
                        .as_deref()
                        .ok_or_else(|| bad("proposal impact needs a component"))?,
                    &source.path,
                )?
            } else {
                mode.impact(
                    source,
                    baseline
                        .as_deref()
                        .ok_or_else(|| bad("impact requires an exact baseline"))?,
                    observed_plan.as_ref().map(|plan| plan.history),
                )?
            };
            let observed = match (observed_from, observed_plan) {
                (Some(prior), Some(plan)) => {
                    #[cfg(unix)]
                    {
                        decision.add_compiler_observations(
                            &plan,
                            &mode.metadata(),
                            *prior,
                            depfile,
                        )?
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = (prior, plan, depfile, &mut decision);
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "compiler observations are not qualified on this platform",
                        ));
                    }
                }
                _ => Vec::<ravel::impact::CompilerObservation>::new(),
            };
            let mut out = io::stdout().lock();
            if cli.json {
                let mut output = json!({"schema":1,"impact":decision,"executed":false});
                if !observed.is_empty() {
                    output["observed"] = json!(observed);
                }
                writeln!(out, "{output}")
            } else {
                write_impact_tasks(&mut out, &decision)
            }
        }
        #[cfg(any(
            target_os = "linux",
            target_os = "macos",
            all(windows, feature = "windows-host")
        ))]
        PipelineCommand::RunGitlinks(request) => {
            if !request.trusted_host {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Gitlink development Runs require explicit --trusted-host",
                ));
            }
            let donor_bytes = request.donor_byte_budget.unwrap_or(512 << 20);
            let receipt = match (request.from, request.snapshot, request.component.as_deref()) {
                (Some(commit), None, None) => {
                    let Source::Native(repo) = Source::context(cli, false)? else {
                        return Err(bad("the Gitlink Run requires a standalone repository"));
                    };
                    ravel::run_native_gitlink_inputs(
                        &repo,
                        ravel::GitlinkRunOptions {
                            pipeline: &request.path,
                            commit,
                            bindings: &request.bindings,
                            donor_bytes,
                            large_bytes: request.large_blob_budget,
                            scratch: request.scratch.as_deref(),
                            output_bytes: request.output_byte_budget,
                        },
                    )?
                }
                (None, Some(snapshot), Some(component)) => {
                    let Source::Project(project) = Source::context(cli, true)? else {
                        return Err(bad(
                            "the Gitlink Run requires an exact published Project Snapshot",
                        ));
                    };
                    ravel::run_project_gitlink_inputs(
                        &project,
                        ravel::ProjectGitlinkRunOptions {
                            pipeline: &request.path,
                            snapshot,
                            component,
                            bindings: &request.bindings,
                            donor_bytes,
                            large_bytes: request.large_blob_budget,
                            scratch: request.scratch.as_deref(),
                            output_bytes: request.output_byte_budget,
                        },
                    )?
                }
                _ => return Err(bad("choose --from or both --snapshot and --component")),
            };
            print(cli, &receipt)?;
            if receipt.state != "succeeded" {
                return Err(io::Error::other(format!(
                    "Run {} finished {}",
                    receipt.id, receipt.state
                )));
            }
            Ok(())
        }
        #[cfg(any(
            target_os = "linux",
            target_os = "macos",
            all(windows, feature = "windows-host")
        ))]
        PipelineCommand::RunLfs(request) => {
            if !request.trusted_host {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "LFS development Runs require explicit --trusted-host",
                ));
            }
            let input_bytes = request.lfs_byte_budget.unwrap_or(512 << 20);
            let receipt = match (request.from, request.snapshot, request.component.as_deref()) {
                (Some(commit), None, None) => {
                    let Source::Native(repo) = Source::context(cli, false)? else {
                        return Err(bad("the LFS Run requires a standalone repository"));
                    };
                    ravel::run_native_lfs_inputs(
                        &repo,
                        ravel::LfsRunOptions {
                            pipeline: &request.path,
                            commit,
                            paths: &request.hydrate,
                            object_store: &request.lfs_objects,
                            input_bytes,
                            output_bytes: request.output_byte_budget,
                            scratch: request.scratch.as_deref(),
                        },
                    )?
                }
                (None, Some(snapshot), Some(component)) => {
                    let Source::Project(project) = Source::context(cli, true)? else {
                        return Err(bad(
                            "the LFS Run requires an exact published Project Snapshot",
                        ));
                    };
                    ravel::run_project_lfs_inputs(
                        &project,
                        ravel::ProjectLfsRunOptions {
                            pipeline: &request.path,
                            snapshot,
                            component,
                            paths: &request.hydrate,
                            object_store: &request.lfs_objects,
                            input_bytes,
                            output_bytes: request.output_byte_budget,
                            scratch: request.scratch.as_deref(),
                        },
                    )?
                }
                _ => return Err(bad("choose --from or both --snapshot and --component")),
            };
            print(cli, &receipt)?;
            if receipt.state != "succeeded" {
                return Err(bad("LFS development Run did not succeed"));
            }
            Ok(())
        }
        PipelineCommand::Run(RunArgs {
            source,
            trusted_host,
            docker,
            restricted_static,
            output_budget,
            focus_from,
            observed_from,
            depfile,
            reuse,
            reuse_scoped,
            host_cache_scope,
            host_cache_observe,
            host_cache_from_project,
            #[cfg(all(unix, feature = "signing"))]
            host_cache_capsule,
            #[cfg(all(unix, feature = "signing"))]
            host_cache_capsule_key,
            #[cfg(all(unix, feature = "signing"))]
            host_cache_capsule_project,
            retry_of,
        }) => {
            if *restricted_static {
                #[cfg(all(
                    target_os = "linux",
                    target_arch = "x86_64",
                    feature = "linux-static-policy"
                ))]
                {
                    let context = Source::context(cli, source.snapshot.is_some())?;
                    let plan = context.plan(source)?;
                    let store = RunStore::open(&context.metadata(), true)?
                        .with_artifact_byte_budget(*output_budget);
                    let receipt = match context {
                        Source::Native(repo) => store.run_restricted_static(&plan, |into| {
                            repo.materialize(&Revision::Commit(plan.history), into)
                                .map(|_| ())
                        }),
                        Source::Project(project) => {
                            store.run_restricted_static_project(&plan, |into| {
                                project
                                    .materialize_snapshot(&SnapshotSelector::Id(plan.history), into)
                                    .map(|_| ())
                            })
                        }
                    }?;
                    print(cli, &receipt)?;
                    if receipt.state != "succeeded" {
                        return Err(io::Error::other(format!(
                            "Run {} finished {}",
                            receipt.id, receipt.state
                        )));
                    }
                    return Ok(());
                }
                #[cfg(not(all(
                    target_os = "linux",
                    target_arch = "x86_64",
                    feature = "linux-static-policy"
                )))]
                return Err(bad(
                    "restricted static runs require the optional Linux x86-64 policy build",
                ));
            }
            if !trusted_host && !docker {
                return Err(bad(
                    "select --trusted-host, --docker, or the explicitly supported --restricted-static profile",
                ));
            }
            #[cfg(unix)]
            {
                let context =
                    Source::context(cli, source.snapshot.is_some() || source.proposal.is_some())?;
                let plan = context.plan(source)?;
                let mut impact = focus_from
                    .as_deref()
                    .map(|base| context.impact(source, base, Some(plan.history)))
                    .transpose()?;
                let observed = if let Some(prior) = observed_from {
                    let decision = impact
                        .as_mut()
                        .ok_or_else(|| bad("compiler evidence requires a focused Run"))?;
                    decision.add_compiler_observations(
                        &plan,
                        &context.metadata(),
                        *prior,
                        depfile,
                    )?
                } else {
                    Vec::new()
                };
                let reuse = match host_cache_scope.as_deref() {
                    Some(scope) => ReuseRequest::Host(scope, host_cache_from_project.as_deref()),
                    None if *reuse_scoped => ReuseRequest::ProjectedDocker,
                    None if *reuse => ReuseRequest::Docker,
                    None => ReuseRequest::None,
                };
                #[cfg(feature = "signing")]
                let reuse = if !host_cache_capsule.is_empty() {
                    ReuseRequest::Capsule(
                        host_cache_scope
                            .as_deref()
                            .ok_or_else(|| bad("portable cache reuse needs a toolchain scope"))?,
                        (
                            host_cache_capsule_project.ok_or_else(|| {
                                bad("portable cache reuse needs a producer Project")
                            })?,
                            host_cache_capsule,
                            host_cache_capsule_key
                                .as_deref()
                                .ok_or_else(|| bad("portable cache reuse needs a public key"))?,
                        ),
                    )
                } else {
                    reuse
                };
                let receipt = context.run(
                    &plan,
                    source.proposal,
                    *docker,
                    impact
                        .as_ref()
                        .map(|decision| (decision, observed.as_slice())),
                    (reuse, *host_cache_observe, *output_budget),
                    *retry_of,
                )?;
                print(cli, &receipt)?;
                if receipt.state != "succeeded" {
                    return Err(io::Error::other(format!(
                        "Run {} finished {}",
                        receipt.id, receipt.state
                    )));
                }
                Ok(())
            }
            #[cfg(all(windows, feature = "windows-host"))]
            {
                if !trusted_host
                    || *docker
                    || source.proposal.is_some()
                    || observed_from.is_some()
                    || !depfile.is_empty()
                    || *reuse
                    || *reuse_scoped
                    || host_cache_scope.is_some()
                    || *host_cache_observe
                    || host_cache_from_project.is_some()
                {
                    return Err(bad(
                        "Windows trusted execution supports standalone or exact Project tasks, without reuse or protected proposals",
                    ));
                }
                let context = Source::context(cli, source.snapshot.is_some())?;
                let receipt = if let Some(base) = focus_from {
                    if matches!(&context, Source::Native(_)) && source.component.is_some() {
                        return Err(bad("a Windows Project component requires --snapshot"));
                    }
                    if retry_of.is_some() {
                        return Err(bad("a focused Run cannot retry a full Run"));
                    }
                    let plan = context.plan(source)?;
                    let impact = context.impact(source, base, Some(plan.history))?;
                    RunStore::open(&context.metadata(), true)?
                        .with_artifact_byte_budget(*output_budget)
                        .run_windows_focused(&plan, &impact, |at| match &context {
                            Source::Native(repo) => repo
                                .materialize_run_source(&Revision::Commit(plan.history), at)
                                .map(|_| ()),
                            Source::Project(project) => project
                                .materialize_snapshot(&SnapshotSelector::Id(plan.history), at)
                                .map(|_| ()),
                        })?
                } else {
                    match &context {
                        Source::Native(repo) => {
                            if source.component.is_some() {
                                return Err(bad("a Windows Project component requires --snapshot"));
                            }
                            let plan = context.plan(source)?;
                            RunStore::open(&context.metadata(), true)?
                                .with_artifact_byte_budget(*output_budget)
                                .run_windows_trusted(&plan, *retry_of, |at| {
                                    repo.materialize_run_source(&Revision::Commit(plan.history), at)
                                        .map(|_| ())
                                })?
                        }
                        Source::Project(project) => {
                            let selector = source
                                .snapshot
                                .as_ref()
                                .ok_or_else(|| bad("a Windows Project Run requires --snapshot"))?;
                            let component = source
                                .component
                                .as_deref()
                                .ok_or_else(|| bad("a Windows Project Run requires --component"))?;
                            RunStore::run_windows_project_snapshot_with_retry(
                                project,
                                selector,
                                component,
                                &source.path,
                                *output_budget,
                                *retry_of,
                            )?
                        }
                    }
                };
                print(cli, &receipt)?;
                if receipt.state != "succeeded" {
                    return Err(io::Error::other(format!(
                        "Run {} finished {}",
                        receipt.id, receipt.state
                    )));
                }
                Ok(())
            }
            #[cfg(not(any(unix, all(windows, feature = "windows-host"))))]
            {
                let _ = (
                    source,
                    docker,
                    output_budget,
                    focus_from,
                    observed_from,
                    depfile,
                    reuse,
                    reuse_scoped,
                    host_cache_scope,
                    host_cache_observe,
                    host_cache_from_project,
                    retry_of,
                );
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "pipeline execution is not qualified on this platform",
                ))
            }
        }
        #[cfg(unix)]
        PipelineCommand::Watch {
            path,
            component,
            reference,
            pipeline,
            trusted_host: _,
            docker,
            once,
        } => {
            let Source::Project(project) = Source::context(cli, true)? else {
                return Err(bad("CI watch requires a Project"));
            };
            let mut watch = ravel::project_watch::ProjectWatch::open(
                &project,
                ravel::project_watch::WatchSpec {
                    path: path.clone(),
                    component: component.clone(),
                    reference: reference.clone(),
                    pipeline: *pipeline,
                    docker: *docker,
                },
            )?;
            let wake = if *once {
                None
            } else {
                Some(watch.listen_for_ref_updates()?)
            };
            let mut recovered = None;
            loop {
                let epoch = wake.as_ref().map(|wake| wake.epoch()).transpose()?;
                if let Some(event) = watch.step()? {
                    use ravel::project_watch::WatchEvent;
                    let event = match event {
                        WatchEvent::Recovered { receipt } if *once && cli.json => {
                            recovered = Some(receipt);
                            continue;
                        }
                        event => event,
                    };
                    let mut out = io::stdout().lock();
                    if cli.json {
                        write_watch_json(&mut out, &event, recovered.as_ref())?;
                    } else {
                        match &event {
                            WatchEvent::Waiting => {
                                writeln!(out, "Waiting for published ref {}.", reference.as_str())?
                            }
                            WatchEvent::Blocked { snapshot, reason } => {
                                writeln!(out, "Blocked Snapshot {snapshot}: {reason}")?
                            }
                            WatchEvent::Observed {
                                existing_receipt,
                                receipt,
                            } => writeln!(
                                out,
                                "Snapshot {}: Run {} {}{}.",
                                receipt.history,
                                receipt.id,
                                receipt.state,
                                if *existing_receipt {
                                    " (already recorded)"
                                } else {
                                    ""
                                }
                            )?,
                            WatchEvent::Recovered { receipt } => writeln!(
                                out,
                                "Recovered stopped Run {}; no commands repeated.",
                                receipt.id
                            )?,
                        }
                    }
                    out.flush()?;
                    if *once {
                        match &event {
                            WatchEvent::Observed { receipt, .. }
                                if receipt.state == "succeeded" =>
                            {
                                return Ok(());
                            }
                            WatchEvent::Observed { receipt, .. } => {
                                return Err(io::Error::other(format!(
                                    "Run {} finished {}",
                                    receipt.id, receipt.state
                                )));
                            }
                            WatchEvent::Waiting => {
                                return Err(bad("Project ref has no published tip"));
                            }
                            WatchEvent::Blocked { .. } => {
                                return Err(bad("Project tip is blocked by this watch rule"));
                            }
                            WatchEvent::Recovered { .. } => (),
                        }
                    }
                }
                if let (Some(wake), Some(epoch)) = (&wake, epoch) {
                    wake.wait_after(epoch)?;
                }
            }
        }
        PipelineCommand::Status {
            id,
            project,
            ledger,
        } => {
            let store = open_run_listing(cli, *project, ledger.as_deref())?;
            print(cli, &store.receipt(*id)?)
        }
        PipelineCommand::Compare {
            before,
            after,
            project,
            ledger,
        } => {
            let store = open_run_listing(cli, *project, ledger.as_deref())?;
            let report = store.compare_runs(*before, *after)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"comparison":report}))
            } else {
                writeln!(
                    out,
                    "Run {} ({}) → {} ({})",
                    report.before, report.before_state, report.after, report.after_state
                )?;
                writeln!(
                    out,
                    "Same recorded history: {}; content: {}; pipeline: {}; configuration: {}.",
                    report.same_history,
                    report.same_content,
                    report.same_pipeline,
                    report.same_configuration
                )?;
                for change in report.changed_attempts {
                    let a = change.before.as_ref();
                    let b = change.after.as_ref();
                    writeln!(
                        out,
                        "{} #{}: {} → {}; artifact {} → {}; replay producer {} → {}",
                        ravel::io::terminal_text(&change.task),
                        change.attempt,
                        a.map(|x| ravel::io::terminal_text(&x.state))
                            .unwrap_or("absent".into()),
                        b.map(|x| ravel::io::terminal_text(&x.state))
                            .unwrap_or("absent".into()),
                        a.and_then(|x| x.recorded_artifact.as_deref())
                            .unwrap_or("none"),
                        b.and_then(|x| x.recorded_artifact.as_deref())
                            .unwrap_or("none"),
                        a.and_then(|x| x.replay_producer)
                            .map(|id| id.to_string())
                            .as_deref()
                            .unwrap_or("none"),
                        b.and_then(|x| x.replay_producer)
                            .map(|id| id.to_string())
                            .as_deref()
                            .unwrap_or("none"),
                    )?;
                }
                writeln!(
                    out,
                    "{} unchanged attempts. Recorded identities only; payloads were not verified.",
                    report.unchanged_attempts
                )
            }
        }
        PipelineCommand::List {
            limit,
            project,
            ledger,
            page,
            before,
        } => {
            let store = open_run_listing(cli, *project, ledger.as_deref())?;
            if *page || before.is_some() {
                let page = store.page(*limit, *before)?;
                if cli.json {
                    return writeln!(
                        io::stdout().lock(),
                        "{}",
                        json!({
                            "schema":1, "runs":page.runs, "next_before":page.next_before,
                        })
                    );
                }
                for row in page.runs {
                    print(cli, &row)?;
                }
                if let Some(cursor) = page.next_before {
                    writeln!(io::stdout().lock(), "Next page: --before {cursor}")?;
                }
                return Ok(());
            }
            let rows = store.recent(*limit)?;
            if cli.json {
                writeln!(io::stdout().lock(), "{}", json!({"schema":1,"runs":rows}))
            } else {
                for row in rows {
                    print(cli, &row)?;
                }
                Ok(())
            }
        }
        PipelineCommand::Cancel { id, project } => {
            let context = Source::context(cli, *project)?;
            if !RunStore::open(&context.metadata(), false)?.request_cancel(*id)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Run is not active",
                ));
            }
            if cli.json {
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    json!({"schema":1,"id":id,"cancel_requested":true})
                )
            } else {
                writeln!(io::stdout().lock(), "Cancellation requested for {id}.")
            }
        }
        PipelineCommand::Logs {
            id,
            task,
            stderr,
            tail,
            project,
        } => {
            let context = Source::context(cli, *project)?;
            let store = RunStore::open(&context.metadata(), false)?;
            let bytes = if let Some(lines) = tail {
                store.log_tail(*id, task, *stderr, *lines)?
            } else {
                store.log(*id, task, *stderr)?
            };
            if cli.json {
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    json!({"schema":1,"text":String::from_utf8_lossy(&bytes)})
                )
            } else {
                io::stdout().lock().write_all(&bytes)
            }
        }
        PipelineCommand::CacheReport {
            id,
            project,
            against,
        } => {
            let context = Source::context(cli, *project)?;
            let report = RunStore::open_read_only(&context.metadata())?
                .isolated_cache_report_against(*id, *against)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"isolated_cache":report}))
            } else if report.replays.is_empty() && report.misses.is_empty() {
                writeln!(
                    out,
                    "No isolated host cache observations recorded for {id}."
                )
            } else {
                for replay in report.replays {
                    writeln!(out, "{}: replayed from {}", replay.task, replay.producer)?;
                }
                for miss in report.misses {
                    writeln!(out, "{}: {}", miss.task, miss.reason)?;
                    if let Some(changed) = miss.changed_basis {
                        let basis = if changed.is_empty() {
                            "unchanged".to_owned()
                        } else {
                            changed.join(", ")
                        };
                        writeln!(out, "  Recorded action inputs: {basis}.")?;
                    } else if against.is_some() {
                        writeln!(out, "  No paired stable action observation.")?;
                    }
                }
                Ok(())
            }
        }
        PipelineCommand::ArtifactPin(ArtifactPinArgs {
            name,
            id,
            project,
            artifact_budget,
        }) => {
            let context = Source::context(cli, *project)?;
            let changed = RunStore::open(&context.metadata(), false)?
                .with_artifact_byte_budget(*artifact_budget)
                .pin_artifact(name, *id)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"artifact_pin":{"name":name.as_str(),"artifact":id.to_string(),"created":changed}})
                )
            } else {
                writeln!(out, "{} pins {}.", name.as_str(), id)
            }
        }
        PipelineCommand::ArtifactPinSet(ArtifactPinSetArgs {
            plan,
            project,
            artifact_budget,
        }) => {
            let plan = load_artifact_pin_set(plan)?;
            let context = Source::context(cli, *project)?;
            let receipt = RunStore::open(&context.metadata(), false)?
                .with_artifact_byte_budget(*artifact_budget)
                .apply_artifact_pin_set(&plan)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_pin_set":receipt}))
            } else {
                writeln!(
                    out,
                    "Published {} artifact pin entries.",
                    receipt.changes.len()
                )
            }
        }
        PipelineCommand::ArtifactPins {
            project,
            limit,
            after,
        } => {
            let context = Source::context(cli, *project)?;
            let page = RunStore::open_read_only(&context.metadata())?
                .artifact_retention_pins(after.as_ref(), *limit)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_pins":page}))
            } else {
                for pin in page.pins {
                    writeln!(out, "{} {}", pin.name, pin.artifact)?;
                }
                if let Some(next) = page.next_after {
                    writeln!(out, "Continue with --after {next}.")?;
                }
                Ok(())
            }
        }
        PipelineCommand::ArtifactUnpin {
            name,
            expect_artifact,
            project,
        } => {
            let context = Source::context(cli, *project)?;
            RunStore::open(&context.metadata(), false)?.unpin_artifact(name, *expect_artifact)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"artifact_unpin":{"name":name.as_str(),"artifact":expect_artifact.to_string()}})
                )
            } else {
                writeln!(
                    out,
                    "Removed pin {}. Artifact bytes were not changed.",
                    name.as_str()
                )
            }
        }
        PipelineCommand::BackupArtifactPins(BackupArtifactPinsArgs {
            pin,
            into,
            project,
            artifact_budget,
        }) => {
            let context = Source::context(cli, *project)?;
            let receipt = RunStore::open_read_only(&context.metadata())?.backup_artifact_pins(
                pin,
                into,
                *artifact_budget,
            )?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_pin_backup":receipt}))
            } else {
                writeln!(
                    out,
                    "Backed up {} pins and {} distinct payloads as {}.",
                    receipt.names, receipt.distinct_payloads, receipt.backup
                )
            }
        }
        PipelineCommand::VerifyArtifactPinBackup(VerifyArtifactPinBackupArgs {
            backup,
            expect_backup,
            artifact_budget,
        }) => {
            let receipt = ravel::artifacts::verify_pin_backup_expected(
                backup,
                *expect_backup,
                *artifact_budget,
            )?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_pin_backup":receipt}))
            } else {
                writeln!(
                    out,
                    "Verified {} pins and {} distinct payloads in {}.",
                    receipt.names, receipt.distinct_payloads, receipt.backup
                )
            }
        }
        PipelineCommand::RecoverArtifactPin(RecoverArtifactPinArgs {
            backup,
            pin,
            expect_artifact,
            expect_backup,
            into,
            artifact_budget,
            files,
        }) => {
            if !files.is_empty() {
                let projection = ravel::artifacts::recover_pin_artifact_paths_expected(
                    backup,
                    pin,
                    *expect_artifact,
                    *expect_backup,
                    into,
                    *artifact_budget,
                    files,
                )?;
                return print_artifact_projection(projection, cli.json);
            }
            let recovered = ravel::artifacts::recover_pin_artifact_expected(
                backup,
                pin,
                *expect_artifact,
                *expect_backup,
                into,
                *artifact_budget,
            )?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_recovery":recovered}))
            } else {
                writeln!(
                    out,
                    "Recovered exact artifact {} for {}.",
                    recovered.id,
                    pin.as_str()
                )
            }
        }
        PipelineCommand::ImportArtifactPin(ImportArtifactPinArgs {
            backup,
            pin,
            expect_artifact,
            expect_backup,
            local_name,
            project,
            artifact_budget,
        }) => {
            let selected = ravel::artifacts::SelectedPinBackup::open_exact(
                backup,
                pin,
                *expect_artifact,
                *expect_backup,
                *artifact_budget,
            )?;
            let context = Source::context(cli, *project)?;
            let receipt = RunStore::open(&context.metadata(), true)?
                .import_pinned_artifact(selected, local_name.as_ref().unwrap_or(pin))?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"imported_artifact_pin":receipt})
                )
            } else {
                writeln!(
                    out,
                    "Retained artifact {} as {}. No Run was imported.",
                    receipt.artifact, receipt.pin
                )
            }
        }
        PipelineCommand::ImportArtifactPins(ImportArtifactPinsArgs {
            backup,
            expect_backup,
            prefix,
            project,
            distinct_byte_budget,
        }) => {
            let admitted = ravel::artifacts::AdmittedPinBackupBatch::open_exact(
                backup,
                *expect_backup,
                prefix.as_ref(),
                *distinct_byte_budget,
            )?;
            let context = Source::context(cli, *project)?;
            let receipt =
                RunStore::open(&context.metadata(), true)?.import_all_artifact_pins(admitted)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"imported_artifact_pins":receipt})
                )
            } else {
                writeln!(
                    out,
                    "Restored {} pins ({} new) from exact backup {}. No Run was imported.",
                    receipt.pins.len(),
                    receipt.created,
                    receipt.backup
                )
            }
        }
        PipelineCommand::ArtifactLineage(StandaloneArtifactLineageArgs {
            id,
            limit,
            history,
            after_run,
        }) => {
            let context = Source::context(cli, false)?;
            let report = RunStore::open_read_only(&context.metadata())?
                .standalone_artifact_lineage_page(*id, *limit, *history, after_run.as_ref())?;
            let mut out = io::stdout().lock();
            if cli.json {
                return writeln!(out, "{}", json!({"schema":1,"artifact_lineage":report}));
            }
            writeln!(out, "Artifact {}: {} files", report.artifact, report.files)?;
            for row in report.runs {
                writeln!(
                    out,
                    "  Run {} / {} attempt {} ({}): {}",
                    row.run, row.task, row.attempt, row.run_state, row.history
                )?;
                if let Some(reuse) = row.reuse {
                    writeln!(out, "    Reused output from Run {}", reuse.producer)?;
                }
            }
            for pin in report.retention_pins {
                writeln!(out, "  Retention pin {pin}")?;
            }
            for generation in report.generations {
                writeln!(
                    out,
                    "  {} {} {} / Run {}: {} (desired: {}, recorded serving: {}, recorded last healthy: {})",
                    generation.kind,
                    generation.lane,
                    generation.generation,
                    generation.run,
                    generation.task,
                    generation.desired,
                    generation.recorded_serving,
                    generation.recorded_last_healthy
                )?;
            }
            if let Some(next) = report.next_runs_after {
                writeln!(out, "More Run links: continue with --after-run {next}.")?;
            }
            if report.more_generation_rows || report.more_retention_pins {
                writeln!(
                    out,
                    "Some generation or pin matches exceeded the requested limit."
                )?;
            }
            writeln!(
                out,
                "Metadata only; no artifact bytes or live endpoints were read."
            )
        }
        PipelineCommand::ArtifactCensus(ArtifactCensusArgs {
            project,
            deep,
            verify_budget,
        }) => {
            let context = Source::context(cli, *project)?;
            let report = RunStore::open_read_only(&context.metadata())?
                .artifact_census_with_budget(*deep, *verify_budget)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_census":report}))
            } else {
                writeln!(
                    out,
                    "{} verified manifests describe {} distinct payloads ({} distinct bytes).",
                    report.manifests, report.distinct_payloads, report.unique_payload_bytes
                )?;
                writeln!(
                    out,
                    "{} known loose files; {} loose files outside captured manifests; {} unavailable and {} damaged payloads.",
                    report.known_loose.files,
                    report.unmanifested_loose.files,
                    report.unavailable_payloads,
                    report.damaged_payloads
                )?;
                writeln!(
                    out,
                    "Observational only; no retention or deletion decision was made."
                )
            }
        }
        PipelineCommand::Artifacts { id, project, usage } => {
            let context = Source::context(cli, *project)?;
            let (rows, observed) = if *usage {
                let report =
                    RunStore::open_read_only(&context.metadata())?.run_artifacts_with_usage(*id)?;
                (report.outputs, Some(report.usage))
            } else {
                (
                    RunStore::open(&context.metadata(), false)?.run_artifacts(*id)?,
                    None,
                )
            };
            let mut out = io::stdout().lock();
            if cli.json {
                let mut result = json!({"schema":1,"artifacts":rows.iter().map(|(task,value)|json!({"task":task,"artifact":value})).collect::<Vec<_>>()});
                if let Some(observed) = observed {
                    result["usage"] = json!(observed);
                }
                writeln!(out, "{result}")
            } else {
                for (task, value) in rows {
                    writeln!(out, "{task}: {}", value.id)?;
                }
                if let Some(observed) = observed {
                    writeln!(
                        out,
                        "{} logical bytes across {} paths; {} unique expected payload bytes",
                        observed.logical_output_bytes,
                        observed.output_paths,
                        observed.unique_payload_bytes
                    )?;
                    writeln!(
                        out,
                        "{} observed file bytes ({} files, {} unavailable)",
                        observed.observed_file_bytes,
                        observed.observed_files,
                        observed.unavailable_files
                    )?;
                    if let Some(allocated) = observed.allocated_file_bytes {
                        writeln!(out, "{allocated} allocated bytes across those files")?;
                    }
                }
                Ok(())
            }
        }
        PipelineCommand::ArtifactFile(ArtifactFileArgs {
            id,
            path,
            into,
            project,
            artifact_budget,
        }) => {
            let context = Source::context(cli, *project)?;
            let receipt = RunStore::open_read_only(&context.metadata())?
                .with_artifact_byte_budget(*artifact_budget)
                .extract_artifact_file(*id, path, into)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"artifact_file":receipt}))
            } else {
                writeln!(
                    out,
                    "Extracted {} exact bytes from {} as an ordinary file.",
                    receipt.source.bytes, receipt.source.path
                )
            }
        }
        PipelineCommand::ExportArtifact(ExportArtifactArgs {
            id,
            into,
            project,
            artifact_budget,
            files,
        }) => {
            let context = Source::context(cli, *project)?;
            if !files.is_empty() {
                let projection = RunStore::open_read_only(&context.metadata())?
                    .with_artifact_byte_budget(*artifact_budget)
                    .materialize_artifact_paths(*id, into, files)?;
                return print_artifact_projection(projection, cli.json);
            }
            let artifact = RunStore::open(&context.metadata(), false)?
                .with_artifact_byte_budget(*artifact_budget)
                .materialize_artifact(*id, into)?;
            if cli.json {
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    json!({"schema":1,"artifact":artifact})
                )
            } else {
                writeln!(io::stdout().lock(), "Materialized artifact {id}.")
            }
        }
        PipelineCommand::Preview {
            id,
            run,
            task,
            port,
            project,
            requests,
            spool_budget,
        } => {
            let context = Source::context(cli, *project)?;
            let store = RunStore::open_read_only(&context.metadata())?;
            let output = match (run, task) {
                (Some(run), Some(task)) => Some(store.preview_output_pin(*run, task, *id)?),
                (None, None) => None,
                _ => return Err(bad("preview requires both --run and --task")),
            };
            let serve: Box<dyn FnOnce(std::net::TcpListener) -> io::Result<()>> =
                if let Some(bytes) = spool_budget {
                    let mut site = ravel::preview::SpooledStaticSite::load(&store, *id, *bytes)?;
                    let limit = *requests;
                    Box::new(move |listener| site.serve(listener, limit))
                } else {
                    let site = ravel::preview::StaticSite::load(&store, *id)?;
                    let limit = *requests;
                    Box::new(move |listener| site.serve(listener, limit))
                };
            let listener = ravel::preview::StaticSite::listen(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                *port,
            )))?;
            {
                let mut out = io::stdout().lock();
                if cli.json {
                    let mut ready = json!({"schema":1,"url":format!("http://{}",listener.local_addr()?),"artifact":id.to_string()});
                    if let Some(output) = &output {
                        ready["output"] = json!(output);
                    }
                    writeln!(out, "{}", ready)?;
                } else {
                    writeln!(out, "Preview at http://{}", listener.local_addr()?)?;
                    if let Some(output) = &output {
                        writeln!(
                            out,
                            "Run {} / {} attempt {}. No publication.",
                            output.run, output.task, output.attempt
                        )?;
                    }
                }
                out.flush()?;
            }
            serve(listener)
        }
        PipelineCommand::PreviewComposed {
            mounts,
            spool_budget,
            port,
            project,
            requests,
        } => {
            let routes = mounts
                .iter()
                .map(|item| {
                    let (name, id) = item
                        .split_once('=')
                        .ok_or_else(|| bad("preview mount requires NAME=ARTIFACT_ID"))?;
                    Ok((name.to_owned(), id.parse().map_err(io::Error::other)?))
                })
                .collect::<io::Result<Vec<_>>>()?;
            let context = Source::context(cli, *project)?;
            let store = RunStore::open_read_only(&context.metadata())?;
            let count = routes.len();
            let mut site =
                ravel::preview::SpooledStaticSite::compose(&store, routes, *spool_budget)?;
            let listener = ravel::preview::StaticSite::listen(([127, 0, 0, 1], *port).into())?;
            {
                let mut out = io::stdout().lock();
                let address = listener.local_addr()?;
                if cli.json {
                    writeln!(
                        out,
                        "{}",
                        json!({"schema":1,"url":format!("http://{address}"),"routes":count,"spooled":true})
                    )?;
                } else {
                    writeln!(out, "Composed preview at http://{address} ({count} routes)")?;
                }
                out.flush()?;
            }
            site.serve(listener, *requests)
        }
        #[cfg(target_os = "linux")]
        PipelineCommand::RetireCapture {
            id,
            expect_history,
            expect_pipeline,
            apply,
            project,
            artifact_budget,
        } => {
            let source = Source::context(cli, *project)?;
            let store = RunStore::open(&source.metadata(), false)?
                .with_artifact_byte_budget(*artifact_budget);
            let report = store.retire_capture(*id, *expect_history, *expect_pipeline, *apply)?;
            let mut out = io::stdout().lock();
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"capture_retirement":report}))
            } else {
                writeln!(
                    out,
                    "Run {} private capture: {}; {} retained artifacts. Run and logs unchanged.",
                    report.run,
                    report.status,
                    report.retained_artifacts.len()
                )
            }
        }
        PipelineCommand::Recover { id, project } => {
            #[cfg(any(unix, all(windows, feature = "windows-host")))]
            {
                let context = Source::context(cli, *project)?;
                print(
                    cli,
                    &RunStore::open(&context.metadata(), false)?.recover_interrupted(*id)?,
                )
            }
            #[cfg(not(any(unix, all(windows, feature = "windows-host"))))]
            {
                let _ = (id, project);
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "trusted-host recovery is not qualified on this platform",
                ))
            }
        }
    }
}
fn open_run_listing(
    cli: &crate::Cli,
    project: bool,
    ledger: Option<&std::path::Path>,
) -> io::Result<RunStore> {
    if let Some(ledger) = ledger {
        RunStore::open_read_only(ledger)
    } else {
        let context = Source::context(cli, project)?;
        RunStore::open(&context.metadata(), false)
    }
}

fn print(cli: &crate::Cli, receipt: &RunReceipt) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"run":receipt}))
    } else {
        let coverage = if receipt.cache_of.is_some() {
            "verified cache replay"
        } else if receipt.projected_inputs.is_some() {
            "scoped input execution"
        } else if receipt
            .impact
            .as_ref()
            .is_some_and(|scope| scope.get("gitlink_inputs").is_some())
        {
            "Gitlink development only"
        } else if receipt
            .impact
            .as_ref()
            .is_some_and(|scope| scope.get("lfs_inputs").is_some())
        {
            "Git LFS development only"
        } else if receipt.full_coverage {
            "full pipeline"
        } else if receipt
            .impact
            .as_ref()
            .and_then(|scope| scope.get("windows_project_snapshot"))
            .is_some()
        {
            "Windows Project development only"
        } else {
            "focused coverage"
        };
        writeln!(out, "Run {}: {} ({coverage})", receipt.id, receipt.state)?;
        if let Some(projected) = &receipt.projected_inputs {
            writeln!(out, "  Mounted input projection {projected}")?;
        }
        if let Some(prior) = receipt.retry_of {
            writeln!(out, "  Retry of {prior}")?;
        }
        for attempt in &receipt.attempts {
            write!(out, "  {}: {}", attempt.task, attempt.state)?;
            match (
                attempt.reason.as_deref(),
                attempt.exit_code.filter(|&code| code != 0),
            ) {
                (Some(reason), Some(code)) => {
                    writeln!(out, " (exit {code}: {})", reason.escape_debug())?
                }
                (Some(reason), None) => writeln!(out, " ({})", reason.escape_debug())?,
                (None, Some(code)) => writeln!(out, " (exit {code})")?,
                _ => writeln!(out)?,
            }
        }
        Ok(())
    }
}
fn bad(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}

#[cfg(all(test, unix))]
mod watch_output_tests {
    use super::*;
    use ravel::project_watch::WatchEvent;

    #[test]
    fn one_shot_watch_can_report_a_recovery_and_one_observation_as_single_json() {
        let run = RunReceipt {
            id: Uuid::new_v4(),
            history: "history".into(),
            content: "content".into(),
            pipeline: "pipeline".into(),
            config: "config".into(),
            state: "interrupted".into(),
            full_coverage: true,
            native_programs: None,
            cache_of: None,
            retry_of: None,
            impact: None,
            projected_inputs: None,
            task_replays: Vec::new(),
            attempts: vec![],
        };
        let mut out = Vec::new();
        write_watch_json(&mut out, &WatchEvent::Waiting, Some(&run)).unwrap();
        assert_eq!(out.iter().filter(|&&c| c == b'\n').count(), 1);
        let parsed: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["watch"]["event"], "waiting");
        assert_eq!(parsed["recovered"]["id"], run.id.to_string());
        out.clear();
        write_watch_json(&mut out, &WatchEvent::Waiting, None).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert!(parsed.get("recovered").is_none());
    }
}
