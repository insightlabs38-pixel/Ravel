use clap::Args;
#[cfg(unix)]
use ravel::object::ObjectId;
use ravel::{replay::ReplaySource, selector::Revision};
use serde_json::json;
use std::io;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use uuid::Uuid;

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("replay_action").args(["source","proceed","abort","pending"]).required(true).multiple(false)))]
pub(super) struct CherryPickArgs {
    source: Option<Revision>,
    #[arg(long, requires = "source")]
    mainline: Option<usize>,
    #[arg(long, requires = "source")]
    committer_name: Option<String>,
    #[arg(long, requires = "source")]
    committer_email: Option<String>,
    #[arg(long = "continue")]
    proceed: bool,
    #[arg(long)]
    abort: bool,
    #[arg(long)]
    pending: bool,
}

#[cfg(not(unix))]
pub(super) fn run(_: &crate::Cli, _: &CherryPickArgs) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "writable cherry-pick is not qualified on this platform",
    ))
}

#[cfg(unix)]
pub(super) fn run(cli: &crate::Cli, args: &CherryPickArgs) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let any = repo.pending_switch()?;
    if let Some(source) = &args.source {
        if any.is_some() || repo.pending_merge()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "finish or cancel the pending worktree operation first",
            ));
        }
        let who = crate::identity(
            args.committer_name.as_deref(),
            args.committer_email.as_deref(),
        )?;
        let Some(ready) = repo.prepare_cherry_pick(source, args.mainline, who)? else {
            return outcome(cli, "unchanged", None, None, None);
        };
        repo.apply_pending_switch(ready.operation)?;
        return outcome(
            cli,
            "completed",
            Some(ready.operation),
            Some(ready.resulting_commit),
            Some(ready.source),
        );
    }
    let current = any.filter(|p| p.plan.replay_source().is_some());
    if args.pending {
        return match current {
            None => outcome(cli, "none", None, None, None),
            Some(p) => outcome(
                cli,
                if p.applying { "applying" } else { "prepared" },
                Some(p.operation),
                Some(p.plan.new_tip),
                p.plan.replay_source(),
            ),
        };
    }
    let p =
        current.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no pending cherry-pick"))?;
    if args.abort {
        if !repo.cancel_prepared_switch(p.operation)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "cherry-pick is already applying; continue it instead",
            ));
        }
        return outcome(
            cli,
            "aborted",
            Some(p.operation),
            None,
            p.plan.replay_source(),
        );
    }
    if !args.proceed {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "choose --continue or --abort",
        ));
    }
    repo.apply_pending_switch(p.operation)?;
    outcome(
        cli,
        "completed",
        Some(p.operation),
        Some(p.plan.new_tip),
        p.plan.replay_source(),
    )
}

#[cfg(unix)]
fn outcome(
    cli: &crate::Cli,
    phase: &str,
    operation: Option<Uuid>,
    commit: Option<ObjectId>,
    source: Option<ReplaySource>,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"phase":phase,"operation":operation,
            "commit":commit.map(|id|id.to_string()),"replay":source.map(replay_json)})
        )
    } else if let Some(commit) = commit {
        writeln!(out, "Cherry-pick {phase}: {commit}")
    } else {
        writeln!(out, "Cherry-pick {phase}.")
    }
}

pub(super) fn replay_json(source: ReplaySource) -> serde_json::Value {
    json!({"source":source.commit.to_string(),"parent":source.parent.map(|id|id.to_string())})
}
