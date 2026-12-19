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
    /// Restore a native bundle into a fresh repository.
    Restore {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
}
pub(super) fn run(cli: &crate::Cli, command: &BundleCommand) -> io::Result<()> {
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
    };
    let mut out = io::stdout().lock();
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
