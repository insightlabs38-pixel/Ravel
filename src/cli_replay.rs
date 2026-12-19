use clap::Args;
use ravel::object::ObjectId;
use ravel::{replay::ReplaySource, selector::Revision};
use serde_json::json;
use std::io;
use std::io::Write;
#[cfg(any(unix, windows))]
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
    /// Choose an exact conflicting path with PATH=ours|theirs|base; repeat for every conflict.
    #[arg(long = "resolve", requires = "source")]
    choices: Vec<String>,
    #[arg(long = "continue")]
    proceed: bool,
    #[arg(long)]
    abort: bool,
    #[arg(long)]
    pending: bool,
}

#[cfg(not(any(unix, windows)))]
pub(super) fn run(_: &crate::Cli, _: &CherryPickArgs) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "writable cherry-pick is not qualified on this platform",
    ))
}

#[cfg(any(unix, windows))]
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
        let mut choices = ravel::replay::ReplayChoices::new();
        for item in &args.choices {
            let (path, choice) = parse_choice(item)?;
            if choices.insert(path, choice).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "duplicate replay conflict choice",
                ));
            }
        }
        let Some(ready) =
            repo.prepare_cherry_pick_with_choices(source, args.mainline, who, choices)?
        else {
            return outcome(cli, "unchanged", None, None, None, None);
        };
        repo.apply_pending_switch(ready.operation)?;
        return outcome(
            cli,
            "completed",
            Some(ready.operation),
            Some(ready.resulting_commit),
            Some(ready.source),
            None,
        );
    }
    let current = any.filter(|p| p.plan.replay_source().is_some());
    if args.pending {
        return match current {
            None => outcome(cli, "none", None, None, None, None),
            Some(p) => outcome(
                cli,
                if p.applying { "applying" } else { "prepared" },
                Some(p.operation),
                Some(p.plan.new_tip),
                p.plan.replay_source(),
                Some(p.plan.replay_choices()),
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
            Some(p.plan.replay_choices()),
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
        Some(p.plan.replay_choices()),
    )
}

#[cfg(any(unix, windows))]
fn outcome(
    cli: &crate::Cli,
    phase: &str,
    operation: Option<Uuid>,
    commit: Option<ObjectId>,
    source: Option<ReplaySource>,
    choices: Option<&ravel::replay::ReplayChoices>,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        let replay = source.map(|source| {
            let mut value = replay_json(source);
            if let Some(choices) = choices.filter(|rows| !rows.is_empty()) {
                value["resolutions"] = choices_json(choices);
            }
            value
        });
        writeln!(
            out,
            "{}",
            json!({"schema":1,"phase":phase,"operation":operation,
            "commit":commit.map(|id|id.to_string()),"replay":replay})
        )
    } else if let Some(commit) = commit {
        writeln!(out, "Cherry-pick {phase}: {commit}")
    } else {
        writeln!(out, "Cherry-pick {phase}.")
    }
}

#[derive(Args)]
pub(super) struct ReplayStackArgs {
    #[arg(long)]
    base: Revision,
    #[arg(long)]
    source: Revision,
    #[arg(long)]
    onto: Revision,
    #[arg(long)]
    into: ravel::refs::BranchName,
    #[arg(long)]
    committer_name: Option<String>,
    #[arg(long)]
    committer_email: Option<String>,
    /// Resolve an exact conflict with SOURCE_ID:PATH=ours|theirs|base.
    #[arg(long = "resolve")]
    choices: Vec<String>,
}

fn parse_choice(item: &str) -> io::Result<(ravel::path::RepoPath, ravel::replay::Choice)> {
    use ravel::replay::Choice;
    let (path, value) = item.rsplit_once('=').ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "replay choice must be PATH=ours|theirs|base",
        )
    })?;
    let choice = match value {
        "ours" => Choice::Ours,
        "theirs" => Choice::Theirs,
        "base" => Choice::Base,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown replay conflict choice",
            ));
        }
    };
    Ok((path.parse().map_err(io::Error::other)?, choice))
}

pub(super) fn run_stack(cli: &crate::Cli, args: &ReplayStackArgs) -> io::Result<()> {
    let mut choices = ravel::stack_replay::StackChoices::new();
    for input in &args.choices {
        let (source, choice) = input.split_once(':').ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "stack choice must include exact SOURCE_ID:PATH=side",
            )
        })?;
        let source: ObjectId = source.parse().map_err(io::Error::other)?;
        let (path, choice) = parse_choice(choice)?;
        if choices
            .entry(source)
            .or_default()
            .insert(path, choice)
            .is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "duplicate choice for this source and path",
            ));
        }
    }
    let result = crate::repository_at(cli)?.replay_stack_with_choices(
        &args.base,
        &args.source,
        &args.onto,
        &args.into,
        crate::identity(
            args.committer_name.as_deref(),
            args.committer_email.as_deref(),
        )?,
        choices,
    )?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"stack":result}))
    } else {
        writeln!(
            out,
            "Replayed {} commits to {} at {} without changing the working tree.",
            result.steps.len(),
            result.branch,
            result.head
        )
    }
}

pub(super) fn replay_json(source: ReplaySource) -> serde_json::Value {
    json!({"source":source.commit.to_string(),"parent":source.parent.map(|id|id.to_string())})
}

pub(super) fn choices_json(choices: &ravel::replay::ReplayChoices) -> serde_json::Value {
    serde_json::Value::Array(
        choices
            .iter()
            .map(|(path, choice)| json!({"path":path.as_str(),"choice":choice}))
            .collect(),
    )
}
