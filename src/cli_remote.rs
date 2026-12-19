use clap::Subcommand;
use ravel::{local_remote::LocalRemote, object::ObjectId, refs::BranchName, selector::Revision};
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
#[derive(Subcommand)]
pub(super) enum RemoteCommand {
    Init {
        path: PathBuf,
    },
    List {
        path: PathBuf,
    },
    /// Publish a fast-forward at the expected ref (omit --expect for a new ref).
    Push {
        path: PathBuf,
        #[arg(long, default_value = "@")]
        from: Revision,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        expect: Option<ObjectId>,
    },
    /// Receive into a new inactive tracking branch without editing files.
    Fetch {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        into: BranchName,
        #[arg(long)]
        base: Option<ObjectId>,
    },
    /// Restore and verify a working clone into a fresh location.
    Clone {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        into: PathBuf,
    },
    /// Apply a guarded fast-forward to the active worktree.
    Pull {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
}
pub(super) fn run(cli: &crate::Cli, c: &RemoteCommand) -> io::Result<()> {
    let result = match c {
        RemoteCommand::Init { path } => {
            let remote = LocalRemote::initialize(path)?;
            json!({"schema":1,"root":remote.root()})
        }
        RemoteCommand::List { path } => {
            let rows: Vec<_> = LocalRemote::open(path)?
                .branches()?
                .into_iter()
                .map(|(branch, head)| json!({"branch":branch.as_str(),"head":head.to_string()}))
                .collect();
            json!({"schema":1,"branches":rows})
        }
        RemoteCommand::Push {
            path,
            from,
            branch,
            expect,
        } => {
            json!({"schema":1,"transfer":LocalRemote::open(path)?.push(&crate::repository_at(cli)?,from,branch,*expect)?})
        }
        RemoteCommand::Fetch {
            path,
            branch,
            into,
            base,
        } => {
            json!({"schema":1,"transfer":LocalRemote::open(path)?.fetch(branch,&crate::repository_at(cli)?,into,*base)?})
        }
        RemoteCommand::Clone { path, branch, into } => {
            json!({"schema":1,"transfer":LocalRemote::open(path)?.clone_to(branch,into)?})
        }
        RemoteCommand::Pull { path, branch } => {
            #[cfg(unix)]
            {
                json!({"schema":1,"commit":LocalRemote::open(path)?.pull_fast_forward(branch,&crate::repository_at(cli)?)?.to_string()})
            }
            #[cfg(not(unix))]
            {
                let _ = (path, branch);
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "fast-forward worktree pull is not qualified on this platform",
                ));
            }
        }
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{result}")
    } else if let Some(transfer) = result.get("transfer") {
        writeln!(
            out,
            "Transferred {} objects for {}",
            transfer["objects"],
            transfer["commit"].as_str().unwrap_or_default()
        )
    } else if let Some(rows) = result["branches"].as_array() {
        for row in rows {
            writeln!(
                out,
                "{} {}",
                row["branch"].as_str().unwrap_or_default(),
                row["head"].as_str().unwrap_or_default()
            )?;
        }
        Ok(())
    } else if let Some(commit) = result["commit"].as_str() {
        writeln!(out, "Active commit {commit}")
    } else {
        writeln!(
            out,
            "Initialized filesystem remote {}",
            result["root"].as_str().unwrap_or_default()
        )
    }
}
