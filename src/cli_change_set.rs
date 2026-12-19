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
    Show {
        change_set: String,
    },
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Validate structure, source pins and object closure; does not run CI.
    Validate {
        change_set: String,
    },
    /// Review the frozen file changes at their exact published Project mounts.
    Diff {
        change_set: String,
        /// Include bounded per-line edits in the review.
        #[arg(long)]
        patch: bool,
    },
    /// Explain task impact from the frozen Change Set without preparing it or running CI.
    Impact {
        change_set: String,
        pipeline: RepoPath,
        #[arg(long)]
        component: String,
    },
    Prepare {
        change_set: String,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
    },
    Publish {
        change_set: String,
        #[arg(long = "ref", default_value = "main")]
        reference: BranchName,
    },
    Abort {
        change_set: String,
    },
}

pub(super) fn run(
    cli: &crate::Cli,
    p: &Project,
    command: &ChangeSetCommand,
    out: &mut impl Write,
) -> io::Result<()> {
    match command {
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
            if cli.json {
                #[derive(serde::Serialize)]
                struct Output<'a> {
                    schema: u8,
                    review: &'a ravel::change_sets::ChangeSetDiff,
                }
                serde_json::to_writer(
                    &mut *out,
                    &Output {
                        schema: 1,
                        review: &review,
                    },
                )
                .map_err(io::Error::other)?;
                writeln!(out)
            } else {
                writeln!(
                    out,
                    "{}: {} paths across {} exact component revisions.",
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
fn row(set: &ChangeSet) -> Value {
    let members:Vec<_>=set.members.iter().map(|m|json!({"component":m.component,"repository":m.repository,
        "change":m.change,"revision":m.revision.to_string(),"old_commit":m.old_commit.to_string(),"proposed_commit":m.proposed_commit.to_string()})).collect();
    json!({"id":set.id,"name":set.name,"description":set.description,"base":set.base.to_string(),"selection":set.selection.to_string(),
        "phase":set.phase,"operation":set.operation,"published":set.published.map(|id|id.to_string()),"members":members})
}
fn invalid(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}
