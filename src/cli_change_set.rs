use clap::Subcommand;
use ravel::{
    change_sets::{ChangeSelection, ChangeSet},
    path::RepoPath,
    project::Project,
    refs::BranchName,
    snapshots::SnapshotSelector,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(clap::Args)]
pub(super) struct ExposureArgs {
    repository: uuid::Uuid,
    #[arg(long)]
    contains: ravel::object::ObjectId,
    /// Also report ancestry of this named fix, without inferring behavior.
    #[arg(long)]
    fix: Option<ravel::object::ObjectId>,
    #[arg(long)]
    before: Option<uuid::Uuid>,
    #[arg(long, default_value_t = 128)]
    scan: usize,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// Include exact copied and reverted fragments, not just ancestry.
    #[arg(long)]
    equivalent: bool,
}

#[derive(clap::Args)]
pub(super) struct OverlapArgs {
    #[arg(long, default_value = "main")]
    against: ravel::snapshots::SnapshotSelector,
    #[arg(long, default_value_t = 64)]
    scan: usize,
    #[arg(long, default_value_t = ravel::backport_status::DEFAULT_BACKPORT_BUDGET)]
    budget: usize,
}

#[derive(clap::Args)]
pub(super) struct PrepareRestackArgs {
    change_set: String,
    #[arg(long = "ref", default_value = "main")]
    reference: BranchName,
    #[arg(long)]
    expect: ravel::object::ObjectId,
    #[arg(long)]
    committer_name: Option<String>,
    #[arg(long)]
    committer_email: Option<String>,
    /// Resolve an exact conflict as COMPONENT:PATH=ours|theirs|base.
    #[arg(long)]
    resolve: Vec<String>,
}

#[derive(Subcommand)]
pub(super) enum ChangeSetCommand {
    /// Freeze exact Change revisions at a published Project Snapshot.
    Create {
        name: String,
        #[arg(long)]
        description: String,
        #[arg(long, default_value = "main")]
        base: SnapshotSelector,
        /// COMPONENT=CHANGE or COMPONENT=CHANGE@FULL_REVISION.
        #[arg(long, required = true)]
        select: Vec<String>,
    },
    /// Show one Change Set's frozen selections, base Snapshot and phase.
    Show { change_set: String },
    /// List recent Change Sets and their phases.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    #[command(flatten)]
    Queue(QueueCommand),
    /// Trace the exact Change Set candidate into recorded Runs and releases.
    Evidence {
        change_set: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Include retained generations, not just desired or recorded-serving ones.
        #[arg(long)]
        retained: bool,
    },
    /// Find pending Change Sets whose exact candidate would contain the named Commit.
    Exposure(ExposureArgs),
    /// Find copies already landed and exact duplicate pending changes.
    Overlap(OverlapArgs),
    /// Validate structure, source pins and object closure; does not run CI.
    Validate { change_set: String },
    /// Review the frozen file changes at their exact published Project mounts.
    Diff {
        change_set: String,
        /// Include bounded per-line edits in the review.
        #[arg(long)]
        patch: bool,
    },
    #[command(flatten)]
    Review(ReviewCommand),
    /// Explain task impact from the frozen Change Set without preparing it or running CI.
    Impact {
        change_set: String,
        pipeline: RepoPath,
        #[arg(long)]
        component: String,
    },
    /// Review detached restack conflicts across all selected components.
    RestackPlan {
        change_set: String,
        #[arg(long)]
        onto: SnapshotSelector,
    },
    /// Prepare, but do not publish, an exact coordinated restack proposal.
    PrepareRestack(PrepareRestackArgs),
    /// Read the persisted source and decisions of a restacked Snapshot intent.
    RestackStatus { operation: uuid::Uuid },
    /// Record an exact Change Set proposal without publishing it.
    Prepare {
        change_set: String,
        /// Project ref the proposal targets.
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
    },
    /// Publish the exact proposal under the destination ref's validation policy.
    Publish {
        change_set: String,
        /// Project ref to advance.
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
    },
    /// Abort the draft Change Set or an eligible unpublished proposal.
    Abort { change_set: String },
}

#[derive(Subcommand)]
pub(super) enum QueueCommand {
    /// Inspect exact ordered Change Set prefixes and cross-component dependencies.
    #[command(name = "queue-plan")]
    Plan {
        #[arg(long, default_value = "main")]
        base: SnapshotSelector,
        /// Change Set names in the intended order; repeat for every item.
        #[arg(long = "set", required = true)]
        sets: Vec<String>,
        /// Rehearse one compatible prefix in a fresh plain directory.
        #[arg(long, requires_all = ["through", "expect"])]
        into: Option<std::path::PathBuf>,
        #[arg(long, requires = "into")]
        through: Option<usize>,
        #[arg(long, requires = "into")]
        expect: Option<ravel::object::ObjectId>,
    },
    /// Execute one exact queue prefix in an independent, non-authoritative ledger.
    #[cfg(unix)]
    #[command(name = "queue-test")]
    Test {
        #[arg(long, default_value = "main")]
        base: SnapshotSelector,
        #[arg(long = "set", required = true)]
        sets: Vec<String>,
        #[arg(long)]
        through: usize,
        #[arg(long)]
        expect: ravel::object::ObjectId,
        #[arg(long)]
        pipeline: RepoPath,
        #[arg(long)]
        component: String,
        /// Run tasks directly on this host. An explicit trust decision, not a sandbox.
        #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
        trusted_host: bool,
        /// Run each task in a Docker container instead of on the host.
        #[arg(long)]
        docker: bool,
        #[arg(long)]
        evidence: std::path::PathBuf,
    },
    /// Find observed failing and passing Change Set groups without publishing or assuming monotonicity.
    #[cfg(unix)]
    #[command(name = "queue-triage")]
    Triage(QueueTriageArgs),
    /// Serve a verified, previously tested prefix without rerunning its tasks.
    #[cfg(unix)]
    #[command(name = "queue-preview")]
    Preview {
        #[arg(long, default_value = "main")]
        base: SnapshotSelector,
        #[arg(long = "set", required = true)]
        sets: Vec<String>,
        #[arg(long)]
        through: usize,
        #[arg(long)]
        expect: ravel::object::ObjectId,
        #[arg(long)]
        evidence: std::path::PathBuf,
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        task: String,
        #[arg(long, default_value_t = 32 << 20)]
        spool_budget: u64,
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Stop serving after this many requests.
        #[arg(long)]
        requests: Option<usize>,
        /// Stop admitting requests this many seconds after the preview is ready.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        serve_for: Option<u64>,
    },
    /// Prepare one reviewed queue prefix for ordinary fresh protected CI.
    #[command(name = "queue-prepare")]
    Prepare {
        #[arg(long, default_value = "main")]
        base: SnapshotSelector,
        #[arg(long = "set", required = true)]
        sets: Vec<String>,
        #[arg(long)]
        through: usize,
        #[arg(long)]
        expect: ravel::object::ObjectId,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
    },
    /// Read the fixed ordered selections retained with a prepared queue intent.
    #[command(name = "queue-status")]
    Status { operation: uuid::Uuid },
}

#[cfg(unix)]
#[derive(clap::Args)]
pub(super) struct QueueTriageArgs {
    #[arg(long, default_value = "main")]
    base: SnapshotSelector,
    #[arg(long = "set", required = true)]
    sets: Vec<String>,
    #[arg(long)]
    expect: ravel::object::ObjectId,
    #[arg(long)]
    pipeline: RepoPath,
    #[arg(long)]
    component: String,
    #[arg(long)]
    task: String,
    /// Run tasks directly on this host. An explicit trust decision, not a sandbox.
    #[arg(long, conflicts_with = "docker", required_unless_present = "docker")]
    trusted_host: bool,
    /// Run each task in a Docker container instead of on the host.
    #[arg(long)]
    docker: bool,
    #[arg(long, default_value = "run")]
    verdict: ravel::project_bisect::VerdictScope,
    /// Maximum candidates, including the baseline and structural conflicts.
    #[arg(long, default_value_t = 32)]
    budget: usize,
    #[arg(long)]
    evidence: std::path::PathBuf,
}

#[derive(Subcommand)]
pub(super) enum ReviewCommand {
    /// Export exact selected draft history for independent offline review.
    ExportReview {
        change_set: String,
        #[arg(long)]
        into: std::path::PathBuf,
    },
    /// Verify and review a portable draft without opening a user's Project.
    ReadReview {
        input: std::path::PathBuf,
        #[arg(long)]
        scratch: Option<std::path::PathBuf>,
        #[arg(long)]
        patch: bool,
    },
    /// Materialize exact proposed files from a verified review, without publishing.
    MaterializeReview {
        input: std::path::PathBuf,
        #[arg(long)]
        into: std::path::PathBuf,
        #[arg(long)]
        scratch: Option<std::path::PathBuf>,
    },
    /// Reuse byte-identical sections of an exact prior offline review.
    ReviewDelta {
        base: std::path::PathBuf,
        target: std::path::PathBuf,
        #[arg(long)]
        into: std::path::PathBuf,
    },
    /// Reconstruct a complete offline review from its exact base and delta.
    ExpandReview {
        base: std::path::PathBuf,
        delta: std::path::PathBuf,
        #[arg(long)]
        into: std::path::PathBuf,
    },
}

pub(super) fn run(
    cli: &crate::Cli,
    p: &Project,
    command: &ChangeSetCommand,
    out: &mut impl Write,
) -> io::Result<()> {
    match command {
        #[cfg(unix)]
        ChangeSetCommand::Queue(QueueCommand::Triage(args)) => {
            let report = p.triage_change_queue(ravel::change_sets::QueueTriage {
                base: &args.base,
                sets: &args.sets,
                expected: args.expect,
                pipeline: &args.pipeline,
                component: &args.component,
                task: &args.task,
                docker: args.docker,
                verdict: args.verdict,
                budget: args.budget,
                evidence: &args.evidence,
            })?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"queue_triage":report}))
            } else {
                writeln!(
                    out,
                    "Queue {}: checked {} of {} candidate groups ({} verdict).",
                    report.queue,
                    report.observations.len(),
                    report.combinations,
                    report.verdict
                )?;
                if !report.baseline_passed {
                    return writeln!(
                        out,
                        "The baseline did not establish a pass; no candidate judgment."
                    );
                }
                for &i in &report.minimal_observed_failures {
                    writeln!(
                        out,
                        "Observed failing group: {}",
                        report.observations[i].sets.join(", ")
                    )?;
                }
                for &i in &report.maximal_observed_passes {
                    let result = &report.observations[i];
                    writeln!(
                        out,
                        "Observed passing group: {} (plan {})",
                        result.sets.join(", "),
                        result.plan.as_deref().unwrap_or("base")
                    )?;
                }
                writeln!(out, "These Runs do not qualify a protected publication.")
            }
        }
        #[cfg(unix)]
        ChangeSetCommand::Queue(QueueCommand::Test {
            base,
            sets,
            through,
            expect,
            pipeline,
            component,
            trusted_host: _,
            docker,
            evidence,
        }) => {
            let trial = p.test_change_queue(ravel::change_sets::QueueProbe {
                base,
                sets,
                ordinal: *through,
                expected: *expect,
                pipeline,
                component,
                docker: *docker,
                evidence,
            })?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"queue_trial":trial}))?;
            } else {
                writeln!(
                    out,
                    "Queue prefix {}: {} (Run {}, not publication evidence).",
                    trial.ordinal, trial.run.state, trial.run.id
                )?;
            }
            if trial.run.state == "succeeded" {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "queue prefix Run {} {}",
                    trial.run.id, trial.run.state
                )))
            }
        }
        #[cfg(unix)]
        ChangeSetCommand::Queue(QueueCommand::Preview {
            base,
            sets,
            through,
            expect,
            evidence,
            run,
            task,
            spool_budget,
            port,
            requests,
            serve_for,
        }) => p.preview_tested_queue(
            ravel::change_sets::QueuePreview {
                base,
                sets,
                ordinal: *through,
                expected: *expect,
                evidence,
                run: *run,
                task,
                budget: *spool_budget,
                port: *port,
                requests: *requests,
                serve_for_seconds: *serve_for,
            },
            |ready| {
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"queue_preview":ready}))?;
                } else {
                    writeln!(out, "Verified queue preview at {} (no new Run).", ready.url)?;
                }
                out.flush()
            },
        ),
        ChangeSetCommand::Queue(QueueCommand::Plan {
            base,
            sets,
            into,
            through,
            expect,
        }) => {
            let plan = if let Some(into) = into {
                p.materialize_change_queue(
                    base,
                    sets,
                    through.ok_or_else(|| invalid("choose an exact prefix"))?,
                    expect.ok_or_else(|| invalid("provide the exact plan identity"))?,
                    into,
                )?
            } else {
                p.plan_change_queue(base, sets)?
            };
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"queue":plan}))
            } else {
                writeln!(out, "Queue {} from {}", plan.id, plan.base)?;
                for row in plan.prefixes {
                    writeln!(out, "  {}: {} ({})", row.ordinal, row.name, row.status)?;
                    for dep in row.later_dependencies {
                        writeln!(
                            out,
                            "    {} has a later dependency update in {}",
                            dep.component, dep.later_component
                        )?;
                    }
                    for conflict in row.conflicts {
                        writeln!(
                            out,
                            "    {}: conflicting exact commits {} and {}",
                            conflict.component, conflict.earlier_commit, conflict.later_commit
                        )?;
                    }
                }
                Ok(())
            }
        }
        ChangeSetCommand::Queue(QueueCommand::Prepare {
            base,
            sets,
            through,
            expect,
            reference,
        }) => {
            let intent = p.prepare_change_queue(base, sets, *through, *expect, reference)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"queue_intent":{
                        "operation":intent.operation,"snapshot":intent.snapshot.id.to_string(),
                        "content":intent.snapshot.content.to_string(),"phase":"prepared","plan":expect.to_string()
                    }})
                )
            } else {
                writeln!(
                    out,
                    "Prepared queue Snapshot {} (operation {}). Fresh protected CI is still required.",
                    intent.snapshot.id, intent.operation
                )
            }
        }
        ChangeSetCommand::Queue(QueueCommand::Status { operation }) => {
            let proof = p
                .change_queue_preparation(*operation)?
                .ok_or_else(|| invalid("queue preparation proof is unavailable"))?;
            let intent = p
                .snapshot_intent(*operation)?
                .ok_or_else(|| invalid("queue preparation intent is unavailable"))?;
            if cli.json {
                use ravel::snapshots::SnapshotPhase;
                let phase = match intent.phase {
                    SnapshotPhase::Prepared => "prepared",
                    SnapshotPhase::Published => "published",
                    SnapshotPhase::Aborted => "aborted",
                };
                writeln!(out, "{}", json!({"schema":1,"proof":proof,"phase":phase}))
            } else {
                writeln!(
                    out,
                    "Queue {} prefix {} → Snapshot {} ({:?})",
                    proof.plan, proof.prefix, proof.snapshot, intent.phase
                )
            }
        }
        ChangeSetCommand::Create {
            name,
            description,
            base,
            select,
        } => {
            let mut choices = BTreeMap::new();
            for rule in select {
                let (component, selection) = rule
                    .split_once('=')
                    .ok_or_else(|| invalid("selection needs COMPONENT=CHANGE"))?;
                let (name, revision) = match selection.split_once('@') {
                    Some((name, rev)) => (name, Some(rev.parse().map_err(io::Error::other)?)),
                    None => (selection, None),
                };
                if component.is_empty()
                    || name.is_empty()
                    || choices
                        .insert(
                            component.into(),
                            ChangeSelection {
                                change: name.into(),
                                revision,
                            },
                        )
                        .is_some()
                {
                    return Err(invalid("duplicate or empty Change Set selection"));
                }
            }
            show(
                cli,
                out,
                &p.create_change_set(name, description, base, &choices)?,
            )
        }
        ChangeSetCommand::Overlap(OverlapArgs {
            against,
            scan,
            budget,
        }) => {
            let report = p.change_set_overlap(against, *scan, *budget)?;
            if cli.json {
                return writeln!(out, "{}", json!({"schema":1,"change_set_overlap":report}));
            }
            for set in &report.sets {
                let mut counts = std::collections::BTreeMap::new();
                for component in &set.components {
                    for (status, n) in &component.report.counts {
                        *counts
                            .entry(format!("{status:?}").to_lowercase())
                            .or_insert(0) += n;
                    }
                }
                writeln!(
                    out,
                    "{} {:?}: {}{}",
                    ravel::io::terminal_text(&set.name),
                    set.phase,
                    if counts.is_empty() {
                        "no Commits beyond the target".to_owned()
                    } else {
                        counts
                            .iter()
                            .map(|(k, v)| format!("{v} {k}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    if set.fully_landed {
                        " (every Commit already landed)"
                    } else {
                        ""
                    }
                )?;
            }
            for duplicate in &report.duplicates {
                writeln!(out, "Same change {}:", duplicate.identity)?;
                for member in &duplicate.members {
                    writeln!(
                        out,
                        "  {} {} {}",
                        ravel::io::terminal_text(&member.change_set),
                        member.commit,
                        ravel::io::terminal_text(&member.subject)
                    )?;
                }
            }
            writeln!(
                out,
                "Scanned {} pending Change Sets against {}. Nothing was prepared or published.",
                report.scanned, report.against
            )
        }
        ChangeSetCommand::Exposure(ExposureArgs {
            repository,
            contains,
            fix,
            before,
            scan,
            limit,
            equivalent,
        }) => {
            let page = p.change_set_exposure(ravel::project_history::ChangeSetExposureQuery {
                repository: *repository,
                target: *contains,
                fix: *fix,
                before: *before,
                scan: *scan,
                limit: *limit,
                equivalent: *equivalent,
            })?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"change_set_exposure":page}))
            } else {
                for hit in page.matches {
                    writeln!(
                        out,
                        "{} {:?}: {} matching pin(s)",
                        ravel::io::terminal_text(&hit.name),
                        hit.phase,
                        hit.pins.len()
                    )?;
                    for pin in hit.pins {
                        writeln!(
                            out,
                            "  {} ({}) at {}{}",
                            pin.component,
                            pin.source,
                            pin.commit,
                            match pin.contains_named_fix {
                                Some(true) => " also contains the named fix",
                                Some(false) => " does not contain the named fix",
                                None => "",
                            }
                        )?;
                        if let Some(state) = pin.presence {
                            writeln!(
                                out,
                                "    change {:?}{}",
                                state.presence,
                                state
                                    .carrier
                                    .map(|c| format!(" via {c}"))
                                    .unwrap_or_default()
                            )?;
                        }
                    }
                }
                if let Some(next) = page.next_before {
                    writeln!(out, "Continue with --before {next}.")?;
                }
                writeln!(
                    out,
                    "Scanned {} pending Change Sets. No refs or proposals changed.",
                    page.scanned
                )
            }
        }
        ChangeSetCommand::Evidence {
            change_set,
            limit,
            retained,
        } => {
            let report = p.change_set_evidence(change_set, *limit, *retained)?;
            if cli.json {
                return writeln!(out, "{}", json!({"schema":1,"change_set_evidence":report}));
            }
            writeln!(
                out,
                "Change Set {} ({:?}), exact selection {}.",
                report.change_set, report.phase, report.selection
            )?;
            if let Some(snapshot) = report.snapshot {
                writeln!(
                    out,
                    "Snapshot {}: {} Runs, {} recorded generations.",
                    snapshot.snapshot,
                    snapshot.runs.len(),
                    snapshot.generations.len()
                )?;
                for run in snapshot.runs {
                    writeln!(out, "  Run {}: {}", run.id, run.state)?;
                }
                for generation in snapshot.generations {
                    writeln!(
                        out,
                        "  {} generation {} from Run {}",
                        generation.rollout, generation.id, generation.run
                    )?;
                }
                if snapshot.more_runs || snapshot.more_generations {
                    writeln!(out, "  Additional recorded evidence exists.")?;
                }
            } else {
                writeln!(out, "No prepared Snapshot.")?;
            }
            Ok(())
        }
        ChangeSetCommand::Show { change_set } => show(cli, out, &p.change_set(change_set)?),
        ChangeSetCommand::Validate { change_set } => {
            let result = p.validate_change_set(change_set)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"structural_validation":"passed","change_set":row(&result)})
                )
            } else {
                writeln!(
                    out,
                    "Validated {} exact member revisions; no executable CI was run.",
                    result.members.len()
                )
            }
        }
        ChangeSetCommand::Diff { change_set, patch } => {
            let review = p.diff_change_set(change_set, *patch)?;
            print_review(cli, out, review, None)
        }
        ChangeSetCommand::Review(ReviewCommand::ExportReview { change_set, into }) => {
            let receipt = p.write_review_capsule(change_set, into)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"review_capsule":receipt}))
            } else {
                writeln!(
                    out,
                    "Exported offline draft review {} ({} components).",
                    receipt.selection, receipt.members
                )
            }
        }
        ChangeSetCommand::Review(ReviewCommand::ReadReview {
            input,
            scratch,
            patch,
        }) => read_offline(cli, out, input, scratch.as_deref(), *patch),
        ChangeSetCommand::Review(ReviewCommand::ReviewDelta { .. })
        | ChangeSetCommand::Review(ReviewCommand::ExpandReview { .. })
        | ChangeSetCommand::Review(ReviewCommand::MaterializeReview { .. }) => Err(invalid(
            "offline review transport must be handled without a Project",
        )),
        ChangeSetCommand::RestackPlan { change_set, onto } => {
            let report = p.plan_change_set_restack(change_set, onto)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"plan":report,"prepared":false})
                )
            } else {
                writeln!(out, "Restack {} onto {}:", report.source_set, report.onto)?;
                for member in &report.members {
                    if member.unchanged_base {
                        writeln!(out, "  {}: reuse frozen revision", member.component)?;
                    } else if member.no_unapplied_changes {
                        writeln!(
                            out,
                            "  {}: no unapplied changes; preparation would refuse",
                            member.component
                        )?;
                    } else {
                        writeln!(
                            out,
                            "  {}: {} changed paths, {} conflicts",
                            member.component,
                            member.changed_paths,
                            member.conflicts.len()
                        )?;
                        for conflict in &member.conflicts {
                            writeln!(
                                out,
                                "    {}  {:?}",
                                conflict.composed_path.escape_debug(),
                                conflict.kind
                            )?;
                        }
                    }
                }
                for drift in &report.dependency_drift {
                    use ravel::change_sets::restack::DependencyDriftKind;
                    let before = drift
                        .before
                        .as_deref()
                        .map_or("not required", |id| &id[..12.min(id.len())]);
                    let after = drift.after.as_deref().map_or(
                        if matches!(drift.kind, DependencyDriftKind::Removed) {
                            "not required"
                        } else {
                            "replayed member"
                        },
                        |id| &id[..12.min(id.len())],
                    );
                    if matches!(drift.kind, DependencyDriftKind::Removed) {
                        writeln!(
                            out,
                            "  {} no longer requires {} ({before} -> {after}); revalidate",
                            drift.component, drift.requires
                        )?;
                    } else {
                        writeln!(
                            out,
                            "  {} requires {}, which changes under it ({before} -> {after}); revalidate",
                            drift.component, drift.requires
                        )?;
                    }
                }
                Ok(())
            }
        }
        ChangeSetCommand::PrepareRestack(PrepareRestackArgs {
            change_set,
            reference,
            expect,
            committer_name,
            committer_email,
            resolve,
        }) => {
            let committer = crate::identity(committer_name.as_deref(), committer_email.as_deref())?;
            let mut choices = BTreeMap::<String, ravel::replay::ReplayChoices>::new();
            for rule in resolve {
                let (component, rest) = rule
                    .split_once(':')
                    .ok_or_else(|| invalid("expected COMPONENT:PATH=SIDE"))?;
                let (path, side) = rest
                    .rsplit_once('=')
                    .ok_or_else(|| invalid("expected COMPONENT:PATH=SIDE"))?;
                let path: RepoPath = path.parse().map_err(io::Error::other)?;
                let side = match side {
                    "ours" => ravel::replay::Choice::Ours,
                    "theirs" => ravel::replay::Choice::Theirs,
                    "base" => ravel::replay::Choice::Base,
                    _ => {
                        return Err(invalid(
                            "restack conflict side must be ours, theirs or base",
                        ));
                    }
                };
                if component.is_empty()
                    || choices
                        .entry(component.to_owned())
                        .or_default()
                        .insert(path, side)
                        .is_some()
                {
                    return Err(invalid("duplicate or empty component restack choice"));
                }
            }
            let restack =
                p.prepare_change_set_restack(change_set, reference, *expect, choices, committer)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"operation":restack.intent.operation,
                    "snapshot":restack.intent.snapshot.id.to_string(),"restack":restack.receipt,"published":false})
                )
            } else {
                writeln!(
                    out,
                    "Prepared coordinated restack {}: Snapshot {}.",
                    restack.intent.operation, restack.intent.snapshot.id
                )
            }
        }
        ChangeSetCommand::RestackStatus { operation } => {
            let proof = p.change_set_restack_receipt(*operation)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"operation":operation,"restack":proof})
                )
            } else {
                writeln!(
                    out,
                    "Restack {operation}: set {} onto {}",
                    proof.source_set, proof.onto
                )
            }
        }
        ChangeSetCommand::Impact {
            change_set,
            pipeline,
            component,
        } => {
            let preview = p.impact_change_set(change_set, component, pipeline)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"impact":preview.impact,
                    "selection":preview.selection,"phase":preview.phase,"name":preview.name,
                    "project":preview.project,"executed":false})
                )
            } else {
                writeln!(
                    out,
                    "{}: {} -> {}",
                    preview.name,
                    preview.impact.baseline.as_deref().unwrap_or("none"),
                    preview.impact.target
                )?;
                crate::cli_pipeline::write_impact_tasks(out, &preview.impact)
            }
        }
        ChangeSetCommand::List { limit } => {
            let rows = p.change_sets(*limit)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"change_sets":rows.iter().map(row).collect::<Vec<_>>()})
                )
            } else {
                for set in rows {
                    show(cli, out, &set)?;
                }
                Ok(())
            }
        }
        ChangeSetCommand::Prepare {
            change_set,
            reference,
        } => {
            p.prepare_change_set(change_set, reference)?;
            show(cli, out, &p.change_set(change_set)?)
        }
        ChangeSetCommand::Publish {
            change_set,
            reference,
        } => {
            p.publish_change_set(change_set, reference)?;
            show(cli, out, &p.change_set(change_set)?)
        }
        ChangeSetCommand::Abort { change_set } => {
            if !p.abort_change_set(change_set)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Change Set is not abortable",
                ));
            }
            show(cli, out, &p.change_set(change_set)?)
        }
    }
}
fn show(cli: &crate::Cli, out: &mut impl Write, set: &ChangeSet) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"change_set":row(set)}))
    } else {
        writeln!(
            out,
            "{} ({}) {:?}: {} selected components",
            set.name,
            set.id,
            set.phase,
            set.members.len()
        )
    }
}
pub(super) fn transport(
    cli: &crate::Cli,
    out: &mut impl Write,
    command: &ChangeSetCommand,
) -> Option<io::Result<()>> {
    if let ChangeSetCommand::Review(ReviewCommand::MaterializeReview {
        input,
        into,
        scratch,
    }) = command
    {
        return Some(
            ravel::change_sets::materialize_review_capsule(input, scratch.as_deref(), into)
                .and_then(|receipt| {
                    if cli.json {
                        writeln!(
                            out,
                            "{}",
                            json!({"schema":1, "scope":"offline_draft_materialization",
                        "published":false, "materialization":receipt})
                        )
                    } else {
                        writeln!(
                            out,
                            "Materialized {} proposed files from {} components; no ref published.",
                            receipt.files, receipt.components
                        )
                    }
                }),
        );
    }
    use ravel::change_sets::review_delta;
    let receipt = match command {
        ChangeSetCommand::Review(ReviewCommand::ReviewDelta { base, target, into }) => {
            review_delta::create(base, target, into)
        }
        ChangeSetCommand::Review(ReviewCommand::ExpandReview { base, delta, into }) => {
            review_delta::expand(base, delta, into)
        }
        _ => return None,
    };
    Some(receipt.and_then(|receipt| {
        if cli.json {
            writeln!(out, "{}", json!({"schema":1,"review_delta":receipt}))
        } else {
            writeln!(
                out,
                "Offline review {}: {} borrowed bytes, {} literal bytes.",
                receipt.selection, receipt.borrowed_bytes, receipt.literal_bytes
            )
        }
    }))
}

pub(super) fn read_offline(
    cli: &crate::Cli,
    out: &mut impl Write,
    input: &std::path::Path,
    scratch: Option<&std::path::Path>,
    patch: bool,
) -> io::Result<()> {
    let review = ravel::change_sets::read_review_capsule(input, scratch, patch)?;
    print_review(cli, out, review, Some("offline_draft_review"))
}

fn print_review(
    cli: &crate::Cli,
    out: &mut impl Write,
    review: ravel::change_sets::ChangeSetDiff,
    scope: Option<&'static str>,
) -> io::Result<()> {
    if cli.json {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            schema: u8,
            review: &'a ravel::change_sets::ChangeSetDiff,
            #[serde(skip_serializing_if = "Option::is_none")]
            scope: Option<&'static str>,
        }
        serde_json::to_writer(
            &mut *out,
            &Output {
                schema: 1,
                review: &review,
                scope,
            },
        )
        .map_err(io::Error::other)?;
        writeln!(out)
    } else {
        writeln!(
            out,
            "{}{}: {} paths across {} exact component revisions.",
            if scope.is_some() {
                "Offline draft "
            } else {
                ""
            },
            review.name,
            review.paths,
            review.components.len()
        )?;
        for component in review.components {
            crate::print_diff_rows(out, component.paths)?;
        }
        Ok(())
    }
}

fn row(set: &ChangeSet) -> Value {
    let members:Vec<_>=set.members.iter().map(|m|json!({"component":m.component,"repository":m.repository,
        "change":m.change,"revision":m.revision.to_string(),"old_commit":m.old_commit.to_string(),"proposed_commit":m.proposed_commit.to_string()})).collect();
    json!({"id":set.id,"name":set.name,"description":set.description,"base":set.base.to_string(),"selection":set.selection.to_string(),
        "phase":set.phase,"operation":set.operation,"published":set.published.map(|id|id.to_string()),"members":members})
}
fn invalid(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}
