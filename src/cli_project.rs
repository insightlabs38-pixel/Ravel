use clap::Subcommand;
use ravel::{
    context::Roots,
    object::ObjectId,
    project::{ComponentSpec, ComponentStatus, Project},
    project_manifest::Manifest,
    refs::BranchName,
    repository::Repository,
    snapshots::SnapshotSelector,
};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum ProbeProvider {
    TrustedHost,
    Docker,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
impl From<ProbeProvider> for ravel::project_bisect::BisectProvider {
    fn from(provider: ProbeProvider) -> Self {
        match provider {
            ProbeProvider::TrustedHost => Self::TrustedHost,
            ProbeProvider::Docker => Self::Docker,
        }
    }
}

// Clap debug builders keep temporaries for every command in a family.
// Keep the wire names and registration order flat while splitting builders.
// Keep heavy argument builders in separate frames from the family builder.
#[derive(clap::Args)]
pub(super) struct ProjectTraceChangeArgs {
    /// Component name or UUID whose repository holds the Commit.
    #[arg(long)]
    component: String,
    /// Exact Commit whose change (difference from its first parent) to trace.
    #[arg(long)]
    commit: ObjectId,
    /// Also trace a fix; a Snapshot is exposed when it carries the change but not the fix.
    #[arg(long)]
    fix: Option<ObjectId>,
    /// First-parent Snapshot history to start from.
    #[arg(long, default_value = "main")]
    from: ravel::snapshots::SnapshotSelector,
    #[arg(long, default_value_t = 256)]
    scan: usize,
    /// Preview an in-memory replay of the change onto each pin that lacks it.
    #[arg(long)]
    plan: bool,
    /// Distinct component Commits the trace may examine.
    #[arg(long, default_value_t = ravel::project_history::DEFAULT_SNAPSHOT_TRACE_BUDGET)]
    budget: usize,
}

#[derive(clap::Args)]
pub(super) struct ProjectBackportStatusArgs {
    /// Snapshot whose component histories should carry the upstream changes.
    #[arg(long)]
    release: ravel::snapshots::SnapshotSelector,
    #[arg(long, default_value = "main")]
    upstream: ravel::snapshots::SnapshotSelector,
    /// Show only rows with these statuses (copied, contained, reverted, partial, missing).
    #[arg(long = "only")]
    only: Vec<String>,
    /// Preview an in-memory replay of each Commit that is not fully present.
    #[arg(long)]
    plan: bool,
    /// Preview a parent-first missing-change prefix per independent component, without publishing.
    #[arg(long, conflicts_with = "plan")]
    series: bool,
    #[arg(long, default_value_t = ravel::backport_status::DEFAULT_BACKPORT_BUDGET)]
    budget: usize,
}

#[derive(clap::Args)]
pub(super) struct ProjectBisectArgs {
    #[arg(long)]
    good: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    bad: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    task: String,
    #[arg(long = "run", required = true)]
    runs: Vec<uuid::Uuid>,
    /// Authorize execution in private inputs using the same provider as the existing evidence.
    #[arg(long, requires_all = ["pipeline", "component"], value_enum)]
    probe: Option<ProbeProvider>,
    /// Pipeline file in the published probe Snapshot, relative to its component.
    #[arg(long, requires = "probe")]
    pipeline: Option<ravel::path::RepoPath>,
    #[arg(long, requires = "probe")]
    component: Option<String>,
    /// Maximum number of additional Runs; default 4, maximum 12.
    #[arg(long, requires = "probe", value_parser = clap::value_parser!(u8).range(1..=12))]
    probe_budget: Option<u8>,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
#[derive(clap::Args)]
pub(super) struct ProjectBisectCompositionArgs {
    #[arg(long)]
    good: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    bad: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    task: String,
    #[arg(long = "run", required = true)]
    runs: Vec<uuid::Uuid>,
    #[arg(long)]
    pipeline: ravel::path::RepoPath,
    #[arg(long)]
    component: String,
    /// Explicitly run the pinned pipeline using the same provider as the accepted anchors.
    #[arg(long, value_enum)]
    provider: ProbeProvider,
    /// Prefer adaptive candidates instead of ordered subsets up to the Run budget.
    #[arg(long)]
    adaptive: bool,
    /// Seek additional disjoint witnesses after narrowing the first failure.
    #[arg(long, requires = "adaptive")]
    disjoint: bool,
    /// Reuse checked observations in this exact independent ledger.
    #[arg(long, requires = "adaptive")]
    resume: bool,
    /// Maximum total fresh Runs, counting every replicate (default: 12).
    #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u32).range(1..))]
    budget: u32,
    /// Fresh observations per candidate before classifying consistent results.
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..))]
    repeats: u8,
    /// Advisory verdict scope: run (default) or task.
    #[arg(long, default_value = "run")]
    verdict: ravel::project_bisect::VerdictScope,
    /// Report the largest observed passing candidate as exact advisory pins.
    #[arg(long)]
    recommend: bool,
    /// Discard private checkouts after conclusive Runs; keep evidence and inconclusive checkouts.
    #[arg(long)]
    compact_ledger: bool,
    /// New independent directory for the plan, report, and all experimental Runs.
    #[arg(long)]
    into: PathBuf,
}

#[derive(clap::Args)]
pub(super) struct ProjectExportReleaseOutputsArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    #[arg(long)]
    artifact: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Select exact output paths; omit to restore all files of the artifact.
    #[arg(long = "select")]
    paths: Vec<ravel::path::RepoPath>,
    /// Explicit logical byte budget for the selected files.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ProjectPreviewReleaseArchiveArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    #[arg(long = "service")]
    services: Vec<String>,
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Stop serving after this many requests.
    #[arg(long)]
    requests: Option<usize>,
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ProjectPreviewRolloutBackupArgs {
    backup: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    /// Select an exact service to serve; repeat for additional routes.
    #[arg(long = "service", required = true)]
    services: Vec<String>,
    #[arg(long, default_value_t = 0)]
    port: u16,
    #[arg(long)]
    requests: Option<usize>,
    /// Logical bytes across all selected routes, default 32 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Clone, Copy, clap::Args)]
pub(super) struct ReleaseSourceAdmission {
    /// Admit this many decoded historical source object bytes (default: 2 GiB).
    #[arg(long)]
    source_byte_budget: Option<u64>,
    /// Admit this many encoded sealed source archive bytes (default: 3 GiB).
    #[arg(long)]
    source_wire_budget: Option<u64>,
    /// Independently admit typed source objects across all pinned repositories.
    #[arg(long)]
    source_object_budget: Option<usize>,
}

impl From<ReleaseSourceAdmission> for ravel::release_archive::ReleaseSourceBudget {
    fn from(value: ReleaseSourceAdmission) -> Self {
        Self {
            decoded: value.source_byte_budget,
            wire: value.source_wire_budget,
            objects: value.source_object_budget,
        }
    }
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
#[derive(clap::Args)]
pub(super) struct ProjectRebuildReleaseArchiveArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    /// Optional explicit component. Omit both selectors to find the exact archived config Blob.
    #[arg(long, requires = "pipeline")]
    component: Option<String>,
    #[arg(long, requires = "component")]
    pipeline: Option<ravel::path::RepoPath>,
    /// Verify inputs and list requirements without executing a build.
    #[arg(long, conflicts_with_all = ["trusted_host", "docker", "output_budget"])]
    plan: bool,
    /// Preview prerequisites for a different platform without executing on it.
    #[arg(long, requires = "plan", value_parser = ["linux", "macos", "windows"])]
    target_platform: Option<String>,
    /// Rebuild only these exact archived services and their task dependencies.
    #[arg(long = "service")]
    services: Vec<String>,
    /// Run tasks directly on this host. An explicit trust decision, not a sandbox.
    #[arg(long, conflicts_with = "docker", required_unless_present_any = ["docker", "plan"])]
    trusted_host: bool,
    /// Run each task in a Docker container instead of on the host.
    #[arg(long)]
    docker: bool,
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Compare rebuilt output against the exact archived manifest without reading original output bodies.
    #[arg(long, conflicts_with = "artifact_budget")]
    source_only: bool,
    #[arg(long)]
    output_budget: Option<u64>,
    #[command(flatten)]
    source_admission: ReleaseSourceAdmission,
    /// Reconstruct the archived source in private packed repository pools.
    #[arg(long)]
    packed_source: bool,
    /// Include bounded stdout and stderr suffixes from failed tasks; may contain sensitive output.
    #[arg(long, conflicts_with = "plan")]
    failure_logs: bool,
    /// Limit detailed changed-path rows across all services (counts remain exact).
    #[arg(long, default_value_t = 128, value_parser = clap::value_parser!(u16).range(0..=16_384))]
    max_output_differences: u16,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
#[derive(clap::Args)]
pub(super) struct ProjectPreviewProposalArgs {
    operation: uuid::Uuid,
    #[arg(long)]
    pipeline: ravel::path::RepoPath,
    #[arg(long)]
    component: String,
    #[arg(long)]
    task: String,
    /// Run only this output task and its declared dependencies in isolated checkouts.
    #[arg(long)]
    focused: bool,
    /// Run tasks directly on this host. An explicit trust decision, not a sandbox.
    #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
    trusted_host: bool,
    /// Run each task in a Docker container instead of on the host.
    #[arg(long)]
    docker: bool,
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Stop serving after this many requests.
    #[arg(long)]
    requests: Option<usize>,
    /// Stop admitting requests this many seconds after the preview is ready.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    serve_for: Option<u64>,
    /// Keep the non-authoritative preview ledger in a new independent directory.
    #[arg(long)]
    evidence: Option<PathBuf>,
    /// Maximum captured artifact bytes for each task.
    #[arg(long)]
    output_budget: Option<u64>,
    /// Keep verified preview bodies on disk under this logical byte budget.
    #[arg(long)]
    spool_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ProjectDoctorArgs {
    snapshot: Option<ravel::snapshots::SnapshotSelector>,
    /// Check every published ref and deduplicate its shared ancestry.
    #[arg(long, conflicts_with = "snapshot")]
    all_refs: bool,
    #[arg(long)]
    deep: bool,
    /// Maximum typed objects across all verified repositories.
    #[arg(long, conflicts_with_all = ["runtime", "storage"])]
    object_budget: Option<usize>,
    /// Report recorded CI and rollout state without starting or probing anything.
    #[arg(long, conflicts_with_all = ["snapshot", "all_refs", "deep", "storage"])]
    runtime: bool,
    /// Include local artifact storage and its recorded deployment roles.
    #[arg(long, requires = "runtime")]
    artifact_storage: bool,
    /// Verify exact artifact bytes instead of just observing their envelopes.
    #[arg(long, requires = "artifact_storage")]
    artifact_deep: bool,
    /// Observe physical object pools bound to one exact published Snapshot.
    #[arg(long, conflicts_with_all = ["all_refs", "deep", "runtime"])]
    storage: bool,
}

#[derive(clap::Args)]
pub(super) struct ProjectReleaseCompareArgs {
    /// Prior release specification.
    before: PathBuf,
    /// New release specification.
    after: PathBuf,
    #[arg(long)]
    before_snapshot: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    before_run: uuid::Uuid,
    #[arg(long)]
    after_snapshot: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    after_run: uuid::Uuid,
}

#[derive(clap::Args)]
pub(super) struct ProjectRecoverBundlePathsArgs {
    archive: PathBuf,
    #[arg(long)]
    expect_project: uuid::Uuid,
    #[arg(long)]
    expect_snapshot: ObjectId,
    /// Select paths relative to one component; omit for mounted Project paths.
    #[arg(long)]
    component: Option<String>,
    #[arg(long, required = true)]
    path: Vec<ravel::path::RepoPath>,
    #[arg(long)]
    into: PathBuf,
    /// Bound bytes read for the selected Commit, Trees and Blobs.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Bound record headers scanned per pass across the selected repositories.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Limit decoded input per compact pass or total framed read (separate from selected output).
    #[arg(long)]
    decode_byte_budget: Option<u64>,
    /// Limit compact planning metadata or framed directory and prefix admission.
    #[arg(long)]
    metadata_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ArtifactLineageArgs {
    id: ObjectId,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// Continue after the exact artifact Run link returned on the previous page.
    #[arg(long)]
    after_run: Option<ravel::artifact_lineage::ArtifactRunCursor>,
    /// Also consider inactive retained rollout generations, within a bounded scan.
    #[arg(long)]
    history: bool,
}

#[derive(clap::Args)]
pub(super) struct CheckBundleArgs {
    archive: PathBuf,
    #[arg(long)]
    byte_budget: Option<u64>,
    #[arg(long)]
    object_budget: Option<usize>,
    /// Bound retained record metadata per independent repository, excluding the header and typed index.
    #[arg(long)]
    metadata_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct RestoreReleaseSourceArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    #[arg(long)]
    into: PathBuf,
    #[arg(long)]
    packed_source: bool,
    #[command(flatten)]
    source_admission: ReleaseSourceAdmission,
}

#[derive(clap::Args)]
pub(super) struct VerifyReleaseArchiveArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: Option<ObjectId>,
    #[arg(long)]
    restore_project: Option<PathBuf>,
    /// Stream verified source directly into packed independent repository pools.
    #[arg(long)]
    packed_source: bool,
    /// Explicit logical artifact admission for a large archive.
    #[arg(long)]
    artifact_budget: Option<u64>,
    #[command(flatten)]
    source_admission: ReleaseSourceAdmission,
}

#[derive(clap::Args)]
pub(super) struct ReleasePlanArgs {
    input: PathBuf,
    #[arg(long)]
    snapshot: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    run: uuid::Uuid,
    /// Admit this aggregate logical artifact count before reading release bodies.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Clone)]
struct ComponentGitFormat {
    name: String,
    algorithm: ravel::git_exchange::GitAlgorithm,
}

impl std::str::FromStr for ComponentGitFormat {
    type Err = io::Error;
    fn from_str(value: &str) -> io::Result<Self> {
        let (name, algorithm) = value
            .split_once('=')
            .filter(|(name, _)| !name.is_empty())
            .ok_or_else(|| invalid("component format requires NAME=sha1 or NAME=sha256"))?;
        Ok(Self {
            name: name.into(),
            algorithm: algorithm.parse()?,
        })
    }
}

#[derive(clap::Args)]
pub(super) struct ProjectGitHandoffArgs {
    snapshot: ravel::snapshots::SnapshotSelector,
    #[arg(long)]
    into: PathBuf,
    /// Refuse if the selected ref has moved from this exact Snapshot.
    #[arg(long)]
    expect: Option<ObjectId>,
    /// Select a component by its exact name (repeatable); default all.
    #[arg(long = "component")]
    components: Vec<String>,
    /// Default bare Git object format (sha1 or sha256).
    #[arg(long, default_value = "sha1")]
    algorithm: ravel::git_exchange::GitAlgorithm,
    /// Override the object format of a selected component (NAME=sha1 or NAME=sha256).
    #[arg(long = "component-format")]
    algorithms: Vec<ComponentGitFormat>,
    /// Typed object/graph budget per component; default one million.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Explicit oversized-Blob streaming budget per component.
    #[arg(long)]
    large_blob_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ProjectGitAdoptArgs {
    handoff: PathBuf,
    /// Exact receipt ID printed by the trusted Git handoff exporter.
    #[arg(long)]
    expect_receipt: ObjectId,
    #[arg(long)]
    into: PathBuf,
    #[arg(long)]
    name: String,
    /// Explicit typed graph admission for import and verification.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Explicit oversized-Blob streaming budget per component.
    #[arg(long)]
    large_blob_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct ProjectDeliveryArgs {
    component: String,
    /// Exact independent native Commit to find.
    #[arg(long)]
    commit: ObjectId,
    /// Published Snapshot ref to report, repeat for more than one.
    #[arg(long = "ref", default_value = "main")]
    references: Vec<BranchName>,
    /// Published Snapshot that identifies the component. Defaults to the first ref.
    #[arg(long)]
    anchor: Option<SnapshotSelector>,
    /// Also classify exact patch copies, reverts and ambiguous evidence.
    #[arg(long)]
    carries: bool,
    /// Also scan inactive rollout generations.
    #[arg(long)]
    retained: bool,
    /// Continue pending Change Sets before this cursor.
    #[arg(long)]
    pending_before: Option<uuid::Uuid>,
    /// Continue rollouts after this cursor.
    #[arg(long)]
    rollout_after: Option<uuid::Uuid>,
    /// Maximum records to inspect in each pending or rollout page.
    #[arg(long, default_value_t = 128)]
    scan: usize,
    /// Maximum results in each evidence category, up to 256.
    #[arg(long, default_value_t = 20)]
    limit: usize,
}

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
    /// Trace an independent Commit through publication, Runs and recorded rollouts.
    Delivery(ProjectDeliveryArgs),
    /// Initialize a Project without converting any repository.
    Init { name: String },
    /// Show identity, manifest version, and component bindings.
    Show,
    /// Diagnose missing and mismatched local component bindings.
    Status,
    /// Emit the portable Project manifest.
    Manifest,
    /// Publish one exact packed Git repository per selected Project component.
    GitHandoff(ProjectGitHandoffArgs),
    /// Adopt receipt-pinned Git repositories as an independent native Project.
    GitAdopt(ProjectGitAdoptArgs),
    /// Apply an explicitly edited strict TOML manifest at an expected version.
    Apply {
        input: PathBuf,
        #[arg(long)]
        expect: ObjectId,
    },
    /// Select independently managed component working copies.
    Workspace {
        #[command(subcommand)]
        command: crate::cli_workspace::WorkspaceCommand,
    },
    /// Show selected component pins, Snapshot history and coordinated Change Sets.
    Smartlog {
        #[arg(default_value = "main")]
        source: ravel::snapshots::SnapshotSelector,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Coordinate immutable Change revisions across components.
    ChangeSet {
        #[command(subcommand)]
        command: crate::cli_change_set::ChangeSetCommand,
    },
    /// Prepare, publish, inspect, and compare exact Project Snapshots.
    Snapshot {
        #[command(subcommand)]
        command: crate::cli_snapshot::SnapshotCommand,
    },
    /// Find a Project regression boundary from exact Runs; execute probes only on explicit request.
    Bisect(ProjectBisectArgs),
    /// Test controlled combinations of published component pins in an independent ledger.
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    BisectComposition(ProjectBisectCompositionArgs),
    /// Trace an exact component edit and its fix across retained Project Snapshots.
    TraceChange(ProjectTraceChangeArgs),
    /// Compare release and upstream component histories for exact backport copies.
    BackportStatus(ProjectBackportStatusArgs),
    /// Follow exact artifact content backwards through recorded Project evidence.
    ArtifactLineage(ArtifactLineageArgs),
    /// Inspect declared Project bundle refs, Snapshots and scope without a restore.
    InspectBundle { archive: PathBuf },
    /// Check every object and exact Snapshot pin without creating recovery repositories.
    CheckBundle(CheckBundleArgs),
    /// Recover exact mounted files without restoring an entire Project bundle.
    RecoverBundlePaths(ProjectRecoverBundlePathsArgs),
    /// Read an offline release manifest and estimate required budgets without opening its payloads.
    InspectReleaseArchive {
        archive: PathBuf,
        #[arg(long)]
        expect: Option<ObjectId>,
    },
    /// Compare independently pinned offline release manifests without reading source or outputs.
    CompareReleaseArchives {
        before: PathBuf,
        after: PathBuf,
        #[arg(long)]
        expect_before: ObjectId,
        #[arg(long)]
        expect_after: ObjectId,
        /// Also compare exact output paths, modes, and Blob identities for this service.
        #[arg(long)]
        service: Option<String>,
    },
    /// Recover pinned native source without requiring or verifying archived outputs.
    RestoreReleaseSource(RestoreReleaseSourceArgs),
    /// Verify a static release archive offline and optionally restore only its native source.
    VerifyReleaseArchive(VerifyReleaseArchiveArgs),
    /// Restore exact selected output files from a release content bank, without a Runtime.
    ExportReleaseOutputs(ProjectExportReleaseOutputsArgs),
    /// Serve verified outputs from an exact offline release, without loading its source.
    PreviewReleaseArchive(ProjectPreviewReleaseArchiveArgs),
    /// Serve exact older rollout output as static files, without source or a Runtime.
    PreviewRolloutBackup(ProjectPreviewRolloutBackupArgs),
    /// Rebuild an independently pinned offline static release and compare its task outputs.
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    RebuildReleaseArchive(ProjectRebuildReleaseArchiveArgs),
    /// Build and serve a private preview of an exact prepared proposal.
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    PreviewProposal(ProjectPreviewProposalArgs),
    /// Verify one published Snapshot ancestry, its bindings and exact native retention.
    Doctor(ProjectDoctorArgs),
    /// Verify one full Run and show a coherent multi-service release plan without deploying.
    ReleasePlan(ReleasePlanArgs),
    /// Compare recorded release inputs and service dependencies without starting anything.
    ReleaseCompare(ProjectReleaseCompareArgs),
    /// Exercise exact trusted backend startup without activating a rollout.
    #[cfg(all(feature = "backend", unix))]
    ReleasePreflight {
        input: PathBuf,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
    },
    /// Remove interrupted preflight containers without touching serving routes.
    #[cfg(all(feature = "backend", unix))]
    ReleasePreflightRecover,
    /// Manage a coherent generation of loopback static Project services.
    Rollout {
        #[command(subcommand)]
        command: crate::cli_rollout::RolloutCommand,
    },
    #[command(flatten)]
    Archive(ArchiveCommand),
    /// Manage Project-local membership and machine bindings.
    Component {
        #[command(subcommand)]
        command: ComponentCommand,
    },
}

#[derive(clap::Args, Clone, Copy)]
pub(super) struct DeltaBudgetArgs {
    /// Independently admit this many decoded object bytes from the base archive.
    #[arg(long, requires = "base")]
    base_byte_budget: Option<u64>,
    /// Independently admit this many decoded object bytes from the exact target.
    #[arg(long, requires = "base")]
    target_byte_budget: Option<u64>,
    /// Independently bound typed objects in the exact input backup.
    #[arg(long)]
    base_object_budget: Option<usize>,
    /// Independently bound typed objects in the reconstructed target archive.
    #[arg(long)]
    target_object_budget: Option<usize>,
}

impl From<DeltaBudgetArgs> for ravel::project_exchange::delta::DeltaBudgets {
    fn from(value: DeltaBudgetArgs) -> Self {
        Self {
            base: value.base_byte_budget,
            target: value.target_byte_budget,
            base_objects: value.base_object_budget,
            target_objects: value.target_object_budget,
        }
    }
}

#[derive(clap::Args)]
pub(super) struct FrameProjectArchiveArgs {
    /// Existing raw or family-framed Project archive, according to the command.
    input: PathBuf,
    /// Write to a new archive path without replacing an existing file.
    #[arg(long)]
    into: PathBuf,
    /// Admit this many exact decoded native object bytes.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Bound the number of typed records in the complete archive.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Limit the decoded frame directory independently of payload admission.
    #[arg(long)]
    directory_budget: Option<u64>,
    /// Bound retained reconstruction index and verifier metadata.
    #[arg(long)]
    reconstruction_metadata: Option<u64>,
}

impl FrameProjectArchiveArgs {
    fn admission(
        &self,
        placement_work: Option<u64>,
    ) -> ravel::project_exchange::family_frames::FamilyFrameBudget {
        ravel::project_exchange::family_frames::FamilyFrameBudget {
            archive: project_archive_admission(self.byte_budget, self.object_budget),
            placement_work,
            directory_bytes: self.directory_budget,
            reassembly_metadata: self.reconstruction_metadata,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum ArchiveCommand {
    /// Reframe an exact raw Project bundle for selective file recovery.
    FrameBundle {
        #[command(flatten)]
        archive: FrameProjectArchiveArgs,
        /// Bound path-discovery work before writing the new representation.
        #[arg(long)]
        placement_work: Option<u64>,
    },
    /// Reconstruct and deep-check the exact canonical Project bundle.
    UnframeBundle(FrameProjectArchiveArgs),
    /// Export a published Snapshot and its complete portable ancestor closure.
    Bundle {
        #[arg(default_value = "main")]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        into: PathBuf,
        /// Use the original single-frame compact representation for compatibility.
        #[arg(long)]
        compact: bool,
        /// Keep the original uncompressed wire format instead of selecting automatically.
        #[arg(long, conflicts_with = "compact")]
        raw: bool,
        /// Independently admit this many decoded native object bytes.
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Export all or selected published refs and their exact ancestor closure.
    BundleRefs {
        #[arg(long, default_value = "main")]
        primary: ravel::refs::BranchName,
        /// Exact published name to include; repeat and include the primary.
        #[arg(long = "include-ref")]
        refs: Vec<ravel::refs::BranchName>,
        #[arg(long)]
        into: PathBuf,
        /// Use the original single-frame compact representation for compatibility.
        #[arg(long)]
        compact: bool,
        /// Keep the original uncompressed wire format instead of selecting automatically.
        #[arg(long, conflicts_with = "compact")]
        raw: bool,
        /// Independently admit this many decoded native object bytes.
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Deep-check a multi-ref Project archive or thin increment in disposable scratch.
    VerifyBundleRefs {
        input: PathBuf,
        /// When INPUT is a thin increment, supply its exact base backup.
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Independently admit this many decoded native object bytes.
        #[arg(long, conflicts_with = "base")]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long, conflicts_with = "base")]
        object_budget: Option<usize>,
        /// Use independent verified Blob packs instead of loose restores.
        #[arg(long)]
        packed: bool,
        #[command(flatten)]
        admission: DeltaBudgetArgs,
    },
    /// Restore every published ref from a multi-ref backup into a new directory.
    RestoreRefs {
        input: PathBuf,
        /// When INPUT is a thin increment, supply its exact base backup.
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long)]
        into: PathBuf,
        /// Independently admit this many decoded native object bytes.
        #[arg(long, conflicts_with = "base")]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long, conflicts_with = "base")]
        object_budget: Option<usize>,
        /// Use independent verified Blob packs instead of loose restores.
        #[arg(long)]
        packed: bool,
        #[command(flatten)]
        admission: DeltaBudgetArgs,
    },
    /// Write a compact increment from two exact multi-ref Project backup files.
    BundleDelta {
        base: PathBuf,
        target: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[command(flatten)]
        admission: DeltaBudgetArgs,
    },
    /// Export a thin increment directly from this Project's published refs.
    BundleDeltaLive {
        base: PathBuf,
        #[arg(long, default_value = "main")]
        primary: ravel::refs::BranchName,
        /// Exact published name to include; repeat and include the primary.
        #[arg(long = "include-ref")]
        refs: Vec<ravel::refs::BranchName>,
        #[arg(long)]
        into: PathBuf,
        #[command(flatten)]
        admission: DeltaBudgetArgs,
    },
    /// Reconstruct an exact full backup file from its base and increment.
    ExpandBundle {
        base: PathBuf,
        delta: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[command(flatten)]
        admission: DeltaBudgetArgs,
    },
    /// Deep-check a portable Project archive without keeping a restored workspace.
    VerifyBundle {
        input: PathBuf,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Independently admit this many decoded native object bytes.
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long)]
        object_budget: Option<usize>,
        /// Use independent verified Blob packs instead of loose restores.
        #[arg(long)]
        packed: bool,
    },
    /// Verify a Project bundle and restore it into a new directory.
    Restore {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[arg(long, default_value = "main")]
        reference: ravel::refs::BranchName,
        /// Independently admit this many decoded native object bytes.
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Maximum typed objects across the full archive (default: one million).
        #[arg(long)]
        object_budget: Option<usize>,
        /// Use independent verified Blob packs instead of loose restores.
        #[arg(long)]
        packed: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum ComponentCommand {
    /// List the manifest's components and this machine's repository bindings.
    List,
    /// Add a component to the manifest and bind it to a local repository.
    Add {
        name: String,
        /// Local native repository to bind as this component on this machine.
        #[arg(long)]
        repo: PathBuf,
        /// Relative directory where the component appears in composed Project trees.
        #[arg(long)]
        mount: String,
        #[arg(long, default_value = "source")]
        role: String,
        /// Name of another component this one depends on; repeat as needed.
        #[arg(long)]
        requires: Vec<String>,
    },
    /// Remove a component no other component requires; published Snapshots keep their pins.
    Remove { name: String },
    /// Rebind an existing component to a local repository on this machine.
    Bind {
        name: String,
        /// Local native repository to bind.
        #[arg(long)]
        repo: PathBuf,
    },
}

fn project_archive_admission(
    payload_bytes: Option<u64>,
    objects: Option<usize>,
) -> ravel::project_exchange::ProjectArchiveBudget {
    ravel::project_exchange::ProjectArchiveBudget {
        payload_bytes,
        objects,
    }
}

pub(super) fn run(cli: &crate::Cli, command: &ProjectCommand) -> io::Result<()> {
    let at = cli
        .at
        .clone()
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let mut out = io::stdout().lock();
    if let ProjectCommand::Delivery(args) = command {
        return show_delivery(cli, &at, args, &mut out);
    }
    if let ProjectCommand::Init { name } = command {
        let project = Project::initialize(&at, name)?;
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"project":project.info(),"name":name})
            );
        }
        return writeln!(out, "Initialized Project {name} ({})", project.info().id);
    }
    if let ProjectCommand::Archive(ArchiveCommand::Restore {
        input,
        into,
        reference,
        byte_budget,
        object_budget,
        packed,
    }) = command
    {
        let receipt = ravel::project_exchange::restore_archive_with_admission(
            input,
            into,
            Some(reference),
            *packed,
            project_archive_admission(*byte_budget, *object_budget),
        )?;
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::Archive(ArchiveCommand::VerifyBundle {
        input,
        scratch,
        byte_budget,
        object_budget,
        packed,
    }) = command
    {
        let receipt = ravel::backup_verify::verify_project_archive_with_admission(
            input,
            scratch.as_deref(),
            false,
            *packed,
            project_archive_admission(*byte_budget, *object_budget),
        )?;
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::Archive(ArchiveCommand::RestoreRefs {
        input,
        base,
        into,
        byte_budget,
        object_budget,
        packed,
        admission,
    }) = command
    {
        if base.is_none()
            && (admission.base_object_budget.is_some() || admission.target_object_budget.is_some())
        {
            return Err(invalid("thin Project object budgets require --base"));
        }
        let receipt = match base {
            Some(base) => ravel::project_exchange::restore_ref_delta_with_packing(
                base,
                input,
                into,
                (*admission).into(),
                *packed,
            )?,
            None => ravel::project_exchange::restore_archive_with_admission(
                input,
                into,
                None,
                *packed,
                project_archive_admission(*byte_budget, *object_budget),
            )?,
        };
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::Archive(ArchiveCommand::VerifyBundleRefs {
        input,
        base,
        scratch,
        byte_budget,
        object_budget,
        packed,
        admission,
    }) = command
    {
        if base.is_none()
            && (admission.base_object_budget.is_some() || admission.target_object_budget.is_some())
        {
            return Err(invalid("thin Project object budgets require --base"));
        }
        let receipt = match base {
            Some(base) => ravel::backup_verify::verify_project_ref_delta_with_packing(
                base,
                input,
                scratch.as_deref(),
                (*admission).into(),
                *packed,
            )?,
            None => ravel::backup_verify::verify_project_archive_with_admission(
                input,
                scratch.as_deref(),
                true,
                *packed,
                project_archive_admission(*byte_budget, *object_budget),
            )?,
        };
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::ChangeSet {
        command:
            crate::cli_change_set::ChangeSetCommand::Review(
                crate::cli_change_set::ReviewCommand::ReadReview {
                    input,
                    scratch,
                    patch,
                },
            ),
    } = command
    {
        return crate::cli_change_set::read_offline(
            cli,
            &mut out,
            input,
            scratch.as_deref(),
            *patch,
        );
    }
    if let ProjectCommand::ChangeSet {
        command:
            command @ (crate::cli_change_set::ChangeSetCommand::Evidence { .. }
            | crate::cli_change_set::ChangeSetCommand::Exposure { .. }),
    } = command
    {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let project = Project::open_read_only(&root)?;
        return crate::cli_change_set::run(cli, &project, command, &mut out);
    }
    if let ProjectCommand::ChangeSet { command } = command {
        if let Some(result) = crate::cli_change_set::transport(cli, &mut out, command) {
            return result;
        }
    }
    use ravel::project_exchange::delta;
    let delta_receipt = match command {
        ProjectCommand::Archive(ArchiveCommand::BundleDelta {
            base,
            target,
            into,
            admission,
        }) => Some(delta::create_with_budgets(
            base,
            target,
            into,
            (*admission).into(),
        )?),
        ProjectCommand::Archive(ArchiveCommand::ExpandBundle {
            base,
            delta,
            into,
            admission,
        }) => Some(delta::expand_with_budgets(
            base,
            delta,
            into,
            (*admission).into(),
        )?),
        _ => None,
    };
    if let Some(receipt) = delta_receipt {
        return print_delta(cli, &mut out, &receipt);
    }
    if let ProjectCommand::Rollout { command } = command {
        drop(out);
        return crate::cli_rollout::run(cli, &at, command);
    }
    if let ProjectCommand::CheckBundle(CheckBundleArgs {
        archive,
        byte_budget,
        object_budget,
        metadata_budget,
    }) = command
    {
        let proof = ravel::project_exchange::check_project_archive_streamed(
            archive,
            project_archive_admission(*byte_budget, *object_budget),
            *metadata_budget,
        )?;
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"project_archive_stream_check":proof})
            )
        } else {
            writeln!(
                out,
                "{}: streamed {} verified objects across {} repositories. No restore rehearsed.",
                proof.archive.project, proof.archive.objects, proof.archive.repositories
            )
        };
    }
    use ravel::project_exchange::family_frames;
    let frame_receipt = match command {
        ProjectCommand::Archive(ArchiveCommand::FrameBundle {
            archive,
            placement_work,
        }) => Some(family_frames::frame_bundle(
            &archive.input,
            &archive.into,
            archive.admission(*placement_work),
        )?),
        ProjectCommand::Archive(ArchiveCommand::UnframeBundle(archive)) => Some(
            family_frames::unframe_bundle(&archive.input, &archive.into, archive.admission(None))?,
        ),
        _ => None,
    };
    if let Some(receipt) = frame_receipt {
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema": 1, "project_archive_frame": receipt})
            )
        } else if let Some(framed) = receipt.compressed {
            writeln!(
                out,
                "{}: deep-checked {} objects; framed {} native bytes into {} bytes across {} data frames.",
                receipt.native.archive.project,
                receipt.native.archive.objects,
                receipt.native_bytes,
                framed.stored_bytes,
                framed.frames
            )
        } else {
            writeln!(
                out,
                "{}: reconstructed and deep-checked {} native bytes covering {} objects.",
                receipt.native.archive.project,
                receipt.native_bytes,
                receipt.native.archive.objects
            )
        };
    }
    if let ProjectCommand::RecoverBundlePaths(args) = command {
        let Some(component) = &args.component else {
            let proof = ravel::project_exchange::export_archive_workspace_paths(
                &args.archive,
                &args.into,
                ravel::project_exchange::ArchiveWorkspaceSelection {
                    project: args.expect_project,
                    snapshot: args.expect_snapshot,
                    paths: &args.path,
                    byte_budget: args.byte_budget,
                    object_budget: args.object_budget,
                    decode_byte_budget: args.decode_byte_budget,
                    metadata_budget: args.metadata_budget,
                },
            )?;
            return if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"project_archive_workspace_path_export":proof})
                )
            } else {
                let files: usize = proof
                    .workspace
                    .components
                    .iter()
                    .map(|row| row.selection.materialized.files)
                    .sum();
                writeln!(
                    out,
                    "Recovered {files} exact files across {} mounts at {}. Other archive payloads and the footer were not verified.",
                    proof.workspace.components.len(),
                    proof.workspace.snapshot
                )
            };
        };
        let proof = ravel::project_exchange::export_archive_paths(
            &args.archive,
            &args.into,
            ravel::project_exchange::ArchivePathSelection {
                project: args.expect_project,
                snapshot: args.expect_snapshot,
                component,
                paths: &args.path,
                byte_budget: args.byte_budget,
                object_budget: args.object_budget,
                decode_byte_budget: args.decode_byte_budget,
                metadata_budget: args.metadata_budget,
            },
        )?;
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"project_archive_path_export":proof})
            )
        } else {
            writeln!(
                out,
                "Recovered {} exact files from {} at {}. Other archive payloads and the footer were not verified.",
                proof.selection.materialized.files, proof.selection.name, proof.selection.snapshot,
            )
        };
    }
    if let ProjectCommand::InspectBundle { archive } = command {
        let proof = ravel::project_exchange::inspect_project_archive(archive)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"project_archive_inspection":proof})
            )
        } else {
            writeln!(
                out,
                "{}: {} declared Snapshots across {} repositories, {} archive bytes. Payload not verified.",
                proof.project, proof.snapshots, proof.repositories, proof.encoded_archive_bytes
            )?;
            writeln!(out, "Primary Snapshot: {}.", proof.snapshot)
        };
    }
    if let ProjectCommand::CompareReleaseArchives {
        before,
        after,
        expect_before,
        expect_after,
        service,
    } = command
    {
        let report = ravel::release_archive::compare_release_archives(
            before,
            *expect_before,
            after,
            *expect_after,
            service.as_deref(),
        )?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"archive_comparison":report}));
        }
        writeln!(
            out,
            "Release {} -> {} (pinned manifests only).",
            report.before.release, report.after.release,
        )?;
        for row in report.services {
            if row.status != "unchanged" || !row.affected_by.is_empty() {
                writeln!(
                    out,
                    "  {}: {}; changed: {}; affected by: {}",
                    row.name,
                    row.status,
                    row.changed.join(", "),
                    row.affected_by.join(", "),
                )?;
            }
        }
        if let Some(output) = report.service_output {
            writeln!(
                out,
                "{}: {} changed output paths",
                output.service,
                output.changes.len()
            )?;
            for row in output.changes {
                writeln!(
                    out,
                    "  {}: {}",
                    row.path.escape_debug(),
                    row.changed.join(", ")
                )?;
            }
        }
        return writeln!(out, "No source or output body was read or verified.");
    }
    if let ProjectCommand::InspectReleaseArchive { archive, expect } = command {
        let report = ravel::release_archive::inspect_release_archive_admission(archive, *expect)?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"release_admission":report}));
        }
        writeln!(
            out,
            "Archive {}: {} services, {} output files",
            report.archive, report.services, report.output_files
        )?;
        writeln!(
            out,
            "Source wire: {} bytes{}; logical outputs: {} bytes{}.",
            report.source_wire_bytes,
            if report.explicit_source_wire_budget_required {
                " (requires --source-wire-budget)"
            } else {
                ""
            },
            report.logical_artifact_bytes,
            if report.explicit_artifact_budget_required {
                " (requires --artifact-budget)"
            } else {
                ""
            },
        )?;
        return writeln!(
            out,
            "Manifest only. No payload, decoded source size, or source object count was verified."
        );
    }
    if let ProjectCommand::RestoreReleaseSource(RestoreReleaseSourceArgs {
        archive,
        expect,
        into,
        packed_source,
        source_admission,
    }) = command
    {
        let proof = ravel::release_archive::restore_release_source(
            archive,
            *expect,
            into,
            (*source_admission).into(),
            *packed_source,
        )?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"release_source":proof}));
        }
        return writeln!(
            out,
            "Restored exact source Snapshot {}. Archived outputs were not verified.",
            proof.source.snapshot
        );
    }
    if let ProjectCommand::VerifyReleaseArchive(VerifyReleaseArchiveArgs {
        archive,
        expect,
        restore_project,
        packed_source,
        artifact_budget,
        source_admission,
    }) = command
    {
        let receipt = ravel::release_archive::verify_static_generation_archive_profile(
            archive,
            *expect,
            restore_project.as_deref(),
            ravel::release_archive::ReleaseArchiveVerification {
                artifact_budget: *artifact_budget,
                source_budget: (*source_admission).into(),
                packed_source: *packed_source,
            },
        )?;
        return crate::cli_rollout::print_release_archive(cli, &mut out, &receipt);
    }
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    if let ProjectCommand::RebuildReleaseArchive(ProjectRebuildReleaseArchiveArgs {
        archive,
        expect,
        component,
        pipeline,
        plan,
        target_platform,
        services,
        trusted_host: _,
        docker,
        artifact_budget,
        source_only,
        output_budget,
        source_admission,
        packed_source,
        failure_logs,
        max_output_differences,
    }) = command
    {
        if !*plan && target_platform.is_some() {
            return Err(invalid("--target-platform is only available with --plan"));
        }
        use ravel::release_archive::ArchivedOutputCheck;
        let location = component.as_deref().zip(pipeline.as_ref());
        let archived_outputs = if *source_only {
            ArchivedOutputCheck::ManifestOnly
        } else {
            ArchivedOutputCheck::VerifiedBodies
        };
        if *plan {
            let report = ravel::release_archive::plan_static_generation_rebuild_profile(
                archive,
                *expect,
                location,
                services,
                ravel::release_archive::ReleaseArchiveVerification {
                    artifact_budget: *artifact_budget,
                    source_budget: (*source_admission).into(),
                    packed_source: *packed_source,
                },
                archived_outputs,
                target_platform.as_deref(),
            )?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1, "archive_rebuild_plan":report})
                )?;
            } else {
                writeln!(
                    out,
                    "Verified {} at {}:{}; provider {} for {}. Nothing ran.",
                    report.archive.snapshot,
                    report.location.component,
                    report.location.path,
                    report.provider,
                    report.target_platform
                )?;
                if *source_only {
                    writeln!(out, "Original archived output bodies were not verified.")?;
                }
                if !report.execution_supported_on_platform {
                    writeln!(
                        out,
                        "This archived execution profile is not supported on this platform."
                    )?;
                }
                for task in report.prerequisites {
                    writeln!(
                        out,
                        "{}: {}{}",
                        task.task,
                        task.program.escape_debug(),
                        task.image.map_or_else(String::new, |image| format!(
                            " in {}",
                            image.escape_debug()
                        ))
                    )?;
                }
            }
            return Ok(());
        }
        let report = ravel::release_archive::rebuild_static_generation_archive(
            archive,
            *expect,
            ravel::release_archive::ArchiveRebuild {
                location,
                services,
                docker: *docker,
                archived_outputs,
                artifact_budget: *artifact_budget,
                output_budget: *output_budget,
                failure_logs: *failure_logs,
                source_budget: (*source_admission).into(),
                packed_source: *packed_source,
                max_output_differences: *max_output_differences as usize,
            },
        )?;
        if cli.json {
            writeln!(out, "{}", json!({"schema":1, "archive_rebuild":report}))?;
        } else {
            if *source_only {
                writeln!(out, "Original archived output bodies were not verified.")?;
            }
            for service in &report.services {
                writeln!(
                    out,
                    "{}: {}",
                    service.service,
                    if service.matches {
                        "exact output"
                    } else {
                        "output differs or is missing"
                    }
                )?;
                if let Some(details) = &service.output_comparison {
                    for row in &details.files {
                        writeln!(out, "  {}: {}", row.path, row.change)?;
                    }
                    if details.omitted != 0 {
                        writeln!(out, "  {} additional changed paths", details.omitted)?;
                    }
                }
            }
            for task in &report.failure_logs {
                for (name, suffix) in [("stdout", &task.stdout), ("stderr", &task.stderr)] {
                    if let Some(suffix) = suffix.as_ref().filter(|suffix| !suffix.text.is_empty()) {
                        let clipped = if suffix.truncated { " tail" } else { "" };
                        writeln!(
                            out,
                            "{} {name}{clipped}: {}",
                            task.task,
                            suffix.text.escape_debug()
                        )?;
                    }
                }
            }
            if report.omitted_failure_logs != 0 {
                writeln!(
                    out,
                    "{} additional failed task logs omitted.",
                    report.omitted_failure_logs
                )?;
            }
            writeln!(
                out,
                "Rebuild outputs {} (Run {}; non-authoritative).",
                if report.matches {
                    "match"
                } else {
                    "do not match"
                },
                report.rebuilt.state,
            )?;
        }
        return Ok(());
    }
    if let ProjectCommand::PreviewReleaseArchive(ProjectPreviewReleaseArchiveArgs {
        archive,
        expect,
        services,
        port,
        requests,
        artifact_budget,
    }) = command
    {
        let mut preview = ravel::release_archive::preview_static_generation_archive(
            archive,
            *expect,
            services,
            *artifact_budget,
        )?;
        let listener = ravel::preview::StaticSite::listen(([127, 0, 0, 1], *port).into())?;
        let address = listener.local_addr()?;
        let mut out = io::stdout().lock();
        if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"url":format!("http://{address}"),"archive_preview":preview.proof})
            )?;
        } else {
            writeln!(
                out,
                "Verified archive outputs at http://{address}. Source was not verified."
            )?;
        }
        out.flush()?;
        drop(out);
        return preview.serve(listener, *requests);
    }
    if let ProjectCommand::PreviewRolloutBackup(args) = command {
        let mut preview = ravel::artifacts::preview_rollout_artifact_backup(
            &args.backup,
            args.expect,
            &args.services,
            args.artifact_budget,
        )?;
        let listener = ravel::preview::StaticSite::listen(([127, 0, 0, 1], args.port).into())?;
        let address = listener.local_addr()?;
        let mut out = io::stdout().lock();
        if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"url":format!("http://{address}"),"rollout_backup_preview":preview.proof})
            )?;
        } else {
            writeln!(
                out,
                "Verified static outputs at http://{address}. Source and Runtime were not required."
            )?;
        }
        out.flush()?;
        drop(out);
        return preview.serve(listener, args.requests);
    }
    if let ProjectCommand::ExportReleaseOutputs(ProjectExportReleaseOutputsArgs {
        archive,
        expect,
        artifact,
        into,
        paths,
        artifact_budget,
    }) = command
    {
        let report = ravel::release_archive::export_outputs(
            archive,
            *expect,
            *artifact,
            paths,
            into,
            *artifact_budget,
        )?;
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"release_outputs":report}))
        } else {
            writeln!(
                out,
                "Restored {} exact output files from {}. Source was not verified.",
                report.files, report.archive
            )
        };
    }
    if let ProjectCommand::ReleaseCompare(args) = command {
        use ravel::project_release::{ReleaseSelection, ReleaseSpec};
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let before = ReleaseSpec::read_file(&args.before)?;
        let after = ReleaseSpec::read_file(&args.after)?;
        let report = Project::open_read_only(&root)?.compare_recorded_releases(
            ReleaseSelection {
                snapshot: &args.before_snapshot,
                run: args.before_run,
                spec: &before,
            },
            ReleaseSelection {
                snapshot: &args.after_snapshot,
                run: args.after_run,
                spec: &after,
            },
        )?;
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"release_compare":report,"payload_read":false,"deployed":false}),
            );
        }
        writeln!(
            out,
            "Release {} -> {} (recorded evidence only).",
            report.before.plan, report.after.plan
        )?;
        for row in report.services {
            if row.status != "unchanged" || !row.affected_by.is_empty() {
                writeln!(
                    out,
                    "  {}: {}; changed: {}; affected by: {}",
                    row.name,
                    row.status,
                    row.changed.join(", "),
                    row.affected_by.join(", ")
                )?;
            }
        }
        return writeln!(
            out,
            "No artifact payload was read and nothing was deployed."
        );
    }
    if let ProjectCommand::BackportStatus(args) = command {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let mut status = Project::open_read_only(&root)?.backport_status_with_preview(
            &args.release,
            &args.upstream,
            args.budget,
            crate::cli_backport::preview_mode(args.plan, args.series),
        )?;
        for component in &mut status.components {
            crate::cli_backport::filter_rows(&mut component.report, &args.only)?;
        }
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"project_backport_status":status})
            );
        }
        for component in &status.components {
            writeln!(
                out,
                "{} ({}..{}):",
                ravel::io::terminal_text(&component.name),
                component.release_commit,
                component.upstream_commit
            )?;
            crate::cli_backport::print_backports(&mut out, &component.report)?;
        }
        for skipped in &status.skipped {
            writeln!(
                out,
                "{}: {}",
                ravel::io::terminal_text(&skipped.name),
                skipped.reason
            )?;
        }
        return writeln!(
            out,
            "{} component(s) unchanged. No refs or Snapshots changed.",
            status.unchanged.len()
        );
    }
    if let ProjectCommand::TraceChange(args) = command {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let trace = Project::open_read_only(&root)?.trace_change_in_snapshots(
            ravel::project_history::SnapshotChangeQuery {
                from: &args.from,
                component: &args.component,
                target: args.commit,
                fix: args.fix,
                scan: args.scan,
                budget: args.budget,
                plan: args.plan,
            },
        )?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"snapshot_change_trace":trace}));
        }
        for carrier in &trace.carriers {
            writeln!(
                out,
                "{:<16} {}  {}",
                format!("{:?}", carrier.relation).to_lowercase(),
                carrier.commit,
                ravel::io::terminal_text(&carrier.subject)
            )?;
        }
        for row in &trace.rows {
            let state = match (&row.change, &row.commit) {
                (Some(state), _) => {
                    let mut text = format!("{:?}", state.presence).to_lowercase();
                    if row.by_ancestry {
                        text.push_str(" by ancestry");
                    } else if let Some(carrier) = state.carrier {
                        text.push_str(&format!(" via {carrier}"));
                    }
                    if let Some(fix) = &row.fix {
                        text.push_str(&format!("; fix {:?}", fix.presence).to_lowercase());
                    }
                    text
                }
                (None, _) => "component not pinned".to_owned(),
            };
            writeln!(
                out,
                "{} {}{}{}",
                row.snapshot,
                state,
                if row.exposed { "  EXPOSED" } else { "" },
                row.replay.as_ref().map_or(String::new(), |r| format!(
                    "; replay {}",
                    crate::cli_trace::replay_text(r)
                ))
            )?;
        }
        if let Some(next) = &trace.next_anchor {
            writeln!(out, "Continue with --from {next}.")?;
        }
        return writeln!(
            out,
            "Examined {} Snapshot(s) and {} Commit(s); no refs or Snapshots changed.",
            trace.examined, trace.stats.commits
        );
    }
    if let ProjectCommand::ArtifactLineage(ArtifactLineageArgs {
        id,
        limit,
        history,
        after_run,
    }) = command
    {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let trace = Project::open_read_only(&root)?.artifact_lineage_page(
            *id,
            *limit,
            *history,
            after_run.as_ref(),
        )?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"artifact_lineage":trace}));
        }
        writeln!(out, "Artifact {}: {} files", trace.artifact, trace.files)?;
        for pin in &trace.retention_pins {
            writeln!(out, "  Retention pin {pin}")?;
        }
        if trace.more_retention_pins {
            writeln!(out, "  More retention pins exceed the requested limit.")?;
        }
        for row in trace.runs {
            writeln!(
                out,
                "  Run {} / {} attempt {} ({}): {}",
                row.run, row.task, row.attempt, row.run_state, row.history
            )?;
            if let Some(source) = row.reuse {
                writeln!(out, "    Reused output from Run {}", source.producer)?;
            }
        }
        for source in trace.sources {
            for queue in source.queue_intents {
                writeln!(
                    out,
                    "  Snapshot {}: queue {} prefix {} ({})",
                    source.history, queue.proof.plan, queue.proof.prefix, queue.phase
                )?;
            }
            for set in source.change_sets {
                writeln!(
                    out,
                    "  Snapshot {}: Change Set {} ({:?})",
                    source.history, set.name, set.phase
                )?;
            }
        }
        for row in trace.generations {
            writeln!(
                out,
                "  Rollout {}: generation {} / {} (desired {}, recorded serving {})",
                row.rollout, row.generation, row.service, row.desired, row.recorded_serving
            )?;
        }
        if let Some(next) = trace.next_runs_after {
            writeln!(out, "More Run links: continue with --after-run {next}.")?;
        }
        if trace.more_generation_rows {
            writeln!(
                out,
                "More generation links may exist; use project rollout trace-artifact to page them."
            )?;
        }
        return Ok(());
    }
    if let ProjectCommand::GitAdopt(args) = command {
        let receipt = ravel::project_git_handoff::adopt_git_handoff(
            &args.handoff,
            args.expect_receipt,
            &args.into,
            &args.name,
            &ravel::project_git_handoff::GitAdoptOptions {
                object_budget: args.object_budget,
                large_blob_budget: args.large_blob_budget,
            },
        )?;
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"git_adoption":receipt}))
        } else {
            writeln!(
                out,
                "Adopted {} Git repositories in new Project {} at Snapshot {}.",
                receipt.components.len(),
                receipt.new_project,
                receipt.new_snapshot
            )
        };
    }
    let project = project_at(&at)?;
    match command {
        ProjectCommand::GitAdopt(_) => Err(invalid("expected a Git handoff directory")),
        ProjectCommand::GitHandoff(args) => {
            let mut algorithms = std::collections::BTreeMap::new();
            for value in &args.algorithms {
                if algorithms
                    .insert(value.name.clone(), value.algorithm)
                    .is_some()
                {
                    return Err(invalid("a Git component format was specified twice"));
                }
            }
            let receipt = project.export_git_handoff(
                &args.snapshot,
                &args.into,
                &ravel::project_git_handoff::GitHandoffOptions {
                    expected: args.expect,
                    components: args.components.clone(),
                    default_algorithm: args.algorithm,
                    algorithms,
                    object_budget: args.object_budget,
                    large_blob_budget: args.large_blob_budget,
                },
            )?;
            let receipt_id = receipt.receipt_id()?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "schema":1,"git_handoff":receipt,"receipt_id":receipt_id.to_string()
                    })
                )
            } else {
                writeln!(
                    out,
                    "Exported {} Git repositories from exact Project Snapshot {}.",
                    receipt.components.len(),
                    receipt.snapshot
                )?;
                writeln!(out, "Receipt ID: {receipt_id}")
            }
        }

        #[cfg(any(unix, all(windows, feature = "windows-host")))]
        ProjectCommand::RebuildReleaseArchive(ProjectRebuildReleaseArchiveArgs { .. }) => {
            Err(invalid("expected an offline release archive"))
        }
        ProjectCommand::Init { .. }
        | ProjectCommand::Delivery(_)
        | ProjectCommand::Archive(ArchiveCommand::Restore { .. })
        | ProjectCommand::Archive(ArchiveCommand::BundleDelta { .. })
        | ProjectCommand::Archive(ArchiveCommand::ExpandBundle { .. })
        | ProjectCommand::Archive(ArchiveCommand::FrameBundle { .. })
        | ProjectCommand::Archive(ArchiveCommand::UnframeBundle(_))
        | ProjectCommand::Archive(ArchiveCommand::RestoreRefs { .. })
        | ProjectCommand::Archive(ArchiveCommand::VerifyBundleRefs { .. })
        | ProjectCommand::Archive(ArchiveCommand::VerifyBundle { .. })
        | ProjectCommand::VerifyReleaseArchive(VerifyReleaseArchiveArgs { .. })
        | ProjectCommand::InspectReleaseArchive { .. }
        | ProjectCommand::CompareReleaseArchives { .. }
        | ProjectCommand::InspectBundle { .. }
        | ProjectCommand::CheckBundle(CheckBundleArgs { .. })
        | ProjectCommand::RecoverBundlePaths(_)
        | ProjectCommand::RestoreReleaseSource(RestoreReleaseSourceArgs { .. })
        | ProjectCommand::ExportReleaseOutputs(ProjectExportReleaseOutputsArgs { .. })
        | ProjectCommand::PreviewReleaseArchive(ProjectPreviewReleaseArchiveArgs { .. })
        | ProjectCommand::PreviewRolloutBackup(ProjectPreviewRolloutBackupArgs { .. })
        | ProjectCommand::TraceChange(_)
        | ProjectCommand::BackportStatus(_)
        | ProjectCommand::ArtifactLineage(ArtifactLineageArgs { .. }) => {
            Err(invalid("expected an existing Project"))
        }
        #[cfg(any(unix, all(windows, feature = "windows-host")))]
        ProjectCommand::BisectComposition(ProjectBisectCompositionArgs {
            good,
            bad,
            task,
            runs,
            pipeline,
            component,
            provider,
            adaptive,
            disjoint,
            resume,
            budget,
            repeats,
            verdict,
            compact_ledger,
            recommend,
            into,
        }) => {
            let spec = ravel::project_bisect::CompositionExperiment {
                good,
                bad,
                task,
                anchors: runs,
                path: pipeline,
                component,
                provider: (*provider).into(),
                budget: *budget,
                repeats: *repeats,
                verdict: *verdict,
                compact_ledger: *compact_ledger,
                into,
            };
            let report = if *disjoint {
                project.bisect_composition_disjoint(spec, *resume)?
            } else if *resume {
                project.resume_bisect_composition(spec)?
            } else if *adaptive {
                project.bisect_composition_adaptive(spec)?
            } else {
                project.bisect_composition(spec)?
            };
            if cli.json {
                let mut json = json!({"schema":1,"composition":report});
                if *recommend {
                    json["observed_passing_candidate"] =
                        serde_json::to_value(&report.recommendation).map_err(io::Error::other)?;
                }
                writeln!(out, "{json}")
            } else {
                writeln!(
                    out,
                    "Pinned task {}: {} compositions; complete {}, non-monotone {}, unstable {}.",
                    report.task,
                    report.observations.len(),
                    report.fully_observed,
                    report.non_monotone,
                    report.unstable
                )?;
                for failure in report
                    .single_removal_witnesses
                    .iter()
                    .filter(|set| !report.minimal_observed_failures.contains(set))
                {
                    writeln!(
                        out,
                        "Single-removal witness (not fully subset-verified): {}",
                        failure.join(", ")
                    )?;
                }
                for failure in report.minimal_observed_failures {
                    writeln!(
                        out,
                        "Observed minimal failing combination: {}",
                        failure.join(", ")
                    )?;
                }
                if *recommend {
                    if let Some(candidate) = report.recommendation {
                        writeln!(
                            out,
                            "Largest observed passing candidate: {} newer pins ({} verdict). No proposal created.",
                            candidate.selected_newer.len(),
                            candidate.verdict_scope
                        )?;
                        for pin in candidate.exact_pins {
                            writeln!(out, "  {}=commit:{}", pin.component, pin.commit)?;
                        }
                    } else {
                        writeln!(out, "No non-baseline composition was observed passing.")?;
                    }
                }
                writeln!(
                    out,
                    "Experimental evidence: {} (no published refs changed).",
                    into.display()
                )
            }
        }
        #[cfg(any(unix, all(windows, feature = "windows-host")))]
        ProjectCommand::PreviewProposal(ProjectPreviewProposalArgs {
            operation,
            pipeline,
            component,
            task,
            focused,
            trusted_host: _,
            docker,
            port,
            requests,
            serve_for,
            evidence,
            output_budget,
            spool_budget,
        }) => {
            drop(out);
            project.preview_proposal(
                ravel::project_preview::ProposalPreview {
                    operation: *operation,
                    path: pipeline,
                    component,
                    task,
                    focused: *focused,
                    docker: *docker,
                    port: *port,
                    requests: *requests,
                    serve_for_seconds: *serve_for,
                    evidence: evidence.as_deref(),
                    output_budget: *output_budget,
                    spool_budget: *spool_budget,
                },
                |ready| {
                    let mut out = io::stdout().lock();
                    if cli.json {
                        writeln!(out, "{}", json!({"schema":1,"proposal_preview":ready}))?;
                    } else {
                        writeln!(
                            out,
                            "Preview of unpublished Snapshot {} at {}. No refs changed.",
                            ready.snapshot, ready.url
                        )?;
                    }
                    out.flush()
                },
            )
        }
        ProjectCommand::Bisect(ProjectBisectArgs {
            good,
            bad,
            task,
            runs,
            probe,
            pipeline,
            component,
            probe_budget,
        }) => {
            let (report, fresh) = if let Some(provider) = probe {
                #[cfg(any(unix, all(windows, feature = "windows-host")))]
                {
                    use ravel::project_bisect::BisectProbeSpec;
                    let result = project.bisect_probe(
                        good,
                        bad,
                        task,
                        runs,
                        BisectProbeSpec {
                            component: component
                                .as_deref()
                                .ok_or_else(|| invalid("probe needs a component"))?,
                            path: pipeline
                                .as_ref()
                                .ok_or_else(|| invalid("probe needs a pipeline file"))?,
                            provider: (*provider).into(),
                            budget: probe_budget.unwrap_or(4),
                        },
                    )?;
                    (result.report, Some((result.runs, result.stop)))
                }
                #[cfg(not(any(unix, all(windows, feature = "windows-host"))))]
                {
                    let _ = (provider, pipeline, component, probe_budget);
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Project bisect probe execution is not qualified on this platform",
                    ));
                }
            } else {
                (
                    project.bisect_evidence(good, bad, task, runs)?,
                    None::<(Vec<uuid::Uuid>, &'static str)>,
                )
            };
            if cli.json {
                if let Some((runs, stop)) = fresh {
                    writeln!(
                        out,
                        "{}",
                        json!({"schema":1,"bisect":report,
                        "probes":{"runs":runs,"stop":stop}})
                    )
                } else {
                    writeln!(out, "{}", json!({"schema":1,"bisect":report}))
                }
            } else {
                writeln!(
                    out,
                    "Project bisect: {} ({} Snapshots)",
                    report.status, report.snapshots
                )?;
                if let Some(next) = report.next {
                    writeln!(out, "Next Snapshot to test: {next}")?;
                }
                if let (Some(good), Some(bad)) = (report.latest_good, report.earliest_bad) {
                    writeln!(
                        out,
                        "Latest observed pass: {good}; earliest observed failure: {bad}"
                    )?;
                }
                if let Some(change) = report.manifest_change {
                    writeln!(
                        out,
                        "Project manifest: {} -> {}",
                        change.before, change.after
                    )?;
                    if !change.project_fields.is_empty() {
                        writeln!(
                            out,
                            "  Project fields: {}",
                            change.project_fields.join(", ")
                        )?;
                    }
                    for row in change.components {
                        let suffix = if row.fields.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", row.fields.join(", "))
                        };
                        writeln!(
                            out,
                            "  {} component {}: {} -> {}{suffix}",
                            row.kind,
                            row.component,
                            row.before_mount
                                .as_deref()
                                .unwrap_or("(absent)")
                                .escape_debug(),
                            row.after_mount
                                .as_deref()
                                .unwrap_or("(absent)")
                                .escape_debug(),
                        )?;
                    }
                }
                if let Some((runs, stop)) = fresh {
                    writeln!(out, "Probe stop: {stop}")?;
                    for id in runs {
                        writeln!(out, "New Run: {id}")?;
                    }
                }
                Ok(())
            }
        }
        ProjectCommand::Doctor(ProjectDoctorArgs {
            snapshot,
            storage: true,
            ..
        }) => {
            let default = "main".parse().map_err(io::Error::other)?;
            let report = project.observe_snapshot_storage(snapshot.as_ref().unwrap_or(&default))?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1, "storage":report}))
            } else {
                writeln!(
                    out,
                    "Observed {} physical pools for Snapshot {}.",
                    report.pools.len(),
                    report.snapshot
                )?;
                for pool in report.pools {
                    writeln!(
                        out,
                        "  {}: {} published components, {} loose bytes",
                        pool.pool,
                        pool.components.len(),
                        pool.storage.loose.file_bytes
                    )?;
                    if let Some(packed) = pool.storage.blob_packs {
                        writeln!(
                            out,
                            "    {} committed Blob pack bytes, {} catalog bytes",
                            packed.committed_pack_file_bytes, packed.catalog_file_bytes
                        )?;
                    }
                    if let Some(grouped) = pool.storage.grouped_metadata {
                        writeln!(
                            out,
                            "    {} grouped metadata records, {} file bytes",
                            grouped.records, grouped.file_bytes
                        )?;
                    }
                }
                for unavailable in report.unavailable {
                    writeln!(
                        out,
                        "  {} unavailable: {}",
                        unavailable.component.name, unavailable.reason
                    )?;
                }
                Ok(())
            }
        }
        ProjectCommand::Doctor(ProjectDoctorArgs {
            runtime: true,
            artifact_storage,
            artifact_deep,
            ..
        }) => crate::runtime_doctor(
            cli,
            &project.info().root,
            true,
            artifact_storage.then_some(*artifact_deep),
        ),
        ProjectCommand::Doctor(ProjectDoctorArgs {
            all_refs: true,
            deep,
            object_budget,
            ..
        }) => {
            let report = project.verify_published_refs_with_object_budget(*deep, *object_budget)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"verification":report}))
            } else {
                writeln!(
                    out,
                    "Verified {} published refs, {} distinct Snapshots and {} repositories ({}).",
                    report.refs.len(),
                    report.snapshots,
                    report.repositories,
                    if report.deep { "deep" } else { "envelopes" }
                )
            }
        }
        ProjectCommand::Doctor(ProjectDoctorArgs {
            snapshot,
            deep,
            object_budget,
            ..
        }) => {
            let default = "main".parse()?;
            let report = project.verify_snapshot_with_object_budget(
                snapshot.as_ref().unwrap_or(&default),
                *deep,
                *object_budget,
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"verification":report}))
            } else {
                writeln!(
                    out,
                    "{}: {} Snapshots, {} retained pins in {} repositories",
                    report.snapshot, report.snapshots, report.pins, report.repositories
                )
            }
        }
        ProjectCommand::ReleaseCompare(_) => Err(invalid("release comparison was not dispatched")),
        ProjectCommand::ReleasePlan(ReleasePlanArgs {
            input,
            snapshot,
            run,
            artifact_budget,
        }) => {
            let bytes = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
            let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
            let spec = ravel::project_release::ReleaseSpec::parse(text)?;
            let plan = project.release_plan_with_payload_budget(
                snapshot,
                *run,
                &spec,
                *artifact_budget,
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"plan":plan,"deployed":false}))
            } else {
                writeln!(out, "Project release plan {}", plan.id)?;
                writeln!(out, "Snapshot {}, Run {run}", plan.evidence.snapshot)?;
                for service in &plan.evidence.services {
                    writeln!(out, "{}: {}", service.name, service.artifact)?;
                }
                writeln!(
                    out,
                    "Migration: {:?}. Nothing was deployed.",
                    plan.evidence.migration
                )
            }
        }
        #[cfg(all(feature = "backend", unix))]
        ProjectCommand::ReleasePreflight {
            input,
            snapshot,
            run,
        } => {
            let bytes = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
            let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
            let spec = ravel::project_release::ReleaseSpec::parse(text)?;
            let report = project.preflight_backend_release(snapshot, *run, &spec)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"preflight":report,"deployed":false})
                )
            } else {
                writeln!(
                    out,
                    "Checked {} services in release {}. No routes changed.",
                    report.ready.len(),
                    report.plan
                )
            }
        }
        #[cfg(all(feature = "backend", unix))]
        ProjectCommand::ReleasePreflightRecover => {
            project.recover_backend_preflight()?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"preflight_clean":true,"deployed":false})
                )
            } else {
                writeln!(out, "Preflight resources are clean. No routes changed.")
            }
        }
        ProjectCommand::Rollout { .. } => {
            Err(invalid("rollout command did not reach its dispatcher"))
        }
        ProjectCommand::Archive(ArchiveCommand::Bundle {
            snapshot,
            into,
            compact,
            raw,
            byte_budget,
            object_budget,
        }) => {
            let admission = project_archive_admission(*byte_budget, *object_budget);
            if *raw || *compact {
                let receipt = project
                    .write_snapshot_bundle_with_admission(snapshot, into, *compact, admission)?;
                return print_exchange(cli, &mut out, &receipt);
            }
            let proof = project.write_snapshot_backup_automatically(snapshot, into, admission)?;
            print_automatic_backup(cli, &mut out, &proof)
        }
        ProjectCommand::Archive(ArchiveCommand::BundleDeltaLive {
            base,
            primary,
            refs,
            into,
            admission,
        }) => {
            let receipt =
                project.write_selected_ref_delta(primary, refs, base, into, (*admission).into())?;
            print_delta(cli, &mut out, &receipt)
        }
        ProjectCommand::Archive(ArchiveCommand::BundleRefs {
            primary,
            refs,
            into,
            compact,
            raw,
            byte_budget,
            object_budget,
        }) => {
            let admission = project_archive_admission(*byte_budget, *object_budget);
            if *raw || *compact {
                let receipt = project.write_selected_ref_bundle_with_admission(
                    primary, refs, into, *compact, admission,
                )?;
                return print_exchange(cli, &mut out, &receipt);
            }
            let proof = project.write_ref_backup_automatically(primary, refs, into, admission)?;
            print_automatic_backup(cli, &mut out, &proof)
        }
        ProjectCommand::Show => {
            let active = project.manifest()?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"project":project.info(),
                "manifest_id":active.id.to_string(),"manifest":active.manifest,"components":project.components()?})
                )
            } else {
                writeln!(
                    out,
                    "Project {} ({})",
                    active.manifest.name,
                    project.info().id
                )?;
                writeln!(out, "Manifest {}", active.id)?;
                components(&mut out, &project.components()?)
            }
        }
        ProjectCommand::Status
        | ProjectCommand::Component {
            command: ComponentCommand::List,
        } => {
            let result = project.components()?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"components":result}))
            } else {
                components(&mut out, &result)
            }
        }
        ProjectCommand::Manifest => {
            let current = project.manifest()?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"manifest_id":current.id.to_string(),"manifest":current.manifest})
                )
            } else {
                write!(out, "{}", current.manifest.canonical_toml()?)
            }
        }
        ProjectCommand::Apply { input, expect } => {
            let raw = ravel::io::read_bounded(File::open(input)?, 1 << 20)?;
            let text = std::str::from_utf8(&raw).map_err(io::Error::other)?;
            let desired = Manifest::parse(text)?;
            let next = project.apply_manifest(*expect, desired)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"manifest_id":next.id.to_string()})
                )
            } else {
                writeln!(out, "Manifest {}", next.id)
            }
        }
        ProjectCommand::Workspace { command } => {
            crate::cli_workspace::run(cli, &project, command, &mut out)
        }
        ProjectCommand::Smartlog { source, limit } => {
            crate::cli_workspace::smartlog(cli, &project, &mut out, source, *limit)
        }
        ProjectCommand::ChangeSet { command } => {
            crate::cli_change_set::run(cli, &project, command, &mut out)
        }
        ProjectCommand::Snapshot { command } => {
            crate::cli_snapshot::run(cli, &project, command, &mut out)
        }
        ProjectCommand::Component { command } => {
            let (component, action) = match command {
                ComponentCommand::Add {
                    name,
                    repo,
                    mount,
                    role,
                    requires,
                } => (
                    Some(project.add_component(
                        &repository_at(repo)?,
                        ComponentSpec {
                            name: name.clone(),
                            mount: mount.clone(),
                            role: role.clone(),
                            requires: requires.clone(),
                        },
                    )?),
                    "added",
                ),
                ComponentCommand::Remove { name } => {
                    (Some(project.remove_component(name)?), "removed")
                }
                ComponentCommand::Bind { name, repo } => {
                    project.bind_component(name, &repository_at(repo)?)?;
                    (None, "bound")
                }
                ComponentCommand::List => {
                    return Err(invalid("component list is handled separately"));
                }
            };
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"action":action,"component":component})
                )
            } else if let Some(c) = component {
                writeln!(out, "{action} component {} ({})", c.name, c.id)
            } else {
                writeln!(out, "{action} component")
            }
        }
    }
}

fn show_delivery(
    cli: &crate::Cli,
    at: &Path,
    args: &ProjectDeliveryArgs,
    out: &mut impl Write,
) -> io::Result<()> {
    let root = Roots::discover_project(at)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
    let project = Project::open_read_only(&root)?;
    let anchor = match &args.anchor {
        Some(anchor) => anchor.clone(),
        None => SnapshotSelector::Ref(
            args.references
                .first()
                .cloned()
                .ok_or_else(|| invalid("delivery needs a published reference"))?,
        ),
    };
    let proof = project.delivery_evidence(&ravel::project_history::DeliveryQuery {
        component: &args.component,
        commit: args.commit,
        anchor: &anchor,
        references: &args.references,
        carries: args.carries,
        retained: args.retained,
        pending_before: args.pending_before,
        rollout_after: args.rollout_after,
        scan: args.scan,
        limit: args.limit,
    })?;
    if cli.json {
        return writeln!(out, "{}", json!({"schema":1,"delivery":proof}));
    }
    writeln!(
        out,
        "Commit {} in {} (repository {}).",
        proof.commit, args.component, proof.repository
    )?;
    for row in &proof.published_refs {
        writeln!(
            out,
            "  {}: Snapshot {}, {}",
            row.reference.as_str(),
            row.snapshot,
            row.relation.replace('_', " ")
        )?;
        if let Some(change) = &row.change {
            writeln!(out, "    Exact change presence: {:?}.", change.presence)?;
        }
    }
    for row in &proof.exact_snapshot_evidence {
        for run in &row.runs {
            writeln!(
                out,
                "  Snapshot {}: Run {} ({}; full coverage: {}).",
                row.snapshot, run.id, run.state, run.full_coverage
            )?;
        }
        if row.more_runs {
            writeln!(
                out,
                "    Additional Runs exist; inspect this exact Snapshot separately."
            )?;
        }
    }
    for row in &proof.pending.matches {
        writeln!(
            out,
            "  Change Set {} ({:?}): not evidence of publication.",
            row.name, row.phase
        )?;
    }
    for row in &proof.rollouts.matches {
        let role = if row.generation.recorded_serving {
            "recorded serving"
        } else if row.generation.desired {
            "desired"
        } else {
            "retained"
        };
        writeln!(
            out,
            "  Rollout {} {}: {} of Snapshot {}.",
            row.generation.rollout, row.generation.id, role, row.snapshot
        )?;
    }
    for row in &proof.observed_rollouts {
        writeln!(
            out,
            "    {}: local supervisor {:?}; matching recorded serving: {}.",
            row.rollout, row.presence, row.matching_recorded_serving
        )?;
    }
    if let Some(next) = proof.pending.next_before {
        writeln!(out, "More Change Sets: --pending-before {next}.")?;
    }
    if let Some(next) = proof.rollouts.next {
        writeln!(out, "More rollout history: --rollout-after {next}.")?;
    }
    if !args.carries {
        writeln!(
            out,
            "Ancestry is not proof the change still applies; use --carries to check exact copies and reverts."
        )?;
    }
    writeln!(
        out,
        "Run and rollout records are not a live HTTP health check."
    )
}

pub(super) fn project_at(at: &Path) -> io::Result<Project> {
    let root = Roots::discover_project(at)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
    Project::open(&root)
}

fn repository_at(at: &Path) -> io::Result<Repository> {
    let root = Roots::discover_repository(at)?.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no repository at component path")
    })?;
    Repository::open(&root)
}

fn components(out: &mut impl Write, rows: &[ComponentStatus]) -> io::Result<()> {
    for row in rows {
        writeln!(
            out,
            "{} @ {} ({:?})",
            row.component.name, row.component.mount, row.state
        )?;
        if let Some(reason) = &row.detail {
            writeln!(out, "  {}", reason.escape_debug())?;
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn print_delta(
    cli: &crate::Cli,
    out: &mut impl Write,
    receipt: &ravel::project_exchange::delta::DeltaReceipt,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"delta":receipt}))
    } else {
        writeln!(
            out,
            "Project {}: {} reused spans, {} target bytes ({}).",
            receipt.project, receipt.reused_segments, receipt.target_bytes, receipt.target_digest
        )
    }
}

fn print_automatic_backup(
    cli: &crate::Cli,
    out: &mut impl Write,
    proof: &ravel::project_exchange::family_frames::AutomaticProjectBackup,
) -> io::Result<()> {
    if cli.json {
        // Keep creation, verification and restore receipts directly comparable.
        // Physical encoding is queried independently with inspect-bundle.
        print_exchange(cli, out, &proof.exchange)
    } else {
        use ravel::project_exchange::family_frames::ProjectBackupEncoding::*;
        let label = match proof.representation {
            Raw => "raw",
            Compact => "single-frame compact",
            FamilyFramed => "indexed family frames",
        };
        print_exchange(cli, out, &proof.exchange)?;
        writeln!(out, "Stored {} bytes as {label}.", proof.encoded_bytes)
    }
}

fn print_exchange(
    cli: &crate::Cli,
    out: &mut impl Write,
    r: &ravel::project_exchange::ProjectExchangeReceipt,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema": 1, "exchange": r}))
    } else if let Some(primary) = &r.primary_ref {
        writeln!(
            out,
            "{} refs (primary {} at {}): {} Snapshots, {} repositories, {} objects",
            r.refs.len(),
            primary,
            r.snapshot,
            r.snapshots,
            r.repositories,
            r.objects
        )
    } else {
        writeln!(
            out,
            "{}: {} Snapshots, {} repositories, {} objects",
            r.snapshot, r.snapshots, r.repositories, r.objects
        )
    }
}
