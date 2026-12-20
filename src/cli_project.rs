use clap::Subcommand;
use ravel::{
    context::Roots,
    object::ObjectId,
    project::{ComponentSpec, ComponentStatus, Project},
    project_manifest::Manifest,
    repository::Repository,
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

#[cfg(unix)]
impl From<ProbeProvider> for ravel::project_bisect::BisectProvider {
    fn from(provider: ProbeProvider) -> Self {
        match provider {
            ProbeProvider::TrustedHost => Self::TrustedHost,
            ProbeProvider::Docker => Self::Docker,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum ProjectCommand {
    /// Initialize a Project without converting any repository.
    Init { name: String },
    /// Show identity, manifest version, and component bindings.
    Show,
    /// Diagnose missing and mismatched local component bindings.
    Status,
    /// Emit the portable Project manifest.
    Manifest,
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
    Bisect {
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
    },
    /// Test controlled combinations of published component pins in an independent ledger.
    #[cfg(unix)]
    BisectComposition {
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
        #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u8).range(1..=32))]
        budget: u8,
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=2))]
        repeats: u8,
        /// New independent directory for the plan, report, and all experimental Runs.
        #[arg(long)]
        into: PathBuf,
    },
    /// Follow exact artifact content backwards through recorded Project evidence.
    ArtifactLineage {
        id: ObjectId,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Also consider inactive retained rollout generations, within a bounded scan.
        #[arg(long)]
        history: bool,
    },
    /// Verify a static release archive offline and optionally restore only its native source.
    VerifyReleaseArchive {
        archive: PathBuf,
        #[arg(long)]
        expect: Option<ObjectId>,
        #[arg(long)]
        restore_project: Option<PathBuf>,
    },
    /// Build and serve a private preview of an exact prepared proposal.
    #[cfg(unix)]
    PreviewProposal {
        operation: uuid::Uuid,
        #[arg(long)]
        pipeline: ravel::path::RepoPath,
        #[arg(long)]
        component: String,
        #[arg(long)]
        task: String,
        #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
        trusted_host: bool,
        #[arg(long)]
        docker: bool,
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[arg(long)]
        requests: Option<usize>,
        /// Keep the non-authoritative preview ledger in a new independent directory.
        #[arg(long)]
        evidence: Option<PathBuf>,
    },
    /// Verify one published Snapshot ancestry, its bindings and exact native retention.
    Doctor {
        snapshot: Option<ravel::snapshots::SnapshotSelector>,
        /// Check every published ref and deduplicate its shared ancestry.
        #[arg(long, conflicts_with = "snapshot")]
        all_refs: bool,
        #[arg(long)]
        deep: bool,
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
    },
    /// Verify one full Run and show a coherent multi-service release plan without deploying.
    ReleasePlan {
        input: PathBuf,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
    },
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
        command: RolloutCommand,
    },
    /// Export a published Snapshot and its complete portable ancestor closure.
    Bundle {
        #[arg(default_value = "main")]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        into: PathBuf,
        /// Wrap the exact portable Snapshot archive in a bounded Zstd frame.
        #[arg(long)]
        compact: bool,
    },
    /// Export every published ref and its deduplicated ancestor closure.
    BundleRefs {
        #[arg(long, default_value = "main")]
        primary: ravel::refs::BranchName,
        #[arg(long)]
        into: PathBuf,
        /// Wrap the exact named-ref archive in a bounded Zstd frame.
        #[arg(long)]
        compact: bool,
    },
    /// Deep-check a multi-ref Project archive or thin increment in disposable scratch.
    VerifyBundleRefs {
        input: PathBuf,
        /// When INPUT is a thin increment, supply its exact base backup.
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long)]
        scratch: Option<PathBuf>,
    },
    /// Restore every published ref from a multi-ref backup into a new directory.
    RestoreRefs {
        input: PathBuf,
        /// When INPUT is a thin increment, supply its exact base backup.
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long)]
        into: PathBuf,
    },
    /// Write a compact increment from two exact multi-ref Project backup files.
    BundleDelta {
        base: PathBuf,
        target: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    /// Export a thin increment directly from this Project's published refs.
    BundleDeltaLive {
        base: PathBuf,
        #[arg(long, default_value = "main")]
        primary: ravel::refs::BranchName,
        #[arg(long)]
        into: PathBuf,
    },
    /// Reconstruct an exact full backup file from its base and increment.
    ExpandBundle {
        base: PathBuf,
        delta: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    /// Deep-check a portable Project archive without keeping a restored workspace.
    VerifyBundle {
        input: PathBuf,
        #[arg(long)]
        scratch: Option<PathBuf>,
    },
    /// Verify a Project bundle and restore it into a new directory.
    Restore {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[arg(long, default_value = "main")]
        reference: ravel::refs::BranchName,
    },
    /// Manage Project-local membership and machine bindings.
    Component {
        #[command(subcommand)]
        command: ComponentCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum RolloutCommand {
    Init {
        name: String,
        #[arg(long)]
        port: u16,
    },
    /// Register a coherent local OCI Project rollout on a loopback port.
    #[cfg(all(feature = "backend", unix))]
    InitBackend {
        name: String,
        #[arg(long)]
        port: u16,
    },
    Status {
        name: String,
    },
    /// Archive an exact static generation's native source, pipeline and verified outputs.
    ExportGeneration {
        name: String,
        #[arg(long)]
        generation: uuid::Uuid,
        #[arg(long)]
        into: PathBuf,
    },
    /// Explain the exact source pins and task outputs of recorded generations.
    Trace {
        name: String,
        #[arg(long)]
        generation: Option<uuid::Uuid>,
        /// Read and verify retained artifact payload bytes.
        #[arg(long)]
        deep: bool,
    },
    /// Recheck the exact failed desired generation without creating another generation.
    Retry {
        name: String,
        #[arg(long)]
        expect: uuid::Uuid,
    },
    Promote {
        name: String,
        input: PathBuf,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        expect: Option<uuid::Uuid>,
    },
    /// Promote the newest full success for one exact Snapshot and explicitly selected pipeline.
    PromoteLatest {
        name: String,
        input: PathBuf,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        pipeline: ObjectId,
        #[arg(long)]
        expect: Option<uuid::Uuid>,
    },
    /// Follow one published Project ref and exact pipeline while the supervisor is running.
    Follow {
        name: String,
        input: PathBuf,
        #[arg(long = "ref", default_value = "main")]
        reference: ravel::refs::BranchName,
        #[arg(long)]
        pipeline: ObjectId,
        #[arg(long)]
        expect: Option<uuid::Uuid>,
    },
    FollowStatus {
        name: String,
    },
    /// Stop automatic promotion without changing the desired or serving generation.
    Unfollow {
        name: String,
    },
    /// Promote only after verifying the exact release against an explicit key or local trust policy.
    #[cfg(feature = "signing")]
    PromoteSigned {
        name: String,
        input: PathBuf,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        expect: Option<uuid::Uuid>,
        #[command(flatten)]
        verifier: crate::cli_signature::VerifierArgs,
    },
    Rollback {
        name: String,
        #[arg(long)]
        expect: uuid::Uuid,
        #[arg(long)]
        to: uuid::Uuid,
    },
    Serve {
        name: String,
        #[arg(long)]
        requests: Option<usize>,
    },
    /// Run a followed rollout and its exact trusted CI watch together.
    #[cfg(unix)]
    Supervise {
        name: String,
        path: ravel::path::RepoPath,
        #[arg(long)]
        component: String,
        #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
        trusted_host: bool,
        #[arg(long)]
        docker: bool,
        /// Use the configured digest-pinned OCI backend; never auto-detect trusted execution.
        #[cfg(feature = "backend")]
        #[arg(long)]
        trusted_docker_backend: bool,
        /// Stop after this many HTTP requests and drain the current Run.
        #[arg(long)]
        requests: Option<usize>,
    },
    /// Run all backends together behind one loopback listener.
    #[cfg(all(feature = "backend", unix))]
    ServeBackend {
        name: String,
        #[arg(long)]
        trusted_docker: bool,
        #[arg(long)]
        requests: Option<usize>,
    },
}

#[derive(Subcommand)]
pub(super) enum ComponentCommand {
    List,
    Add {
        name: String,
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        mount: String,
        #[arg(long, default_value = "source")]
        role: String,
        #[arg(long)]
        requires: Vec<String>,
    },
    Remove {
        name: String,
    },
    Bind {
        name: String,
        #[arg(long)]
        repo: PathBuf,
    },
}

pub(super) fn run(cli: &crate::Cli, command: &ProjectCommand) -> io::Result<()> {
    let at = cli
        .at
        .clone()
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let mut out = io::stdout().lock();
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
    if let ProjectCommand::Restore {
        input,
        into,
        reference,
    } = command
    {
        let receipt = ravel::project_exchange::restore_snapshot_bundle(input, into, reference)?;
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::VerifyBundle { input, scratch } = command {
        let receipt = ravel::backup_verify::verify_project_archive(input, scratch.as_deref())?;
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::RestoreRefs { input, base, into } = command {
        let receipt = match base {
            Some(base) => ravel::project_exchange::restore_ref_delta(base, input, into)?,
            None => ravel::project_exchange::restore_ref_bundle(input, into)?,
        };
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::VerifyBundleRefs {
        input,
        base,
        scratch,
    } = command
    {
        let receipt = match base {
            Some(base) => {
                ravel::backup_verify::verify_project_ref_delta(base, input, scratch.as_deref())?
            }
            None => ravel::backup_verify::verify_project_ref_archive(input, scratch.as_deref())?,
        };
        return print_exchange(cli, &mut out, &receipt);
    }
    if let ProjectCommand::ChangeSet {
        command:
            crate::cli_change_set::ChangeSetCommand::ReadReview {
                input,
                scratch,
                patch,
            },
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
    if let ProjectCommand::ChangeSet { command } = command {
        if let Some(result) = crate::cli_change_set::transport(cli, &mut out, command) {
            return result;
        }
    }
    use ravel::project_exchange::delta;
    let delta_receipt = match command {
        ProjectCommand::BundleDelta { base, target, into } => {
            Some(delta::create(base, target, into)?)
        }
        ProjectCommand::ExpandBundle { base, delta, into } => {
            Some(delta::expand(base, delta, into)?)
        }
        _ => None,
    };
    if let Some(receipt) = delta_receipt {
        return print_delta(cli, &mut out, &receipt);
    }
    if let ProjectCommand::Rollout {
        command:
            RolloutCommand::Trace {
                name,
                generation,
                deep,
            },
    } = command
    {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let trace = Project::open_read_only(&root)?.rollout_trace(name, *generation, *deep)?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"trace":trace}));
        }
        print_rollout(cli, &mut out, &trace.rollout)?;
        if let Some(tip) = &trace.observed_follow_tip {
            writeln!(out, "Observed followed Snapshot: {tip}")?;
        }
        for row in trace.generations {
            writeln!(
                out,
                "{}: Snapshot {} / Run {}",
                row.id, row.snapshot, row.run
            )?;
            for pin in row.pins {
                writeln!(out, "  {} at {}: {}", pin.name, pin.mount, pin.commit)?;
            }
            for service in row.services {
                writeln!(
                    out,
                    "  {}: {} attempt {} → {} ({:?})",
                    service.name, service.task, service.attempt, service.artifact, service.payload
                )?;
            }
        }
        return Ok(());
    }
    if let ProjectCommand::VerifyReleaseArchive {
        archive,
        expect,
        restore_project,
    } = command
    {
        let receipt = ravel::release_archive::verify_static_generation_archive(
            archive,
            *expect,
            restore_project.as_deref(),
        )?;
        return print_release_archive(cli, &mut out, &receipt);
    }
    if let ProjectCommand::ArtifactLineage { id, limit, history } = command {
        let root = Roots::discover_project(&at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let trace = Project::open_read_only(&root)?.artifact_lineage(*id, *limit, *history)?;
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"artifact_lineage":trace}));
        }
        writeln!(out, "Artifact {}: {} files", trace.artifact, trace.files)?;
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
        if trace.more_run_links || trace.more_generation_rows {
            writeln!(out, "More links may exist outside the reported bounds.")?;
        }
        return Ok(());
    }
    let project = project_at(&at)?;
    match command {
        ProjectCommand::Init { .. }
        | ProjectCommand::Restore { .. }
        | ProjectCommand::BundleDelta { .. }
        | ProjectCommand::ExpandBundle { .. }
        | ProjectCommand::RestoreRefs { .. }
        | ProjectCommand::VerifyBundleRefs { .. }
        | ProjectCommand::VerifyBundle { .. }
        | ProjectCommand::VerifyReleaseArchive { .. }
        | ProjectCommand::ArtifactLineage { .. } => Err(invalid("expected an existing Project")),
        #[cfg(unix)]
        ProjectCommand::BisectComposition {
            good,
            bad,
            task,
            runs,
            pipeline,
            component,
            provider,
            budget,
            repeats,
            into,
        } => {
            let report =
                project.bisect_composition(ravel::project_bisect::CompositionExperiment {
                    good,
                    bad,
                    task,
                    anchors: runs,
                    path: pipeline,
                    component,
                    provider: (*provider).into(),
                    budget: *budget,
                    repeats: *repeats,
                    into,
                })?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"composition":report}))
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
                for failure in report.minimal_observed_failures {
                    writeln!(
                        out,
                        "Observed minimal failing combination: {}",
                        failure.join(", ")
                    )?;
                }
                writeln!(
                    out,
                    "Experimental evidence: {} (no published refs changed).",
                    into.display()
                )
            }
        }
        #[cfg(unix)]
        ProjectCommand::PreviewProposal {
            operation,
            pipeline,
            component,
            task,
            trusted_host: _,
            docker,
            port,
            requests,
            evidence,
        } => {
            drop(out);
            project.preview_proposal(
                ravel::project_preview::ProposalPreview {
                    operation: *operation,
                    path: pipeline,
                    component,
                    task,
                    docker: *docker,
                    port: *port,
                    requests: *requests,
                    evidence: evidence.as_deref(),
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
        ProjectCommand::Bisect {
            good,
            bad,
            task,
            runs,
            probe,
            pipeline,
            component,
            probe_budget,
        } => {
            let (report, fresh) = if let Some(provider) = probe {
                #[cfg(unix)]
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
                #[cfg(not(unix))]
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
        ProjectCommand::Doctor {
            snapshot,
            storage: true,
            ..
        } => {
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
        ProjectCommand::Doctor {
            runtime: true,
            artifact_storage,
            artifact_deep,
            ..
        } => crate::runtime_doctor(
            cli,
            &project.info().root,
            true,
            artifact_storage.then_some(*artifact_deep),
        ),
        ProjectCommand::Doctor {
            all_refs: true,
            deep,
            ..
        } => {
            let report = project.verify_published_refs(*deep)?;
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
        ProjectCommand::Doctor { snapshot, deep, .. } => {
            let default = "main".parse()?;
            let report = project.verify_snapshot(snapshot.as_ref().unwrap_or(&default), *deep)?;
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
        ProjectCommand::ReleasePlan {
            input,
            snapshot,
            run,
        } => {
            let bytes = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
            let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
            let spec = ravel::project_release::ReleaseSpec::parse(text)?;
            let plan = project.release_plan(snapshot, *run, &spec)?;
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
        ProjectCommand::Rollout { command } => match command {
            RolloutCommand::Init { name, port } => {
                let status = project.rollout_init(name, *port)?;
                print_rollout(cli, &mut out, &status)
            }
            #[cfg(all(feature = "backend", unix))]
            RolloutCommand::InitBackend { name, port } => {
                let status = project.rollout_init_backend(name, *port)?;
                print_rollout(cli, &mut out, &status)
            }
            RolloutCommand::Status { name } => {
                let status = project.rollout_status(name)?;
                print_rollout(cli, &mut out, &status)
            }
            RolloutCommand::ExportGeneration {
                name,
                generation,
                into,
            } => {
                let receipt = project.export_static_generation(name, *generation, into)?;
                print_release_archive(cli, &mut out, &receipt)
            }
            RolloutCommand::Trace { .. } => unreachable!("read-only trace handled above"),
            RolloutCommand::Retry { name, expect } => {
                let status = project.rollout_retry(name, *expect)?;
                print_rollout(cli, &mut out, &status)
            }
            RolloutCommand::Promote {
                name,
                input,
                snapshot,
                run,
                expect,
            } => {
                let bytes = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
                let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
                let spec = ravel::project_release::ReleaseSpec::parse(text)?;
                let generation = project.rollout_promote(name, *expect, snapshot, *run, &spec)?;
                print_generation(cli, &mut out, &generation)
            }
            RolloutCommand::PromoteLatest {
                name,
                input,
                snapshot,
                pipeline,
                expect,
            } => {
                let raw = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
                let spec = ravel::project_release::ReleaseSpec::parse(
                    std::str::from_utf8(&raw).map_err(io::Error::other)?,
                )?;
                let (generation, run) =
                    project.rollout_promote_latest(name, *expect, snapshot, *pipeline, &spec)?;
                if cli.json {
                    writeln!(
                        out,
                        "{}",
                        json!({"schema":1,"generation":generation,"run":run})
                    )
                } else {
                    print_generation(cli, &mut out, &generation)?;
                    writeln!(out, "Verified full Run {run}")
                }
            }
            RolloutCommand::Follow {
                name,
                input,
                reference,
                pipeline,
                expect,
            } => {
                let raw = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
                let source = std::str::from_utf8(&raw).map_err(io::Error::other)?;
                let configured =
                    project.follow_rollout(name, reference, *pipeline, source, *expect)?;
                print_project_follow(cli, &mut out, Some(configured))
            }
            RolloutCommand::FollowStatus { name } => {
                print_project_follow(cli, &mut out, project.rollout_follow_status(name)?)
            }
            RolloutCommand::Unfollow { name } => {
                let removed = project.unfollow_rollout(name)?;
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"removed":removed}))
                } else if removed {
                    writeln!(
                        out,
                        "Stopped following; desired generation was not changed."
                    )
                } else {
                    writeln!(out, "No Project rollout follow rule.")
                }
            }
            #[cfg(feature = "signing")]
            RolloutCommand::PromoteSigned {
                name,
                input,
                snapshot,
                run,
                expect,
                verifier,
            } => {
                let bytes = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
                let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
                let spec = ravel::project_release::ReleaseSpec::parse(text)?;
                let verified = verifier.verify_release(&project, snapshot, *run, &spec)?;
                let generation = project.rollout_promote_verified(name, *expect, verified)?;
                print_generation(cli, &mut out, &generation)
            }
            RolloutCommand::Rollback { name, expect, to } => {
                let generation = project.rollout_rollback(name, *expect, *to)?;
                print_generation(cli, &mut out, &generation)
            }
            #[cfg(unix)]
            RolloutCommand::Supervise {
                name,
                path,
                component,
                trusted_host: _,
                docker,
                #[cfg(feature = "backend")]
                trusted_docker_backend,
                requests,
            } => {
                drop(out);
                let spec = ravel::project_session::ProjectSession {
                    rollout: name,
                    pipeline_path: path.clone(),
                    component: component.clone(),
                    docker: *docker,
                    requests: *requests,
                };
                let emit = |event| print_project_session(cli, event);
                #[cfg(feature = "backend")]
                if *trusted_docker_backend {
                    return project.supervise_backend_project(spec, emit);
                }
                project.supervise_static_project(spec, emit)
            }
            RolloutCommand::Serve { name, requests } => {
                drop(out);
                project.rollout_serve(name, *requests)
            }
            #[cfg(all(feature = "backend", unix))]
            RolloutCommand::ServeBackend {
                name,
                trusted_docker,
                requests,
            } => {
                if !trusted_docker {
                    return Err(invalid(
                        "Project backend execution requires explicit --trusted-docker",
                    ));
                }
                drop(out);
                project.serve_backend_rollout(name, *requests)
            }
        },
        ProjectCommand::Bundle {
            snapshot,
            into,
            compact,
        } => {
            let receipt = if *compact {
                project.write_snapshot_bundle_compact(snapshot, into)?
            } else {
                project.write_snapshot_bundle(snapshot, into)?
            };
            print_exchange(cli, &mut out, &receipt)
        }
        ProjectCommand::BundleDeltaLive {
            base,
            primary,
            into,
        } => {
            let receipt = project.write_ref_delta(primary, base, into)?;
            print_delta(cli, &mut out, &receipt)
        }
        ProjectCommand::BundleRefs {
            primary,
            into,
            compact,
        } => {
            let receipt = if *compact {
                project.write_ref_bundle_compact(primary, into)?
            } else {
                project.write_ref_bundle(primary, into)?
            };
            print_exchange(cli, &mut out, &receipt)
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

#[cfg(unix)]
fn print_project_session(
    cli: &crate::Cli,
    event: ravel::project_session::SessionEvent,
) -> io::Result<()> {
    use ravel::project_session::SessionEvent;
    use ravel::project_watch::WatchEvent;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"session":event}))?;
    } else {
        match event {
            SessionEvent::Watch { event } => match *event {
                WatchEvent::Observed { receipt, .. } => {
                    writeln!(out, "Run {}: {}", receipt.id, receipt.state)?
                }
                WatchEvent::Recovered { receipt } => {
                    writeln!(out, "Recovered Run {}.", receipt.id)?
                }
                WatchEvent::Blocked { snapshot, reason } => {
                    writeln!(out, "Blocked Snapshot {snapshot}: {reason}")?
                }
                WatchEvent::Waiting => writeln!(out, "Waiting for the followed Project ref.")?,
            },
            SessionEvent::WatchStopped { reason } => writeln!(
                out,
                "CI watch stopped: {}. Serving remains independent.",
                reason.escape_debug()
            )?,
        }
    }
    out.flush()
}

fn print_release_archive(
    cli: &crate::Cli,
    out: &mut impl Write,
    receipt: &ravel::release_archive::ReleaseArchiveReceipt,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1, "release_archive":receipt}))
    } else {
        writeln!(
            out,
            "Release archive {}: Snapshot {}, {} verified artifact files.",
            receipt.id, receipt.snapshot, receipt.files
        )
    }
}

fn print_rollout(
    cli: &crate::Cli,
    out: &mut impl Write,
    state: &ravel::project_rollout::ProjectRolloutStatus,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"rollout":state}))
    } else {
        writeln!(
            out,
            "{} ({}) on 127.0.0.1:{}: desired {:?}, serving {:?}",
            state.name,
            if state.backend { "backend" } else { "static" },
            state.port,
            state.desired,
            state.serving
        )?;
        if let Some(problem) = &state.problem {
            writeln!(out, "Candidate not activated: {}", problem.escape_debug())?;
        }
        Ok(())
    }
}

fn print_project_follow(
    cli: &crate::Cli,
    out: &mut impl Write,
    follow: Option<ravel::project_follow::ProjectRolloutFollow>,
) -> io::Result<()> {
    if cli.json {
        return writeln!(out, "{}", json!({"schema":1,"follow":follow}));
    }
    let Some(follow) = follow else {
        return writeln!(out, "No Project rollout follow rule.");
    };
    let state = if follow.paused {
        "paused after an explicit desired-generation change"
    } else {
        "armed"
    };
    writeln!(
        out,
        "{} using pipeline {} ({state})",
        follow.reference, follow.pipeline
    )?;
    if let Some(problem) = follow.problem {
        writeln!(out, "Candidate not promoted: {}", problem.escape_debug())?;
    }
    Ok(())
}

fn print_generation(
    cli: &crate::Cli,
    out: &mut impl Write,
    generation: &ravel::project_rollout::ProjectGeneration,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"generation":generation}))
    } else {
        writeln!(
            out,
            "Desired generation {} from {}",
            generation.id, generation.release
        )
    }
}
