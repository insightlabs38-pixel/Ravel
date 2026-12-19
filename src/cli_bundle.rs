use clap::Subcommand;
use ravel::selector::Revision;
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
#[derive(Subcommand)]
pub(super) enum BundleCommand {
    /// Export one exact native commit and its complete reachable history.
    Write {
        #[arg(default_value = "@")]
        revision: Revision,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        base: Option<Revision>,
    },
    /// Receive verified objects on a new inactive branch.
    Receive {
        input: PathBuf,
        #[arg(long)]
        branch: ravel::refs::BranchName,
        #[arg(long)]
        expect_base: Option<ravel::object::ObjectId>,
    },
    /// Deep-check a full backup by restoring it in disposable scratch.
    Verify {
        input: PathBuf,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Full backup at the root of an incremental chain.
        #[arg(long)]
        base: Option<PathBuf>,
        /// Later increments in the exact order they will be restored.
        #[arg(long, requires = "base")]
        then: Vec<PathBuf>,
    },
    /// Restore a native bundle into a fresh repository.
    Restore {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
}
pub(super) fn run(cli: &crate::Cli, command: &BundleCommand) -> io::Result<()> {
    if let BundleCommand::Verify {
        input,
        scratch,
        base: Some(base),
        then,
    } = command
    {
        let inputs: Vec<_> = std::iter::once(input)
            .chain(then)
            .map(PathBuf::as_path)
            .collect();
        let chain =
            ravel::backup_verify::verify_repository_chain(base, &inputs, scratch.as_deref())?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"chain":chain,"verified_in_scratch":true})
            )
        } else {
            let head = chain.increments.last().expect("nonempty verified chain");
            writeln!(
                out,
                "Verified base {} and {} increments through {} in disposable scratch.",
                chain.base.commit,
                chain.increments.len(),
                head.commit
            )
        };
    }
    let receipt = match command {
        BundleCommand::Write {
            revision,
            into,
            base,
        } => crate::repository_at(cli)?.write_bundle_from(revision, base.as_ref(), into)?,
        BundleCommand::Receive {
            input,
            branch,
            expect_base,
        } => crate::repository_at(cli)?.receive_bundle(input, branch, *expect_base)?,
        BundleCommand::Restore { input, into } => ravel::bundle::restore(input, into)?,
        BundleCommand::Verify { input, scratch, .. } => {
            ravel::backup_verify::verify_repository_archive(input, scratch.as_deref())?
        }
    };
    let mut out = io::stdout().lock();
    if matches!(command, BundleCommand::Verify { .. }) {
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"bundle":receipt,"verified_in_scratch":true})
            )
        } else {
            writeln!(
                out,
                "Verified full bundle {} in disposable scratch ({} objects).",
                receipt.commit, receipt.objects
            )
        };
    }
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"bundle":receipt}))
    } else {
        writeln!(
            out,
            "{}: {} objects, {} payload bytes",
            receipt.commit, receipt.objects, receipt.payload_bytes
        )
    }
}
