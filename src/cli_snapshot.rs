use clap::{Args, Subcommand};
use ravel::{
    object::ObjectId,
    project::Project,
    refs::BranchName,
    selector::Revision,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotIntent, SnapshotPhase, SnapshotSelector},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum SnapshotCommand {
    /// Prepare and publish a Snapshot. Existing component pins stay frozen by default.
    Create {
        #[command(flatten)]
        snapshot: CreateArgs,
        /// Maximum typed objects proved per component before publishing.
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Record an immutable proposal without publishing a ref.
    Prepare(CreateArgs),
    /// Preview a three-way Project reconciliation without changing any refs.
    PlanTracking {
        name: BranchName,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
        #[arg(long)]
        expect: ObjectId,
        #[arg(long)]
        expect_incoming: ObjectId,
    },
    /// Prepare non-conflicting incoming pins, preserving independent local changes.
    PrepareTracking {
        name: BranchName,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
        #[arg(long)]
        expect: ObjectId,
        #[arg(long)]
        expect_incoming: ObjectId,
    },
    /// Restore an ancestor's exact selected pins without rewinding Project history.
    PrepareRevert {
        target: SnapshotSelector,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
        #[arg(long)]
        expect: ObjectId,
        /// Revert only these components (name or UUID); keep other current pins.
        #[arg(long = "component")]
        components: Vec<String>,
        /// Include dependencies of the selected components in the revert.
        #[arg(long, requires = "components")]
        include_dependencies: bool,
    },
    /// Inspect one or all pending proposals.
    Pending { operation: Option<Uuid> },
    /// Finish a proposal using its exact recorded component commits.
    Resume {
        operation: Uuid,
        /// Maximum typed objects proved per component before publishing.
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Attach a successful exact-pipeline Run to a prepared Snapshot.
    Attest {
        operation: Uuid,
        /// Successful Run of the Project's required pipeline on this exact proposal.
        #[arg(long)]
        run: Uuid,
    },
    /// Abort an unpublished proposal without deleting retention roots.
    Abort { operation: Uuid },
    /// Show a Snapshot by published ref, tracking:NAME, or exact ID.
    Show {
        #[arg(default_value = "main")]
        selector: SnapshotSelector,
    },
    /// Create a new ref pointing to an already published Snapshot.
    Fork {
        name: BranchName,
        #[arg(long)]
        from: SnapshotSelector,
    },
    /// List explicitly fetched upstream Snapshots without mixing in published refs.
    Tracking,
    /// List the Project's published Snapshot refs.
    Refs {
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// List recently published Snapshots.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Query one published ancestry with optional exact component or path filters.
    History {
        #[arg(default_value = "main")]
        target: SnapshotSelector,
        #[arg(long)]
        since: Option<SnapshotSelector>,
        #[arg(long, conflicts_with = "path")]
        component: Option<String>,
        #[arg(long, conflicts_with = "content")]
        path: Option<ravel::path::RepoPath>,
        #[arg(long)]
        content: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Page over exact first-parent ancestry without scanning the whole history.
    HistoryPage {
        /// Begin at this ref or exact retained Snapshot. Resume using the returned exact ID.
        #[arg(default_value = "main")]
        anchor: SnapshotSelector,
        #[arg(long, conflicts_with = "path")]
        component: Option<String>,
        #[arg(long, conflicts_with = "content")]
        path: Option<ravel::path::RepoPath>,
        #[arg(long)]
        content: bool,
        /// Select any of the exact mounted paths in a UTF-8 file, one per line.
        #[arg(long, conflicts_with_all = ["path", "component", "content", "contains_commit"])]
        paths_from: Option<std::path::PathBuf>,
        /// Maximum input bytes for the literal path manifest (default 1 MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
        /// Filter by an exact native Commit included in the named component's history.
        #[arg(long, requires = "component", conflicts_with_all = ["content", "path"])]
        contains_commit: Option<ObjectId>,
        /// Maximum matching rows to display.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Maximum history rows to examine before returning an exact continuation.
        #[arg(long, default_value_t = 512)]
        scan: usize,
    },
    /// Show recorded local Runs, outputs, and releases for an exact Snapshot.
    Evidence {
        #[arg(default_value = "main")]
        target: SnapshotSelector,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Include retained inactive rollout generations.
        #[arg(long)]
        retained: bool,
    },
    /// Query exact published Snapshot sets across independent Project refs.
    Query {
        expression: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Attribute lines at one composed path to exact first-parent Snapshots.
    Blame {
        path: ravel::path::RepoPath,
        #[arg(long, default_value = "main")]
        from: SnapshotSelector,
        #[arg(long, default_value_t = 512)]
        limit: usize,
    },
    /// Compare files across the exact composed trees of published Snapshots.
    Diff {
        from: SnapshotSelector,
        to: SnapshotSelector,
        /// Include bounded per-line edits.
        #[arg(long, conflicts_with = "name_only")]
        patch: bool,
        /// Report changed mounted names without opening file bodies.
        #[arg(long)]
        name_only: bool,
        /// Select one literal mounted file or directory prefix. May be repeated.
        #[arg(long = "path", requires = "name_only")]
        paths: Vec<ravel::path::RepoPath>,
        /// Read literal mounted paths from a UTF-8 manifest; "-" reads stdin.
        #[arg(long, requires = "name_only", conflicts_with = "paths")]
        paths_from: Option<std::path::PathBuf>,
        /// Admit this many manifest bytes (default: 1048576).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
    },
    /// Compare exact histories, pins and effective content identities.
    Compare {
        left: SnapshotSelector,
        right: SnapshotSelector,
    },
}

#[derive(Args)]
pub(super) struct CreateArgs {
    #[arg(long = "ref", default_value = "main")]
    reference: BranchName,
    /// Optionally assert the expected prior Snapshot.
    #[arg(long)]
    expect: Option<ObjectId>,
    /// Explicit component revision, e.g. --pin library=branch:main.
    #[arg(long)]
    pin: Vec<String>,
}

pub(super) fn run(
    cli: &crate::Cli,
    project: &Project,
    command: &SnapshotCommand,
    out: &mut impl Write,
) -> io::Result<()> {
    match command {
        SnapshotCommand::HistoryPage {
            anchor,
            component,
            path,
            content,
            contains_commit,
            paths_from,
            paths_byte_budget,
            limit,
            scan,
        } => {
            let page = if let Some(wanted) = contains_commit {
                let name = component
                    .as_deref()
                    .ok_or_else(|| invalid("commit ancestry filter needs a named component"))?;
                project.query_snapshot_contains_page(anchor, name, *wanted, *limit, *scan)?
            } else if let Some(paths) = paths_from {
                project.query_snapshot_path_manifest_page(
                    anchor,
                    crate::open_literal_manifest(paths)?,
                    paths_byte_budget.unwrap_or(1 << 20),
                    *limit,
                    *scan,
                )?
            } else {
                project.query_snapshot_history_page(
                    anchor,
                    history_filter(component.as_deref(), path.as_ref(), *content),
                    *limit,
                    *scan,
                )?
            };
            if cli.json {
                writeln!(out, "{}", json!({"schema":1, "history_page":page}))
            } else {
                for row in &page.rows {
                    writeln!(out, "{}  {}", row.snapshot, row.reason)?;
                }
                if let Some(scope) = page.path_scope {
                    writeln!(
                        out,
                        "Compared {} literal paths (scope {}); file bodies were not read.",
                        scope.paths, scope.id
                    )?;
                }
                if let Some(next) = page.next_anchor {
                    writeln!(out, "Continue at {next} ({} examined).", page.examined)?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Evidence {
            target,
            limit,
            retained,
        } => {
            let evidence = project.snapshot_evidence(target, *limit, *retained)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1, "snapshot_evidence":evidence}))
            } else {
                writeln!(out, "Snapshot {} ({})", evidence.snapshot, evidence.content)?;
                if !evidence.runtime_present {
                    return writeln!(out, "No local Runtime has been recorded.");
                }
                for run in &evidence.runs {
                    writeln!(
                        out,
                        "Run {}: {} ({} outputs, {} replayed tasks)",
                        run.id,
                        run.state,
                        run.outputs.len(),
                        run.replayed_tasks
                    )?;
                }
                for release in &evidence.generations {
                    let role = if release.recorded_serving {
                        "recorded serving"
                    } else if release.desired {
                        "desired"
                    } else {
                        "retained"
                    };
                    writeln!(out, "Rollout {}: {} ({role})", release.rollout, release.id)?;
                }
                if evidence.more_runs || evidence.more_generations {
                    writeln!(out, "More records exist outside this result.")?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Query { expression, limit } => {
            let result = project.query_snapshot_set(expression, *limit)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"query":result}))
            } else {
                for row in &result.snapshots {
                    writeln!(out, "{}  {}", row.id, row.content)?;
                }
                if result.snapshots.len() < result.total {
                    writeln!(
                        out,
                        "Showing {} of {} matching Snapshots",
                        result.snapshots.len(),
                        result.total
                    )?;
                }
                Ok(())
            }
        }
        SnapshotCommand::History {
            target,
            since,
            component,
            path,
            content,
            limit,
        } => {
            let filter = history_filter(component.as_deref(), path.as_ref(), *content);
            let result = project.query_snapshot_history(target, since.as_ref(), filter, *limit)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"history":result}))
            } else {
                for row in &result.rows {
                    writeln!(out, "{}  {}", row.snapshot, row.reason)?;
                }
                if result.rows.len() < result.total {
                    writeln!(
                        out,
                        "Showing {} of {} matching Snapshots",
                        result.rows.len(),
                        result.total
                    )?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Prepare(args) => output_intent(cli, out, &prepare(project, args)?),
        SnapshotCommand::Create {
            snapshot,
            object_budget,
        } => {
            if *object_budget == Some(0) {
                return Err(invalid("object budget must be positive"));
            }
            let base = snapshot
                .expect
                .or(project.snapshot_ref(&snapshot.reference)?);
            let pins = parse_overrides(&snapshot.pin)?;
            let intent = project.prepare_unprotected_snapshot(&snapshot.reference, base, &pins)?;
            let result = resume(project, intent.operation, *object_budget)?;
            show_published(cli, out, &result, Some(intent.operation))
        }
        SnapshotCommand::PlanTracking {
            name,
            reference,
            expect,
            expect_incoming,
        } => {
            let plan =
                project.plan_tracking_reconcile(name, reference, *expect, *expect_incoming)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"reconciliation":plan}))
            } else {
                writeln!(
                    out,
                    "Base {}: {} incoming change(s), {} conflict(s)",
                    plan.comparison_base, plan.incoming_changes, plan.conflicts
                )?;
                for row in plan.components {
                    writeln!(
                        out,
                        "{}  {:?}  local={} incoming={}",
                        row.component, row.choice, row.local, row.incoming
                    )?;
                }
                Ok(())
            }
        }
        SnapshotCommand::PrepareTracking {
            name,
            reference,
            expect,
            expect_incoming,
        } => {
            let intent = project.prepare_snapshot_from_tracking(
                name,
                reference,
                *expect,
                *expect_incoming,
            )?;
            output_intent(cli, out, &intent)
        }
        SnapshotCommand::PrepareRevert {
            target,
            reference,
            expect,
            components,
            include_dependencies,
        } => {
            let intent = if components.is_empty() {
                project.prepare_snapshot_revert(reference, *expect, target)?
            } else {
                project.prepare_snapshot_revert_components(
                    reference,
                    *expect,
                    target,
                    components,
                    *include_dependencies,
                )?
            };
            output_intent(cli, out, &intent)
        }
        SnapshotCommand::Resume {
            operation,
            object_budget,
        } => show_published(
            cli,
            out,
            &resume(project, *operation, *object_budget)?,
            Some(*operation),
        ),
        SnapshotCommand::Attest { operation, run } => {
            project.attest_snapshot(*operation, *run)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"operation":operation,"run":run,"attested":true})
                )
            } else {
                writeln!(
                    out,
                    "Recorded Run {run} as exact validation evidence for {operation}."
                )
            }
        }
        SnapshotCommand::Abort { operation } => {
            if !project.abort_snapshot(*operation)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "no matching unpublished Snapshot intent",
                ));
            }
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"operation":operation,"phase":"aborted"})
                )
            } else {
                writeln!(
                    out,
                    "Aborted Snapshot operation {operation}. Existing component retention roots were kept."
                )
            }
        }
        SnapshotCommand::Show { selector } => {
            show_published(cli, out, &project.resolve_snapshot(selector)?, None)
        }
        SnapshotCommand::Fork { name, from } => {
            let id = project.fork_snapshot(name, from)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"reference":name.as_str(),"snapshot":id.to_string()})
                )
            } else {
                writeln!(out, "Created Project ref {} at {id}", name.as_str())
            }
        }
        SnapshotCommand::Tracking => {
            let rows = project.snapshot_tracking_refs()?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"tracking":rows}))
            } else {
                for row in rows {
                    writeln!(
                        out,
                        "tracking:{}  {}  ({}:{})",
                        row.name, row.snapshot, row.remote, row.branch
                    )?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Refs { limit } => {
            let rows = project.snapshot_refs(*limit)?;
            if cli.json {
                let refs: Vec<_> = rows
                    .iter()
                    .map(|(name, id)| {
                        json!({
                            "reference":name.as_str(), "snapshot":id.to_string(),
                        })
                    })
                    .collect();
                writeln!(out, "{}", json!({"schema":1,"refs":refs}))
            } else {
                for (name, id) in rows {
                    writeln!(out, "{}  {id}", name.as_str())?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Pending {
            operation: Some(id),
        } => {
            let found = project.snapshot_intent(*id)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Snapshot operation does not exist")
            })?;
            output_intent(cli, out, &found)
        }
        SnapshotCommand::Pending { operation: None } => {
            let values = project.snapshot_intents(100)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"operations":values.iter().map(intent_json).collect::<Vec<_>>()})
                )
            } else {
                for intent in values {
                    output_intent(cli, out, &intent)?;
                }
                Ok(())
            }
        }
        SnapshotCommand::List { limit } => {
            let values = project.snapshots(*limit)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"snapshots":values.iter().map(snapshot_json).collect::<Vec<_>>()})
                )
            } else {
                for value in values {
                    writeln!(out, "{} ({} components)", value.id, value.pins.len())?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Blame { path, from, limit } => {
            let result = project.blame_snapshot(from, path, *limit)?;
            if cli.json {
                #[derive(serde::Serialize)]
                struct Output {
                    schema: u8,
                    blame: ravel::project_blame::SnapshotBlame,
                }
                serde_json::to_writer(
                    &mut *out,
                    &Output {
                        schema: 1,
                        blame: result,
                    },
                )
                .map_err(io::Error::other)?;
                writeln!(out)
            } else {
                for line in result.lines {
                    let origin = line.origin.as_ref();
                    let snapshot = origin
                        .and_then(|pin| pin.snapshot.get(..12))
                        .unwrap_or("????????????");
                    let source = origin
                        .map(|pin| pin.line.to_string())
                        .unwrap_or_else(|| "?".into());
                    write!(out, "{snapshot} {source:>5} {:>5} | ", line.line)?;
                    crate::print_blame_text(out, &line.text)?;
                }
                if let Some(boundary) = result.boundary {
                    writeln!(out, "Unresolved lines (?): {boundary}.")?;
                }
                Ok(())
            }
        }
        SnapshotCommand::Diff {
            from,
            to,
            patch,
            name_only,
            paths,
            paths_from,
            paths_byte_budget,
        } => {
            if *name_only {
                let result = if let Some(manifest) = paths_from {
                    project.diff_snapshot_paths_manifest(
                        from,
                        to,
                        crate::open_literal_manifest(manifest)?,
                        paths_byte_budget.unwrap_or(1 << 20),
                    )?
                } else {
                    project.diff_snapshot_paths(from, to, paths)?
                };
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"diff":result}))?;
                } else {
                    for path in result.paths {
                        writeln!(out, "{}", path.escape_debug())?;
                    }
                }
                return Ok(());
            }
            let result = project.diff_snapshots(from, to, *patch)?;
            if cli.json {
                #[derive(serde::Serialize)]
                struct Output {
                    schema: u8,
                    diff: ravel::project_diff::SnapshotDiff,
                }
                serde_json::to_writer(
                    &mut *out,
                    &Output {
                        schema: 1,
                        diff: result,
                    },
                )
                .map_err(io::Error::other)?;
                writeln!(out)
            } else {
                writeln!(
                    out,
                    "{} -> {} ({} changed paths)",
                    result.from,
                    result.to,
                    result.paths.len()
                )?;
                crate::print_diff_rows(out, result.paths)
            }
        }
        SnapshotCommand::Compare { left, right } => {
            let (left, right) = project.snapshot_pair(left, right)?;
            let before: BTreeMap<_, _> =
                left.pins.iter().map(|pin| (pin.component, *pin)).collect();
            let after: BTreeMap<_, _> =
                right.pins.iter().map(|pin| (pin.component, *pin)).collect();
            let ids: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
            let diff: Vec<_> = ids
                .into_iter()
                .filter(|id| before.get(id) != after.get(id))
                .collect();
            if cli.json {
                let diff: Vec<_> = diff
                    .into_iter()
                    .map(|id| {
                        json!({"component":id,
                    "before":before.get(&id).map(|p|p.commit.to_string()),
                    "after":after.get(&id).map(|p|p.commit.to_string())})
                    })
                    .collect();
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"left":left.id.to_string(),"right":right.id.to_string(),
                    "history_equal":left.id==right.id,"content_equal":left.content==right.content,
                    "manifest_equal":left.manifest==right.manifest,"changes":diff})
                )
            } else {
                writeln!(
                    out,
                    "{} -> {}: {} changed pins; effective content {}.",
                    left.id,
                    right.id,
                    diff.len(),
                    if left.content == right.content {
                        "matches"
                    } else {
                        "differs"
                    }
                )
            }
        }
    }
}

fn parse_overrides(values: &[String]) -> io::Result<BTreeMap<String, Revision>> {
    let mut pins = BTreeMap::new();
    for text in values {
        let (component, selector) = text
            .split_once('=')
            .ok_or_else(|| invalid("pin requires COMPONENT=REVISION"))?;
        if component.is_empty()
            || pins
                .insert(component.to_owned(), selector.parse()?)
                .is_some()
        {
            return Err(invalid("missing or duplicate component pin"));
        }
    }
    Ok(pins)
}

fn prepare(project: &Project, args: &CreateArgs) -> io::Result<SnapshotIntent> {
    let base = args.expect.or(project.snapshot_ref(&args.reference)?);
    let pins = parse_overrides(&args.pin)?;
    project.prepare_snapshot(&args.reference, base, &pins)
}

fn resume(
    project: &Project,
    operation: Uuid,
    object_budget: Option<usize>,
) -> io::Result<Snapshot> {
    project
        .resume_snapshot_with_object_budget(operation, object_budget)
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "Snapshot {operation}: {err}; inspect with project snapshot pending {operation}"
                ),
            )
        })
}

fn show_published(
    cli: &crate::Cli,
    out: &mut impl Write,
    snapshot: &Snapshot,
    operation: Option<Uuid>,
) -> io::Result<()> {
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"snapshot":snapshot_json(snapshot),"operation":operation})
        )
    } else {
        writeln!(
            out,
            "Snapshot {}\nEffective content {}\nManifest {}",
            snapshot.id, snapshot.content, snapshot.manifest
        )?;
        for pin in &snapshot.pins {
            writeln!(out, "  {} {} {}", pin.component, pin.repository, pin.commit)?;
        }
        Ok(())
    }
}

pub(super) fn output_intent(
    cli: &crate::Cli,
    out: &mut impl Write,
    intent: &SnapshotIntent,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"intent":intent_json(intent)}))
    } else {
        writeln!(
            out,
            "{} {:?} {} -> {}",
            intent.operation,
            intent.phase,
            intent.reference.as_str(),
            intent.snapshot.id
        )?;
        if let Some(earlier) = intent.revert_of {
            if intent.revert_components.is_empty() {
                writeln!(out, "Restores exact component pins from {earlier}")?;
            } else {
                writeln!(
                    out,
                    "Restores {} selected exact component pins from {earlier}; other pins remain unchanged",
                    intent.revert_components.len()
                )?;
            }
        }
        if let Some(set) = intent.patch_set {
            writeln!(out, "Prepared from exact portable patch set {set}")?;
        }
        if let Some(source) = intent.patch_source_snapshot {
            writeln!(
                out,
                "Retargeted exact patch preimages from Snapshot {source}"
            )?;
        }
        if let Some(workspace) = intent.workspace_origin {
            writeln!(out, "Captured from independent workspace {workspace}")?;
        }
        if let Some(base) = intent.workspace_base {
            writeln!(
                out,
                "Reconciled committed workspace edits from Snapshot {base}"
            )?;
        }
        Ok(())
    }
}
fn intent_json(intent: &SnapshotIntent) -> Value {
    let mut result = json!({"operation":intent.operation,"reference":intent.reference.as_str(),
       "phase":match intent.phase {SnapshotPhase::Prepared=>"prepared",SnapshotPhase::Published=>"published",SnapshotPhase::Aborted=>"aborted"},
       "expected":intent.expected.map(|id|id.to_string()),"revert_of":intent.revert_of.map(|id|id.to_string()),
       "snapshot":snapshot_json(&intent.snapshot)});
    if !intent.revert_components.is_empty() {
        result["revert_components"] = json!(intent.revert_components);
    }
    if let Some(set) = intent.patch_set {
        result["patch_set"] = json!(set.to_string());
    }
    if let Some(source) = intent.patch_source_snapshot {
        result["patch_source_snapshot"] = json!(source.to_string());
    }
    if let Some(workspace) = intent.workspace_origin {
        result["workspace_origin"] = json!(workspace);
    }
    if let Some(base) = intent.workspace_base {
        result["workspace_base"] = json!(base.to_string());
    }
    result
}
fn snapshot_json(value: &Snapshot) -> Value {
    let pins: Vec<_> = value
        .pins
        .iter()
        .map(|pin| {
            json!({"component":pin.component,"repository":pin.repository,
        "commit":pin.commit.to_string(),"tree":pin.tree.to_string()})
        })
        .collect();
    json!({"id":value.id.to_string(),"content":value.content.to_string(),"project":value.project,
        "manifest":value.manifest.to_string(),"parents":value.parents.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "pins":pins})
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn history_filter<'a>(
    component: Option<&'a str>,
    path: Option<&'a ravel::path::RepoPath>,
    content: bool,
) -> ravel::project_history::ProjectHistoryFilter<'a> {
    use ravel::project_history::ProjectHistoryFilter;
    match (component, path, content) {
        (Some(selector), _, content_only) => ProjectHistoryFilter::Component {
            selector,
            content_only,
        },
        (_, Some(path), _) => ProjectHistoryFilter::Path(path),
        (_, _, true) => ProjectHistoryFilter::EffectiveContent,
        _ => ProjectHistoryFilter::All,
    }
}
