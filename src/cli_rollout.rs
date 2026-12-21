//! The foreground, archival and read-only Project rollout CLI.
use clap::Subcommand;
use ravel::{context::Roots, object::ObjectId, project::Project};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(super) enum RolloutCommand {
    #[command(flatten)]
    Read(RolloutRead),
    #[command(flatten)]
    Write(RolloutWrite),
}

// Separate debug Clap-builder frames without introducing a CLI nesting level.
#[derive(Subcommand)]
pub(super) enum RolloutRead {
    /// Explain the exact source pins and task outputs of recorded generations.
    Trace {
        name: String,
        #[arg(long)]
        generation: Option<uuid::Uuid>,
        /// Read and verify retained artifact payload bytes.
        #[arg(long)]
        deep: bool,
    },
    /// Find recorded deployments containing one exact independent repository Commit.
    TracePin {
        #[arg(long)]
        repository: uuid::Uuid,
        #[arg(long)]
        commit: ObjectId,
        /// Match if an exact component pin contains this native Commit in its history.
        #[arg(long)]
        contains: bool,
        /// Also match exact copies of the Commit's change (cherry-picks,
        /// squashes) not reverted afterwards, by patch identity.
        #[arg(long, conflicts_with = "contains")]
        carries: bool,
        /// Also inspect inactive retained generations.
        #[arg(long)]
        retained: bool,
        /// Continue after the generation ID returned by the preceding page.
        #[arg(long)]
        after: Option<uuid::Uuid>,
        /// Maximum generation records to inspect on this page.
        #[arg(long, default_value_t = 128)]
        scan: usize,
        /// Maximum matches to return on this page.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Find recorded generations containing every exact pin from a published Change Set.
    TraceChangeSet {
        change_set: String,
        #[arg(long)]
        retained: bool,
        #[arg(long)]
        after: Option<uuid::Uuid>,
        #[arg(long, default_value_t = 128)]
        scan: usize,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Page through recorded deployment generations that use an exact artifact ID.
    TraceArtifact {
        artifact: ObjectId,
        /// Include inactive retained generations.
        #[arg(long)]
        retained: bool,
        /// Continue after the generation ID returned by the preceding page.
        #[arg(long)]
        after: Option<uuid::Uuid>,
        /// Maximum generation records to inspect.
        #[arg(long, default_value_t = 128)]
        scan: usize,
        /// Maximum matching generations to return, with all matching services.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(clap::Args)]
pub(super) struct BackupArtifactsArgs {
    name: String,
    #[arg(long)]
    generation: uuid::Uuid,
    #[arg(long)]
    into: PathBuf,
    /// Aggregate distinct logical output bytes, default 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[derive(Subcommand)]
pub(super) enum RolloutWrite {
    Init {
        name: String,
        #[arg(long)]
        port: u16,
        /// Verify and serve each generation from disk within this logical byte budget.
        #[arg(long)]
        spool_budget: Option<u64>,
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
    /// Archive an exact generation's verified service outputs without copying source.
    BackupArtifacts(BackupArtifactsArgs),
    /// Archive an exact static generation's native source, pipeline and verified outputs.
    ExportGeneration {
        name: String,
        #[arg(long)]
        generation: uuid::Uuid,
        #[arg(long)]
        into: PathBuf,
        /// Explicit logical artifact bytes for this archive (independent of serving storage).
        #[arg(long)]
        artifact_budget: Option<u64>,
        /// Store each verified Blob once, separate from logical paths and modes.
        #[arg(long)]
        body_bank: bool,
        /// Always use compatibility compact source instead of considering family framing.
        #[arg(long)]
        compact_source: bool,
        #[command(flatten)]
        source_admission: crate::cli_project::ReleaseSourceAdmission,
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
        /// Stop serving after this many requests.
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
        /// Run tasks directly on this host. An explicit trust decision, not a sandbox.
        #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
        trusted_host: bool,
        /// Run each task in a Docker container instead of on the host.
        #[arg(long)]
        docker: bool,
        /// Use the configured digest-pinned OCI backend; never auto-detect trusted execution.
        #[cfg(feature = "backend")]
        #[arg(long)]
        trusted_docker_backend: bool,
        /// Stop after this many HTTP requests and drain the current Run.
        #[arg(long)]
        requests: Option<usize>,
        /// Drain on the first readable stdin byte or EOF; intended for a launcher-owned pipe.
        #[arg(long)]
        drain_on_stdin: bool,
    },
    /// Run all backends together behind one loopback listener.
    #[cfg(all(feature = "backend", unix))]
    ServeBackend {
        name: String,
        #[arg(long)]
        trusted_docker: bool,
        /// Stop the foreground listener after this many requests.
        #[arg(long)]
        requests: Option<usize>,
        /// On post-activation health failure, serve exactly this DESIRED:RECOVERY pair.
        #[arg(long)]
        health_fallback: Option<ravel::HealthFallback>,
        /// Keep one verified recovery generation ready while the exact desired generation is healthy.
        #[arg(long, requires = "health_fallback")]
        prewarm_recovery: bool,
    },
}

fn run_read(cli: &crate::Cli, at: &Path, command: &RolloutRead) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if let RolloutRead::Trace {
        name,
        generation,
        deep,
    } = command
    {
        let root = Roots::discover_project(at)?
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
    if let RolloutRead::TraceChangeSet {
        change_set,
        retained,
        after,
        scan,
        limit,
    } = command
    {
        let root = Roots::discover_project(at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let page = Project::open_read_only(&root)?.rollout_change_set_evidence(
            &ravel::project_history::RolloutChangeSetQuery {
                change_set,
                retained: *retained,
                after: *after,
                scan: *scan,
                limit: *limit,
            },
        )?;
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"rollout_change_set_evidence":page})
            );
        }
        writeln!(
            out,
            "{} exact-pin matches ({} inspected).",
            page.matches.len(),
            page.scanned
        )?;
        for row in page.matches {
            writeln!(
                out,
                "{} {}: Snapshot {} / Run {} ({})",
                row.generation.rollout,
                row.generation.id,
                row.snapshot,
                row.generation.run,
                if row.exact_publication {
                    "exact publication"
                } else {
                    "same selected pins"
                },
            )?;
        }
        if let Some(next) = page.next {
            writeln!(out, "Continue with --after {next}.")?;
        }
        return Ok(());
    }
    if let RolloutRead::TraceArtifact {
        artifact,
        retained,
        after,
        scan,
        limit,
    } = command
    {
        let root = Roots::discover_project(at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let page = Project::open_read_only(&root)?.rollout_artifact_evidence(
            &ravel::project_history::RolloutArtifactQuery {
                artifact: *artifact,
                retained: *retained,
                after: *after,
                scan: *scan,
                limit: *limit,
            },
        )?;
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"rollout_artifact_evidence":page})
            );
        }
        writeln!(
            out,
            "{} matching generations ({} inspected) for artifact {}",
            page.matches.len(),
            page.scanned,
            page.artifact
        )?;
        for row in page.matches {
            let g = row.generation;
            writeln!(
                out,
                "{} {}: Snapshot {} / Run {} (desired: {}, recorded serving: {})",
                g.rollout, g.id, row.snapshot, g.run, g.desired, g.recorded_serving
            )?;
            for service in g.services {
                writeln!(out, "  {} ← {}", service.name, service.task)?;
            }
        }
        if let Some(next) = page.next {
            writeln!(out, "Continue with --after {next}.")?;
        }
        return Ok(());
    }
    if let RolloutRead::TracePin {
        repository,
        commit,
        contains,
        carries,
        retained,
        after,
        scan,
        limit,
    } = command
    {
        let root = Roots::discover_project(at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        let project = Project::open_read_only(&root)?;
        let query = ravel::project_history::RolloutPinQuery {
            repository: *repository,
            commit: *commit,
            retained: *retained,
            after: *after,
            scan: *scan,
            limit: *limit,
        };
        let page = if *carries {
            project.rollout_carries_change_evidence(&query)?
        } else if *contains {
            project.rollout_contains_commit_evidence(&query)?
        } else {
            project.rollout_pin_evidence(&query)?
        };
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"rollout_pin_evidence":page}));
        }
        writeln!(
            out,
            "{} recorded matches ({} generations inspected)",
            page.matches.len(),
            page.scanned
        )?;
        for row in page.matches {
            let g = row.generation;
            let state = match (g.recorded_serving, g.desired) {
                (true, true) => "serving and desired",
                (true, false) => "serving",
                (false, true) => "desired",
                (false, false) => "retained",
            };
            writeln!(
                out,
                "{} {} ({state}): Snapshot {} / Run {}",
                g.rollout, g.id, row.snapshot, g.run
            )?;
        }
        if let Some(next) = page.next {
            writeln!(out, "Continue with --after {next}.")?;
        }
        return Ok(());
    }
    unreachable!()
}

pub(super) fn run(cli: &crate::Cli, at: &Path, command: &RolloutCommand) -> io::Result<()> {
    match command {
        RolloutCommand::Read(read) => run_read(cli, at, read),
        RolloutCommand::Write(write) => run_write(cli, at, write),
    }
}

fn run_write(cli: &crate::Cli, at: &Path, command: &RolloutWrite) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let project = if matches!(command, RolloutWrite::Status { .. }) {
        let root = Roots::discover_project(at)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel Project"))?;
        Project::open_read_only(&root)?
    } else {
        crate::cli_project::project_at(at)?
    };
    match command {
        RolloutWrite::Init {
            name,
            port,
            spool_budget,
        } => {
            let status = match spool_budget {
                Some(bytes) => project.rollout_init_spooled(name, *port, *bytes)?,
                None => project.rollout_init(name, *port)?,
            };
            print_rollout(cli, &mut out, &status)
        }
        #[cfg(all(feature = "backend", unix))]
        RolloutWrite::InitBackend { name, port } => {
            let status = project.rollout_init_backend(name, *port)?;
            print_rollout(cli, &mut out, &status)
        }
        RolloutWrite::Status { name } => {
            let (status, presence) = project.observe_rollout(name)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"schema":1,"rollout":status,"supervisor_presence":presence})
                )
            } else {
                print_rollout(cli, &mut out, &status)?;
                let state = serde_json::to_value(presence).map_err(io::Error::other)?;
                writeln!(
                    out,
                    "Local supervisor: {}",
                    state.as_str().unwrap_or("unknown").replace('_', " ")
                )
            }
        }
        RolloutWrite::BackupArtifacts(args) => {
            let receipt = project.backup_rollout_artifacts(
                &args.name,
                args.generation,
                &args.into,
                args.artifact_budget,
            )?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"schema":1,"rollout_artifact_backup":receipt})
                )
            } else {
                writeln!(
                    out,
                    "Backed up {} service outputs for generation {} as {}.",
                    receipt.names, args.generation, receipt.backup
                )
            }
        }
        RolloutWrite::ExportGeneration {
            name,
            generation,
            into,
            artifact_budget,
            body_bank,
            compact_source,
            source_admission,
        } => {
            let receipt = project.export_static_generation_profile(
                name,
                *generation,
                into,
                ravel::release_archive::ReleaseArchiveOptions {
                    artifact_budget: *artifact_budget,
                    body_bank: *body_bank,
                    compact_source: *compact_source,
                    source: (*source_admission).into(),
                },
            )?;
            print_release_archive(cli, &mut out, &receipt)
        }
        RolloutWrite::Retry { name, expect } => {
            let status = project.rollout_retry(name, *expect)?;
            print_rollout(cli, &mut out, &status)
        }
        RolloutWrite::Promote {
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
        RolloutWrite::PromoteLatest {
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
        RolloutWrite::Follow {
            name,
            input,
            reference,
            pipeline,
            expect,
        } => {
            let raw = ravel::io::read_bounded(File::open(input)?, 64 << 10)?;
            let source = std::str::from_utf8(&raw).map_err(io::Error::other)?;
            let configured = project.follow_rollout(name, reference, *pipeline, source, *expect)?;
            print_project_follow(cli, &mut out, Some(configured))
        }
        RolloutWrite::FollowStatus { name } => {
            print_project_follow(cli, &mut out, project.rollout_follow_status(name)?)
        }
        RolloutWrite::Unfollow { name } => {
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
        RolloutWrite::PromoteSigned {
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
        RolloutWrite::Rollback { name, expect, to } => {
            let generation = project.rollout_rollback(name, *expect, *to)?;
            print_generation(cli, &mut out, &generation)
        }
        #[cfg(unix)]
        RolloutWrite::Supervise {
            name,
            path,
            component,
            trusted_host: _,
            docker,
            #[cfg(feature = "backend")]
            trusted_docker_backend,
            requests,
            drain_on_stdin,
        } => {
            drop(out);
            let spec = ravel::project_session::ProjectSession {
                rollout: name,
                pipeline_path: path.clone(),
                component: component.clone(),
                docker: *docker,
                requests: *requests,
            };
            use std::os::fd::AsFd;
            let stdin = io::stdin();
            let input = drain_on_stdin.then(|| stdin.as_fd());
            let emit = |event| print_project_session(cli, event);
            #[cfg(feature = "backend")]
            if *trusted_docker_backend {
                return project.supervise_backend_project_with_input(spec, input, emit);
            }
            project.supervise_static_project_with_input(spec, input, emit)
        }
        RolloutWrite::Serve { name, requests } => {
            drop(out);
            project.rollout_serve(name, *requests)
        }
        #[cfg(all(feature = "backend", unix))]
        RolloutWrite::ServeBackend {
            name,
            trusted_docker,
            requests,
            health_fallback,
            prewarm_recovery,
        } => {
            if !trusted_docker {
                return Err(invalid(
                    "Project backend execution requires explicit --trusted-docker",
                ));
            }
            drop(out);
            match health_fallback {
                Some(pair) if *prewarm_recovery => {
                    project.serve_backend_rollout_with_warm_fallback(name, *requests, *pair)
                }
                Some(pair) => project.serve_backend_rollout_with_fallback(name, *requests, *pair),
                None => project.serve_backend_rollout(name, *requests),
            }
        }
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

pub(super) fn print_release_archive(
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
        if let Some(bytes) = state.spool_budget {
            writeln!(out, "Static disk budget per generation: {bytes} bytes")?;
        }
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

#[cfg(all(feature = "backend", unix))]
fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}
