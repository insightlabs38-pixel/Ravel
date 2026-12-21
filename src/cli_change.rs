use clap::Subcommand;
use ravel::{
    changes::{Change, ChangeRevision, ChangeSplit, RevisionCapture},
    object::ObjectId,
    path::RepoPath,
    selector::Revision,
};
use serde_json::{Value, json};
use std::io::{self, Write};

#[derive(Subcommand)]
pub(super) enum ChangeCommand {
    /// Create a named logical Change at an exact base commit.
    Create {
        name: String,
        /// Human description of the logical Change.
        #[arg(long)]
        description: String,
        #[arg(long, default_value = "@")]
        from: Revision,
    },
    /// Capture selected worktree paths directly, without touching the index.
    Revise {
        change: String,
        /// Capture this working file into the new revision; repeat as needed.
        #[arg(long)]
        path: Vec<RepoPath>,
        /// Record this path as removed in the new revision; repeat as needed.
        #[arg(long)]
        remove: Vec<RepoPath>,
        /// Refuse unless the Change's current revision is still this exact ID.
        #[arg(long)]
        expect: Option<ObjectId>,
        /// Message for the new revision.
        #[arg(long, short)]
        message: String,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Show exact selectable text hunks in a frozen Change revision.
    Hunks { revision: ObjectId, path: RepoPath },
    /// Derive two new Changes from exact file paths or selected text hunks.
    Split {
        change: String,
        #[arg(long)]
        revision: ObjectId,
        #[arg(long)]
        first: String,
        #[arg(long)]
        remainder: String,
        #[arg(long, required_unless_present = "hunk")]
        path: Vec<RepoPath>,
        /// One changed UTF-8 file to partition by its exact hunk IDs.
        #[arg(long, requires = "hunk")]
        hunk_file: Option<RepoPath>,
        /// Exact ID shown by change hunks; repeat to select more than one.
        #[arg(long, requires = "hunk_file")]
        hunk: Vec<ObjectId>,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Combine frozen Changes at the same exact base without changing ordinary refs.
    Combine {
        left: ObjectId,
        right: ObjectId,
        #[arg(long)]
        into: String,
        /// Allow the shared three-way planner to combine non-overlapping edits within a file.
        #[arg(long)]
        merge_content: bool,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Replay a frozen Change onto a descendant base as a new Change.
    Restack {
        revision: ObjectId,
        #[arg(long)]
        onto: Revision,
        #[arg(long)]
        into: String,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Explain the checked source revision of a derived Change, if present.
    Source { change: String },
    /// Inspect the current immutable revision of one Change.
    Show { change: String },
    /// List retained revisions, newest first.
    Log {
        change: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// List named Changes.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Rename a Change without changing its identity or revisions.
    Rename { change: String, name: String },
    /// Record a local review for the exact current revision.
    Review {
        change: String,
        #[arg(long)]
        revision: ObjectId,
        #[arg(long)]
        reviewer: String,
        #[arg(long)]
        decision: ravel::change_review::Decision,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Show current or historical exact-revision decisions.
    Reviews {
        change: String,
        #[arg(long)]
        revision: Option<ObjectId>,
    },
    /// Compare two immutable revisions in one logical Change.
    Compare {
        left: ObjectId,
        right: ObjectId,
        /// Compare the proposed changes by patch identity instead of their
        /// trees, so a rebased or restacked copy reads as the same patch.
        /// The two revisions may belong to different Changes.
        #[arg(long)]
        patch: bool,
    },
}

pub(super) fn run(cli: &crate::Cli, command: &ChangeCommand) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let mut out = io::stdout().lock();
    match command {
        ChangeCommand::Review {
            change,
            revision,
            reviewer,
            decision,
            reason,
        } => {
            let review =
                repo.record_change_review(change, *revision, reviewer, *decision, reason)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"review":review}))
            } else {
                writeln!(
                    out,
                    "Recorded {} by {} on exact revision {}",
                    review.decision, review.reviewer, review.revision
                )
            }
        }
        ChangeCommand::Reviews { change, revision } => {
            let review = repo.change_reviews(change, *revision)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"reviews":review}))
            } else {
                writeln!(
                    out,
                    "{}{}: {} approvals, {} change requests",
                    review.revision,
                    if review.current { "" } else { " (historical)" },
                    review.approvals,
                    review.changes_requested
                )
            }
        }
        ChangeCommand::Create {
            name,
            description,
            from,
        } => show(cli, &mut out, &repo.create_change(name, description, from)?),
        ChangeCommand::Show { change } => show(cli, &mut out, &repo.change(change)?),
        ChangeCommand::Rename { change, name } => {
            show(cli, &mut out, &repo.rename_change(change, name)?)
        }
        ChangeCommand::Revise {
            change,
            path,
            remove,
            expect,
            message,
            author_name,
            author_email,
        } => {
            let expected = match expect {
                Some(id) => *id,
                None => repo.change(change)?.current.id,
            };
            let author = crate::identity(author_name.as_deref(), author_email.as_deref())?;
            let revision = repo.revise_change(
                change,
                RevisionCapture {
                    include: path.clone(),
                    remove: remove.clone(),
                    author,
                    message: message.clone(),
                    expected,
                },
            )?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"revision":revision_json(&revision)})
                )
            } else {
                writeln!(
                    out,
                    "Change {} revision {} proposes {}",
                    revision.change, revision.id, revision.proposed
                )
            }
        }
        ChangeCommand::Hunks { revision, path } => {
            let plan = repo.change_hunk_plan(*revision, path)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"plan":plan}))?;
            } else {
                writeln!(out, "{} in {}:", plan.path, plan.revision)?;
                for hunk in plan.hunks {
                    writeln!(out, "{} at base line {}", hunk.id, hunk.base_line)?;
                    for (sign, lines) in [('-', hunk.removed), ('+', hunk.inserted)] {
                        for line in lines {
                            let text = line.strip_suffix('\n').unwrap_or(&line);
                            if !text.chars().any(|c| c.is_control() && c != '\t') {
                                writeln!(out, "{sign}{text}")?;
                                continue;
                            }
                            write!(out, "{sign}")?;
                            for character in text.chars() {
                                if character.is_control() && character != '\t' {
                                    write!(out, "{}", character.escape_default())?;
                                } else {
                                    write!(out, "{character}")?;
                                }
                            }
                            writeln!(out)?;
                        }
                    }
                }
            }
            Ok(())
        }
        ChangeCommand::Split {
            change,
            revision,
            first,
            remainder,
            path,
            hunk_file,
            hunk,
            author_name,
            author_email,
        } => {
            let committer = crate::identity(author_name.as_deref(), author_email.as_deref())?;
            let request = ChangeSplit {
                revision: *revision,
                selected: path.clone(),
                first: first.clone(),
                remainder: remainder.clone(),
                committer,
            };
            let result = if let Some(file) = hunk_file {
                repo.split_change_hunks(change, request, file, hunk)?
            } else {
                repo.split_change(change, request)?
            };
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"split":{
                    "source":result.source,"source_revision":result.source_revision.to_string(),
                    "first":change_json(&result.first),"remainder":change_json(&result.remainder),
                    "first_paths":result.first_paths,"remainder_paths":result.remainder_paths}})
                )
            } else {
                writeln!(
                    out,
                    "Derived {} ({} paths) and {} ({} paths) from {}.",
                    result.first.name,
                    result.first_paths,
                    result.remainder.name,
                    result.remainder_paths,
                    result.source_revision
                )
            }
        }
        ChangeCommand::Combine {
            left,
            right,
            into,
            merge_content,
            author_name,
            author_email,
        } => {
            let committer = crate::identity(author_name.as_deref(), author_email.as_deref())?;
            let result = if *merge_content {
                repo.combine_changes_merging_content(into, *left, *right, committer)?
            } else {
                repo.combine_changes(into, *left, *right, committer)?
            };
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"combined":{
                    "left":result.left.to_string(),"right":result.right.to_string(),
                    "change":change_json(&result.change),"paths":result.paths}})
                )
            } else {
                writeln!(
                    out,
                    "Combined {} and {} into {} ({} paths).",
                    result.left, result.right, result.change.name, result.paths
                )
            }
        }
        ChangeCommand::Restack {
            revision,
            onto,
            into,
            author_name,
            author_email,
        } => {
            let committer = crate::identity(author_name.as_deref(), author_email.as_deref())?;
            let result = repo.restack_change(into, *revision, onto, committer)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"restacked":{
                    "source":result.source.to_string(),"old_base":result.old_base.to_string(),
                    "onto":result.onto.to_string(),"change":change_json(&result.change)}})
                )
            } else {
                writeln!(
                    out,
                    "Restacked {} onto {} as {}.",
                    result.source, result.onto, result.change.name
                )
            }
        }
        ChangeCommand::Source { change } => {
            let result = repo.change_source(change)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"source":result}))
            } else if let Some(source) = result {
                if let Some(onto) = source.onto {
                    writeln!(
                        out,
                        "Restacked exact Change revision {} onto {}.",
                        source.revision, onto
                    )
                } else if let Some(other) = source.other {
                    writeln!(
                        out,
                        "Combined exact Change revisions {} and {}.",
                        source.revision, other.revision
                    )
                } else {
                    writeln!(
                        out,
                        "{} partition of Change {} revision {}.",
                        source.partition, source.change, source.revision
                    )
                }
            } else {
                writeln!(out, "This Change was created directly.")
            }
        }
        ChangeCommand::List { limit } => {
            let rows = repo.changes(*limit)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"changes":rows.iter().map(change_json).collect::<Vec<_>>()})
                )
            } else {
                for row in rows {
                    writeln!(out, "{} {} at {}", row.id, row.name, row.current.id)?;
                }
                Ok(())
            }
        }
        ChangeCommand::Log { change, limit } => {
            let rows = repo.change_log(change, *limit)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"revisions":rows.iter().map(revision_json).collect::<Vec<_>>()})
                )
            } else {
                for row in rows {
                    writeln!(out, "{} proposes {}", row.id, row.proposed)?;
                }
                Ok(())
            }
        }
        ChangeCommand::Compare {
            left,
            right,
            patch: true,
        } => {
            let report = repo.compare_revision_patches(*left, *right)?;
            if cli.json {
                return writeln!(out, "{}", json!({"schema":1,"patch_comparison":report}));
            }
            writeln!(
                out,
                "{}: {} kept, {} added, {} removed fragment(s){}",
                if report.same_patch {
                    "Same patch"
                } else {
                    "Different patch"
                },
                report.kept,
                report.added.len(),
                report.removed.len(),
                if report.base_changed {
                    "; the base changed"
                } else {
                    ""
                }
            )?;
            for (sign, rows) in [("+", &report.added), ("-", &report.removed)] {
                for row in rows.iter() {
                    writeln!(
                        out,
                        "{sign} {:?} {} (-{} +{})",
                        row.kind,
                        row.path.escape_debug(),
                        row.removed,
                        row.added
                    )?;
                }
            }
            Ok(())
        }
        ChangeCommand::Compare { left, right, .. } => {
            let left = repo.change_revision(*left)?;
            let right = repo.change_revision(*right)?;
            if left.change != right.change {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "compare expects revisions of the same Change",
                ));
            }
            let paths = repo.diff_commit(Some(left.proposed), right.proposed, false)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"left":left.id.to_string(),"right":right.id.to_string(),"paths":paths})
                )
            } else {
                for path in paths {
                    writeln!(out, "{:?} {}", path.kind, path.path.escape_debug())?;
                }
                Ok(())
            }
        }
    }
}
fn show(cli: &crate::Cli, out: &mut impl Write, change: &Change) -> io::Result<()> {
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"change":change_json(change)}))
    } else {
        writeln!(
            out,
            "{} ({})\nRevision {} proposes {}",
            change.name, change.id, change.current.id, change.current.proposed
        )
    }
}
fn change_json(change: &Change) -> Value {
    json!({"id":change.id,"name":change.name,"current":revision_json(&change.current)})
}
fn revision_json(revision: &ChangeRevision) -> Value {
    json!({"id":revision.id.to_string(),"change":revision.change,
        "previous":revision.previous.map(|id|id.to_string()),"base":revision.base.to_string(),
        "proposed":revision.proposed.to_string(),"description":revision.description})
}
