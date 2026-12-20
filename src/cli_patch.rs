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
        /// Wrap the same verified patch in one bounded compressed frame.
        #[arg(long)]
        compact: bool,
    },
    /// Verify and stage a patch against the exact active tip; leave files untouched.
    Stage {
        file: PathBuf,
        #[arg(long)]
        expect: Revision,
        /// Verify the patch and preimages without changing the index or object pool.
        #[arg(long)]
        check: bool,
    },
}

pub(super) fn run(cli: &crate::Cli, command: &PatchCommand) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let mut out = io::stdout().lock();
    match command {
        PatchCommand::Create {
            from,
            to,
            into,
            compact,
            paths,
        } => {
            let result = if !paths.is_empty() {
                repo.write_patch_under(from, to, into, paths, *compact)?
            } else if *compact {
                repo.write_compact_patch(from, to, into)?
            } else {
                repo.write_patch(from, to, into)?
            };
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
        PatchCommand::Stage {
            file,
            expect,
            check,
        } => {
            let result = repo.stage_patch(file, expect, *check)?;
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
