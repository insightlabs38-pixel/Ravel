use clap::Subcommand;
use ravel::{
    object::ObjectId, project::Project, project_workspace::WorkspaceView,
    snapshots::SnapshotSelector,
};
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
#[derive(Subcommand)]
pub(super) enum WorkspaceCommand {
    /// Create a named workspace view pinned to one published Snapshot.
    Create {
        name: String,
        /// Published Snapshot ref or ID to pin.
        #[arg(long, default_value = "main")]
        from: SnapshotSelector,
    },
    /// Make a named workspace view the active one.
    Open { name: String },
    /// Show workspace pins and local changes, optionally under literal mounted paths.
    Status {
        name: Option<String>,
        /// Inspect this literal Project mount or path prefix. Can be repeated.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Read literal mounted paths, one UTF-8 path per line, or - for stdin.
        #[arg(long, conflicts_with = "paths")]
        paths_from: Option<PathBuf>,
        /// Bound path manifest input bytes (default: 1 MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
    },
    /// Compare the published Snapshots pinned by two workspace names.
    Compare {
        from: String,
        to: String,
        /// Report the exact configuration and pin changes without reading component storage.
        #[arg(long, conflicts_with_all = ["patch", "name_only"])]
        layout_only: bool,
        /// Include changed lines in the mounted file comparison.
        #[arg(long, conflicts_with = "name_only")]
        patch: bool,
        /// Report exact changed mounted paths without reading file bodies.
        #[arg(long)]
        name_only: bool,
        /// Restrict names-only output to this literal mounted path or prefix.
        #[arg(long = "path", requires = "name_only")]
        paths: Vec<ravel::path::RepoPath>,
        /// Read literal mounted path prefixes, one UTF-8 path per line.
        #[arg(long, requires = "name_only", conflicts_with = "paths")]
        paths_from: Option<PathBuf>,
        /// Bound path manifest input bytes (default: 1 MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
    },
    /// List local Project workspace views in case-insensitive name order.
    List {
        /// Return one page of 1–1000 views.
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: Option<u16>,
        /// Start strictly after this name, even if it has been closed.
        #[arg(long, requires = "limit")]
        after: Option<String>,
    },
    /// Move a workspace view to another published Snapshot under an exact guard.
    Repin {
        name: String,
        /// Refuse unless the view still pins this exact Snapshot.
        #[arg(long)]
        expect: ObjectId,
        /// Published Snapshot ref or ID to pin instead.
        #[arg(long)]
        from: SnapshotSelector,
    },
    /// Close a workspace view; no component files or Snapshots change.
    Close { name: String },
    /// Provision independent writable component checkouts of one published Snapshot.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Provision {
        name: String,
        #[arg(long)]
        from: SnapshotSelector,
        #[arg(long)]
        into: PathBuf,
        /// Provision only these exact component names or UUIDs; omit to provision all.
        #[arg(long = "component")]
        components: Vec<String>,
        #[arg(long, requires = "components")]
        include_dependencies: bool,
    },
    /// Resume a writable checkout provisioning claim without touching source checkouts.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    ResumeProvision { name: String },
    /// Move a registered independent checkout root without altering its files.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Move {
        name: String,
        #[arg(long)]
        into: PathBuf,
    },
    /// Release a pending move only if the exact original root still exists.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    CancelMove { name: String },
    /// Prepare a Snapshot from exact committed independent checkout heads.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Propose {
        name: String,
        #[arg(long = "ref", default_value = "main")]
        reference: ravel::refs::BranchName,
        /// Explain prospective pins and competing changes without preparing an intent.
        #[arg(long)]
        plan: bool,
        /// List mounted paths changed in each inspected checkout relative to its exact base.
        #[arg(long, requires = "plan")]
        paths: bool,
        /// Exact current Snapshot at the target Project ref.
        #[arg(long)]
        expect: ObjectId,
        /// Carry independent committed edits from this exact older workspace base.
        #[arg(long)]
        reconcile_from: Option<ObjectId>,
        /// Prepare a native merge for competing selected components; require an older base.
        #[arg(long, requires = "reconcile_from", conflicts_with = "plan")]
        merge_components: bool,
        /// Component merge author; defaults to RAVEL_AUTHOR_NAME.
        #[arg(long, requires = "merge_components")]
        author_name: Option<String>,
        /// Component merge author email; defaults to RAVEL_AUTHOR_EMAIL.
        #[arg(long, requires = "merge_components")]
        author_email: Option<String>,
        /// Carry only these exact writable component names or UUIDs; others keep their published pins.
        #[arg(long = "component")]
        components: Vec<String>,
        /// Also carry selected components' explicitly declared dependencies.
        #[arg(long, requires = "components")]
        include_dependencies: bool,
    },
    /// Project selected Git LFS payloads from one pinned view and approved offline store.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    MaterializeLfs {
        name: Option<String>,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        byte_budget: u64,
        /// Select a complete path under a component mount (repeatable).
        #[arg(long = "select", required = true)]
        paths: Vec<ravel::path::RepoPath>,
    },
    /// Write exact pinned component trees into a fresh directory.
    Materialize {
        name: Option<String>,
        #[arg(long)]
        into: PathBuf,
        #[arg(long = "component")]
        components: Vec<String>,
        #[arg(long, requires = "components")]
        include_dependencies: bool,
        /// Read exact mounted paths, one UTF-8 path per line.
        #[arg(long, conflicts_with_all = ["paths", "components", "include_dependencies"])]
        paths_from: Option<PathBuf>,
        /// Bound path manifest input bytes (default: 1 MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
        /// An exact Project mount or path beneath it. Can be repeated.
        #[arg(long = "select", conflicts_with_all = ["components", "include_dependencies"])]
        paths: Vec<ravel::path::RepoPath>,
        /// Keep checked links and their selected targets within each owner.
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        #[arg(long, conflicts_with_all = ["components", "include_dependencies"])]
        safe_links: bool,
    },
}
pub(super) fn run(
    cli: &crate::Cli,
    p: &Project,
    c: &WorkspaceCommand,
    out: &mut impl Write,
) -> io::Result<()> {
    match c {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::Provision {
            name,
            from,
            into,
            components,
            include_dependencies,
        } => writable(
            cli,
            out,
            p.provision_components(name, from, into, components, *include_dependencies)?,
        ),
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::ResumeProvision { name } => writable(cli, out, p.resume_workspace(name)?),
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::Move { name, into } => {
            writable(cli, out, p.move_writable_workspace(name, into)?)
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::CancelMove { name } => {
            p.cancel_writable_workspace_move(name)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"cancelled_move":name}))
            } else {
                writeln!(
                    out,
                    "Cancelled workspace move for {name}; no files were changed."
                )
            }
        }

        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::Propose {
            name,
            reference,
            plan,
            paths,
            expect,
            reconcile_from,
            merge_components,
            author_name,
            author_email,
            components,
            include_dependencies,
        } => {
            if *paths && !*plan {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--paths is only available with --plan",
                ));
            }
            if *merge_components
                && (*plan || reconcile_from.is_none() || reconcile_from == &Some(*expect))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--merge-components requires a distinct --reconcile-from and cannot be used with --plan",
                ));
            }
            if !*merge_components && (author_name.is_some() || author_email.is_some()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "component merge identity requires --merge-components",
                ));
            }
            let from = reconcile_from.unwrap_or(*expect);
            let scope = ravel::project_workspace::WorkspaceProposalScope {
                components,
                include_dependencies: *include_dependencies,
            };
            if *plan {
                let proof = p.plan_workspace_proposal_profile(
                    name, reference, *expect, from, scope, *paths,
                )?;
                if cli.json {
                    writeln!(
                        out,
                        "{}",
                        json!({"schema":1,"workspace_proposal_plan":proof})
                    )
                } else {
                    writeln!(
                        out,
                        "Workspace {} against {}: {} carried components, {} conflicts. No intent prepared.",
                        proof.workspace_name,
                        proof.published_snapshot,
                        proof.carried_components,
                        proof.conflicts
                    )?;
                    for row in proof.components {
                        use ravel::project_workspace::WorkspaceProposalDisposition::*;
                        let status = match row.disposition {
                            NotSelected => "not selected",
                            PinnedOnly => "pinned only",
                            Unchanged => "unchanged",
                            UpstreamOnly => "updated upstream",
                            AlreadyPublished => "already published",
                            Carry => "carry local Commit",
                            Conflict => "conflicting component heads",
                        };
                        writeln!(out, "{}: {status}", row.name)?;
                        if let Some(paths) = &row.changed_paths {
                            for path in paths {
                                writeln!(out, "  {}", path.escape_debug())?;
                            }
                        }
                    }
                    Ok(())
                }
            } else {
                crate::cli_snapshot::output_intent(
                    cli,
                    out,
                    &p.propose_workspace_scoped_with_merge(
                        name,
                        reference,
                        *expect,
                        from,
                        scope,
                        if *merge_components {
                            Some(crate::identity(
                                author_name.as_deref(),
                                author_email.as_deref(),
                            )?)
                        } else {
                            None
                        },
                    )?,
                )
            }
        }
        WorkspaceCommand::Create { name, from } => one(cli, out, &p.create_workspace(name, from)?),
        WorkspaceCommand::Open { name } => one(cli, out, &p.select_workspace(name)?),
        WorkspaceCommand::Repin { name, expect, from } => {
            one(cli, out, &p.repin_workspace(name, *expect, from)?)
        }
        WorkspaceCommand::Close { name } => {
            p.close_workspace(name)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"closed":name}))
            } else {
                writeln!(
                    out,
                    "Closed Project workspace {name}; component files were not changed."
                )
            }
        }
        WorkspaceCommand::Compare {
            from,
            to,
            layout_only,
            patch,
            name_only,
            paths,
            paths_from,
            paths_byte_budget,
        } => {
            use ravel::project_diff::{WorkspaceCompareScope, WorkspaceComparison};
            let result = if let Some(manifest) = paths_from {
                p.compare_pinned_workspace_paths_manifest(
                    from,
                    to,
                    crate::open_literal_manifest(manifest)?,
                    paths_byte_budget.unwrap_or(1 << 20),
                )?
            } else if *name_only {
                p.compare_pinned_workspace_paths(from, to, paths)?
            } else {
                let scope = if *layout_only {
                    WorkspaceCompareScope::Layout
                } else {
                    WorkspaceCompareScope::Files { patch: *patch }
                };
                p.compare_pinned_workspaces(from, to, scope)?
            };
            if cli.json {
                #[derive(serde::Serialize)]
                struct Output {
                    schema: u8,
                    workspace_diff: WorkspaceComparison,
                }
                serde_json::to_writer(
                    &mut *out,
                    &Output {
                        schema: 1,
                        workspace_diff: result,
                    },
                )
                .map_err(io::Error::other)?;
                return writeln!(out);
            }
            writeln!(
                out,
                "{} ({}) -> {} ({}); {} changed pins",
                result.from.name,
                result.from.snapshot,
                result.to.name,
                result.to.snapshot,
                result.pins.len()
            )?;
            if let Some(config) = result.manifest_change {
                writeln!(out, "  Manifest {} -> {}", config.before, config.after)?;
                if !config.project_fields.is_empty() {
                    writeln!(
                        out,
                        "    Project fields: {}",
                        config.project_fields.join(", ")
                    )?;
                }
                for row in config.components {
                    writeln!(
                        out,
                        "    {} {}: {}",
                        row.component,
                        row.kind,
                        row.fields.join(", ")
                    )?;
                }
            }
            if let Some(files) = result.files {
                crate::print_diff_rows(out, files.paths)?;
            } else if let Some(diff) = result.path_diff {
                writeln!(
                    out,
                    "  {} changed paths; file bodies were not read.",
                    diff.paths.len()
                )?;
                for path in diff.paths {
                    writeln!(out, "    {}", path.escape_debug())?;
                }
            } else {
                writeln!(
                    out,
                    "  Layout only; component file contents were not inspected."
                )?;
            }
            Ok(())
        }
        WorkspaceCommand::List { limit, after } => {
            let (rows, next_after) = match limit {
                Some(limit) => {
                    let page = p.workspace_page(after.as_deref(), *limit)?;
                    (page.workspaces, page.next_after)
                }
                None => (p.workspaces()?, None),
            };
            if cli.json {
                let mut result =
                    json!({"schema":1,"workspaces":rows.iter().map(row).collect::<Vec<_>>()});
                if limit.is_some() {
                    result["next_after"] = json!(next_after);
                }
                writeln!(out, "{result}")
            } else {
                for v in rows {
                    one(cli, out, &v)?;
                }
                if let (Some(limit), Some(name)) = (limit, next_after) {
                    writeln!(out, "More views: use --limit {limit} --after {name}")?;
                }
                Ok(())
            }
        }
        WorkspaceCommand::Status {
            name,
            paths,
            paths_from,
            paths_byte_budget,
        } => {
            let v = p.workspace(name.as_deref())?;
            let scoped = if let Some(input) = paths_from {
                Some(p.workspace_view_status_manifest(
                    &v,
                    crate::open_literal_manifest(input)?,
                    paths_byte_budget.unwrap_or(1 << 20),
                )?)
            } else if paths.is_empty() {
                None
            } else {
                Some(p.workspace_view_status_under(&v, paths)?)
            };
            let (status, selected) = if let Some(scoped) = scoped {
                (scoped.components, Some(scoped.selected_prefixes))
            } else {
                (p.workspace_view_status(&v)?, None)
            };
            if cli.json {
                let mut report = json!({"schema":1,"workspace":row(&v),"components":status});
                if let Some(selected) = selected {
                    report["selected_prefixes"] = json!(selected);
                }
                writeln!(out, "{report}")
            } else {
                one(cli, out, &v)?;
                if let Some(selected) = selected {
                    writeln!(out, "Inspecting {selected} literal mounted prefixes only.")?;
                }
                for r in status {
                    if r.pinned_only {
                        writeln!(out, "{}: pinned {}; not checked out", r.name, r.pinned)?;
                        continue;
                    }
                    if let Some(problem) = &r.issue {
                        writeln!(
                            out,
                            "{}: unavailable; pinned {} ({problem})",
                            r.name, r.pinned
                        )?;
                        continue;
                    }
                    writeln!(
                        out,
                        "{}: {} pending paths; pinned {}{}{}",
                        r.name,
                        r.paths.len(),
                        r.pinned,
                        workspace_direction(&r),
                        r.checkout
                            .as_ref()
                            .map(|p| format!("; checkout {}", p.display()))
                            .unwrap_or_default(),
                    )?;
                }
                Ok(())
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        WorkspaceCommand::MaterializeLfs {
            name,
            into,
            store,
            byte_budget,
            paths,
        } => {
            let view = p.workspace(name.as_deref())?;
            let result = p.materialize_lfs_paths(
                &SnapshotSelector::Id(view.snapshot),
                paths,
                store,
                into,
                *byte_budget,
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"project_lfs_export":result}))
            } else {
                writeln!(
                    out,
                    "Projected {} verified Git LFS bytes from Project Snapshot {}.",
                    result.payload_bytes, result.export.snapshot
                )
            }
        }
        WorkspaceCommand::Materialize {
            name,
            into,
            components,
            include_dependencies,
            paths,
            paths_from,
            paths_byte_budget,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            safe_links,
        } => {
            let v = p.workspace(name.as_deref())?;
            let pinned = SnapshotSelector::Id(v.snapshot);
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            if *safe_links && paths_from.is_none() && paths.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--safe-links requires --select or --paths-from for scoped exports",
                ));
            }
            if let Some(source) = paths_from {
                if !paths.is_empty() || !components.is_empty() || *include_dependencies {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--paths-from excludes --select, --component, and --include-dependencies",
                    ));
                }
                let budget = paths_byte_budget.unwrap_or(1 << 20);
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                let export = if *safe_links {
                    p.materialize_path_manifest_with_safe_links(&pinned, source, budget, into)?
                } else {
                    p.materialize_path_manifest(&pinned, source, budget, into)?
                };
                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                let export = p.materialize_path_manifest(&pinned, source, budget, into)?;
                return if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"workspace_export":export}))
                } else {
                    let proof = export.manifest_selection.as_ref().ok_or_else(|| {
                        io::Error::other("verified path manifest lost its selection identity")
                    })?;
                    writeln!(
                        out,
                        "Exported {} exact Project path selectors from {} (selection {}).",
                        proof.paths, export.snapshot, proof.selection,
                    )
                };
            }
            if !paths.is_empty() {
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                let export = if *safe_links {
                    p.materialize_paths_with_safe_links(&pinned, paths, into)?
                } else {
                    p.materialize_paths(&pinned, paths, into)?
                };
                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                let export = p.materialize_paths(&pinned, paths, into)?;
                return if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"workspace_export":export}))
                } else {
                    writeln!(
                        out,
                        "Exported {} selected Project paths from exact Snapshot {}.",
                        export.selected_paths.len(),
                        export.snapshot,
                    )
                };
            }
            if !components.is_empty() {
                let m = p.materialize_components(
                    &SnapshotSelector::Id(v.snapshot),
                    components,
                    *include_dependencies,
                    into,
                )?;
                return if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"sparse_export":m}))
                } else {
                    writeln!(
                        out,
                        "Exported {} selected component trees and {} files from {}.",
                        m.components.len(),
                        m.files,
                        m.snapshot
                    )
                };
            }
            let m = p.materialize_snapshot(&SnapshotSelector::Id(v.snapshot), into)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"materialized":m}))
            } else {
                writeln!(
                    out,
                    "Materialized {} component trees and {} files from {}.",
                    m.components, m.files, m.snapshot
                )
            }
        }
    }
}
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn writable(
    cli: &crate::Cli,
    out: &mut impl Write,
    workspace: ravel::project_workspace::WritableWorkspace,
) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"workspace":workspace}))
    } else {
        writeln!(
            out,
            "Provisioned {} independent checkouts in {}.",
            workspace.components.len(),
            workspace.root.display()
        )?;
        for (name, path) in workspace.components {
            writeln!(out, "  {} {}", name, path.display())?;
        }
        Ok(())
    }
}

fn row(v: &WorkspaceView) -> serde_json::Value {
    json!({"id":v.id,"name":v.name,"snapshot":v.snapshot.to_string(),"active":v.active})
}
fn one(cli: &crate::Cli, out: &mut impl Write, v: &WorkspaceView) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"workspace":row(v)}))
    } else {
        writeln!(
            out,
            "{}{} {} ({})",
            if v.active { "* " } else { "" },
            v.name,
            v.snapshot,
            v.id
        )
    }
}
fn workspace_direction(row: &ravel::project_workspace::WorkspaceComponent) -> String {
    if let Some(relation) = row.head_relation {
        format!("; {}", relation.label())
    } else if let Some(reason) = row.ancestry_issue.as_ref().or(row.issue.as_ref()) {
        format!(
            "; checkout direction unavailable ({})",
            reason.escape_debug()
        )
    } else {
        String::new()
    }
}

pub(super) fn smartlog(
    cli: &crate::Cli,
    p: &Project,
    out: &mut impl Write,
    source: &SnapshotSelector,
    limit: usize,
) -> io::Result<()> {
    let snap = p.resolve_snapshot(source)?;
    let manifests = p.snapshot_manifest(snap.manifest)?;
    let components = p.workspace_status(&snap)?;
    let snapshots:Vec<_>=p.snapshots(limit)?.into_iter().map(|s|json!({"id":s.id.to_string(),
        "parents":s.parents.iter().map(ToString::to_string).collect::<Vec<_>>(),"content":s.content.to_string()})).collect();
    let changes: Vec<_> = p
        .change_sets(limit)?
        .into_iter()
        .map(|s| {
            json!({"id":s.id,"name":s.name,"phase":s.phase,
        "base":s.base.to_string(),"published":s.published.map(|p|p.to_string())})
        })
        .collect();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"project":manifests.manifest.name,
        "selected":snap.id.to_string(),"components":components,"snapshots":snapshots,"change_sets":changes})
        )
    } else {
        writeln!(out, "{} @ {}", manifests.manifest.name, snap.id)?;
        for c in components {
            writeln!(
                out,
                "  {} pinned {} ({} pending paths){}",
                c.name,
                c.pinned,
                c.paths.len(),
                workspace_direction(&c),
            )?;
        }
        for s in snapshots {
            writeln!(out, "  Snapshot {}", s["id"].as_str().unwrap_or_default())?;
        }
        for s in changes {
            writeln!(
                out,
                "  Change Set {}",
                s["name"].as_str().unwrap_or_default()
            )?;
        }
        Ok(())
    }
}
