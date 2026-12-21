use clap::Subcommand;
use ravel::selector::Revision;
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};

#[derive(Subcommand)]
pub(super) enum PatchCommand {
    /// Save exact file changes between two committed revisions.
    Create {
        #[arg(long)]
        from: Revision,
        #[arg(long)]
        to: Revision,
        #[arg(long)]
        into: PathBuf,
        /// Limit the patch to a literal file or directory; repeat for more paths.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Maximum decoded replacement Blob bytes; defaults to 2 GiB.
        #[arg(long)]
        payload_byte_budget: Option<u64>,
        /// Include full explicit file/directory changes at selected roots.
        #[arg(long)]
        topology: bool,
        /// Wrap the same verified patch in one bounded compressed frame.
        #[arg(long)]
        compact: bool,
    },
    /// Create an unregistered, editable copy of selected paths from one exact revision.
    Slice {
        #[arg(long)]
        from: Revision,
        #[arg(long, required_unless_present = "paths_from")]
        path: Vec<ravel::path::RepoPath>,
        /// Read literal repository paths, one per line; "-" reads stdin.
        #[arg(long, conflicts_with = "path")]
        paths_from: Option<PathBuf>,
        /// Treat an absent selected path as one reserved new file under an existing directory.
        #[arg(long)]
        allow_missing: bool,
        /// Maximum manifest bytes (default one MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
        #[arg(long)]
        into: PathBuf,
        /// Include exact base metadata for capture without the original repository.
        /// Ancestor trees can reveal names outside the selection, but not their content.
        #[arg(long)]
        portable: bool,
    },
    /// Turn edits in a slice into an exact native patch without staging or publishing.
    CaptureSlice {
        slice: PathBuf,
        /// The exact selection ID printed when the slice was created.
        #[arg(long)]
        expect_slice: ravel::object::ObjectId,
        #[arg(long)]
        into: PathBuf,
        /// Intentionally include deleted files from the recorded selection.
        #[arg(long)]
        include_removals: bool,
        #[arg(long)]
        compact: bool,
        /// Explicitly capture file/directory changes as exact structural edits.
        #[arg(long)]
        topology: bool,
        /// Use the retained base witness without opening any source repository.
        #[arg(long)]
        offline: bool,
    },
    /// Send exact editable paths from several independently pinned Project components.
    ProjectSlice {
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
        /// Exact component name and relative path; repeat for more paths or components.
        #[arg(long, required_unless_present = "paths_from", value_parser = component_path)]
        scope: Vec<Scope>,
        /// Read literal Project-mounted paths, one per line; "-" reads stdin.
        #[arg(long, conflicts_with = "scope")]
        paths_from: Option<PathBuf>,
        /// Treat an absent selected path as one reserved new file under an existing directory.
        #[arg(long)]
        allow_missing: bool,
        /// Maximum manifest bytes (default one MiB).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
        #[arg(long)]
        into: PathBuf,
    },
    /// Capture a Project's changed slices offline as independent native patches.
    CaptureProjectSlice {
        slice: PathBuf,
        #[arg(long)]
        expect_slice: ravel::object::ObjectId,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        include_removals: bool,
        #[arg(long)]
        compact: bool,
        /// Explicitly capture file/directory changes in the selected components.
        #[arg(long)]
        topology: bool,
    },
    /// Verify every pinned component patch against an exact recipient Project Snapshot.
    CheckProjectSet {
        directory: PathBuf,
        #[arg(long)]
        expect_set: ravel::object::ObjectId,
        #[arg(long)]
        snapshot: ravel::snapshots::SnapshotSelector,
    },
    /// Prepare one exact Project Snapshot from a portable patch set; do not move owner refs.
    PrepareProjectSet {
        directory: PathBuf,
        #[arg(long)]
        expect_set: ravel::object::ObjectId,
        #[arg(long)]
        expect: ravel::object::ObjectId,
        #[arg(long = "ref", default_value = "main")]
        reference: ravel::refs::BranchName,
        #[arg(short, long)]
        message: String,
        #[arg(long)]
        author_name: Option<String>,
        #[arg(long)]
        author_email: Option<String>,
        /// Total decoded replacement bytes across all component patches; defaults to 2 GiB.
        #[arg(long)]
        payload_byte_budget: Option<u64>,
        /// Carry checked edits to a proven descendant with matching exact preimages.
        #[arg(long)]
        retarget: bool,
    },
    /// Verify and stage a patch against the exact active tip; leave files untouched.
    Stage {
        file: PathBuf,
        #[arg(long)]
        expect: Revision,
        /// Verify the patch and preimages without changing the index or object pool.
        #[arg(long)]
        check: bool,
        /// Validate selected immutable paths without scanning all unrelated trees.
        #[arg(long)]
        selected_only: bool,
        /// Require this independently received logical patch identity.
        #[arg(long)]
        expect_patch: Option<ravel::object::ObjectId>,
        /// Maximum decoded replacement Blob bytes; defaults to 2 GiB.
        #[arg(long)]
        payload_byte_budget: Option<u64>,
    },
}

type Scope = (String, ravel::path::RepoPath);

fn component_path(input: &str) -> Result<Scope, String> {
    let (name, path) = input.split_once(':').ok_or("expected COMPONENT:PATH")?;
    if name.is_empty() {
        return Err("expected a nonempty component name".into());
    }
    let path = path
        .parse()
        .map_err(|e: ravel::path::InvalidRepoPath| e.to_string())?;
    Ok((name.into(), path))
}

pub(super) fn run(cli: &crate::Cli, command: &PatchCommand) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match command {
        PatchCommand::Create {
            from,
            to,
            into,
            compact,
            paths,
            payload_byte_budget,
            topology,
        } => {
            let repo = crate::repository_at(cli)?;
            let result = repo.write_patch_with_options(
                from,
                to,
                into,
                ravel::patch::PatchWriteOptions {
                    paths,
                    compact: *compact,
                    topology: *topology,
                    payload_byte_budget: *payload_byte_budget,
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"patch":result}))
            } else {
                writeln!(
                    out,
                    "Wrote {} exact file changes to {}.",
                    result.paths,
                    into.display()
                )
            }
        }
        PatchCommand::Slice {
            from,
            path,
            paths_from,
            paths_byte_budget,
            allow_missing,
            into,
            portable,
        } => {
            let repo = crate::repository_at(cli)?;
            let result = if let Some(manifest) = paths_from {
                repo.create_edit_slice_manifest(
                    from,
                    crate::open_literal_manifest(manifest)?,
                    paths_byte_budget.unwrap_or(1 << 20),
                    into,
                    *portable,
                    *allow_missing,
                )?
            } else if *allow_missing {
                repo.create_edit_slice_with_absent_paths(from, path, into, *portable)?
            } else {
                repo.create_edit_slice(from, path, into, *portable)?
            };
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"edit_slice":result}))
            } else {
                writeln!(
                    out,
                    "Materialized editable slice {} of {} in {}.",
                    result.id,
                    result.base,
                    into.join("files").display()
                )
            }
        }
        PatchCommand::CaptureSlice {
            slice,
            expect_slice,
            into,
            include_removals,
            compact,
            offline,
            topology,
        } => {
            let repo = (!*offline).then(|| crate::repository_at(cli)).transpose()?;
            let result = ravel::repository::Repository::capture_slice_with_options(
                repo.as_ref(),
                slice,
                *expect_slice,
                into,
                ravel::patch::EditCaptureOptions {
                    include_removals: *include_removals,
                    compact: *compact,
                    topology: *topology,
                },
            )?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"patch":result,"synthetic_target":true})
                )
            } else {
                writeln!(
                    out,
                    "Captured {} exact edits. Nothing staged or published.",
                    result.paths
                )
            }
        }
        PatchCommand::ProjectSlice {
            snapshot,
            scope,
            paths_from,
            paths_byte_budget,
            allow_missing,
            into,
        } => {
            let at = cli.at.clone().map_or_else(std::env::current_dir, Ok)?;
            let project = crate::cli_project::project_at(&at)?;
            let result = if let Some(manifest) = paths_from {
                project.create_project_edit_slice_manifest(
                    snapshot,
                    crate::open_literal_manifest(manifest)?,
                    paths_byte_budget.unwrap_or(1 << 20),
                    into,
                    *allow_missing,
                )?
            } else {
                project.create_project_edit_slice_with_absent_paths(
                    snapshot,
                    scope,
                    into,
                    *allow_missing,
                )?
            };
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"project_edit_slice":result}))
            } else {
                writeln!(
                    out,
                    "Materialized portable Project edit slice {} in {}.",
                    result.id,
                    into.display()
                )
            }
        }
        PatchCommand::CaptureProjectSlice {
            slice,
            expect_slice,
            into,
            include_removals,
            compact,
            topology,
        } => {
            let result = ravel::project::Project::capture_project_edit_slice_with_options(
                slice,
                *expect_slice,
                into,
                ravel::patch::EditCaptureOptions {
                    include_removals: *include_removals,
                    compact: *compact,
                    topology: *topology,
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"project_patches":result}))
            } else {
                writeln!(
                    out,
                    "Captured Project patch set {} ({} component patches) in {}. Nothing staged or published.",
                    result.id,
                    result.receipt.patches.len(),
                    into.display()
                )
            }
        }
        PatchCommand::CheckProjectSet {
            directory,
            expect_set,
            snapshot,
        } => {
            let at = cli.at.clone().map_or_else(std::env::current_dir, Ok)?;
            let project = crate::cli_project::project_at(&at)?;
            let checked = project.check_project_patch_set(directory, *expect_set, snapshot)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"project_patch_preflight":checked})
                )
            } else {
                writeln!(
                    out,
                    "Verified {} independent component patches at {}. Nothing staged or published.",
                    checked.components.len(),
                    checked.target_snapshot
                )
            }
        }
        PatchCommand::PrepareProjectSet {
            directory,
            expect_set,
            expect,
            reference,
            message,
            author_name,
            author_email,
            payload_byte_budget,
            retarget,
        } => {
            let at = cli.at.clone().map_or_else(std::env::current_dir, Ok)?;
            let project = crate::cli_project::project_at(&at)?;
            let intent =
                project.prepare_project_patch_set(ravel::patch::ProjectPatchPreparation {
                    directory,
                    expected_set: *expect_set,
                    reference,
                    expected_snapshot: *expect,
                    author: crate::identity(author_name.as_deref(), author_email.as_deref())?,
                    message: message.as_bytes().to_vec(),
                    payload_byte_budget: *payload_byte_budget,
                    retarget: *retarget,
                })?;
            crate::cli_snapshot::output_intent(cli, &mut out, &intent)
        }
        PatchCommand::Stage {
            file,
            expect,
            check,
            selected_only,
            expect_patch,
            payload_byte_budget,
        } => {
            let repo = crate::repository_at(cli)?;
            let result = repo.stage_patch_with_options(
                file,
                expect,
                ravel::patch::PatchStageOptions {
                    check_only: *check,
                    selected_only: *selected_only,
                    expected_patch: *expect_patch,
                    payload_byte_budget: *payload_byte_budget,
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"result":result}))
            } else if *check {
                writeln!(
                    out,
                    "Verified {} exact file changes. Nothing staged.",
                    result.patch.paths
                )
            } else {
                writeln!(
                    out,
                    "Staged {} exact file changes. Working files unchanged.",
                    result.patch.paths
                )
            }
        }
    }
}
