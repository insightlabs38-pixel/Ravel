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
    /// For a merge commit, replay its delta against this parent (1 = first).
    #[arg(long, requires = "source")]
    mainline: Option<usize>,
    /// Committer name; defaults to the RAVEL_AUTHOR_NAME environment variable.
    #[arg(long, requires = "source")]
    committer_name: Option<String>,
    /// Committer email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
    #[arg(long, requires = "source")]
    committer_email: Option<String>,
    /// Choose an exact conflicting path with PATH=ours|theirs|base; repeat for every conflict.
    #[arg(long = "resolve", requires = "source")]
    choices: Vec<String>,
    /// Finish the prepared operation after every conflict has a recorded choice.
    #[arg(long = "continue")]
    proceed: bool,
    /// Abandon the prepared operation before it changes any working file.
    #[arg(long)]
    abort: bool,
    /// Show the prepared operation, its conflicts and recorded choices.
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
    /// Committer name; defaults to the RAVEL_AUTHOR_NAME environment variable.
    #[arg(long)]
    committer_name: Option<String>,
    /// Committer email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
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

fn parse_stack_choices(inputs: &[String]) -> io::Result<ravel::stack_replay::StackChoices> {
    let mut choices = ravel::stack_replay::StackChoices::new();
    for input in inputs {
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
    Ok(choices)
}

pub(super) fn run_stack(cli: &crate::Cli, args: &ReplayStackArgs) -> io::Result<()> {
    let choices = parse_stack_choices(&args.choices)?;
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

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("rebase_action").args(["base","proceed","abort","pending"]).required(true).multiple(false)))]
pub(super) struct RebaseArgs {
    /// Excluded first-parent ancestor of the active branch tip.
    #[arg(long, requires = "onto")]
    base: Option<Revision>,
    /// Exact revision that will become the rewritten range's parent.
    #[arg(long, requires = "base")]
    onto: Option<Revision>,
    /// Committer name; defaults to the RAVEL_AUTHOR_NAME environment variable.
    #[arg(long, requires = "base")]
    committer_name: Option<String>,
    /// Committer email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
    #[arg(long, requires = "base")]
    committer_email: Option<String>,
    /// Resolve an exact conflict with SOURCE_ID:PATH=ours|theirs|base.
    #[arg(long = "resolve", requires = "base")]
    choices: Vec<String>,
    /// Finish the prepared operation after every conflict has a recorded choice.
    #[arg(long = "continue")]
    proceed: bool,
    /// Abandon the prepared operation before it changes any working file.
    #[arg(long)]
    abort: bool,
    /// Show the prepared operation, its conflicts and recorded choices.
    #[arg(long)]
    pending: bool,
}

#[cfg(not(any(unix, windows)))]
pub(super) fn run_rebase(_: &crate::Cli, _: &RebaseArgs) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "writable rebase is not qualified on this platform",
    ))
}

#[cfg(any(unix, windows))]
pub(super) fn run_rebase(cli: &crate::Cli, args: &RebaseArgs) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let apply = |id| {
        repo.apply_pending_switch(id).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("rebase {id}: {error}; inspect with rebase --pending"),
            )
        })
    };
    if let (Some(base), Some(onto)) = (&args.base, &args.onto) {
        let prepared = repo.prepare_rebase(
            base,
            onto,
            crate::identity(
                args.committer_name.as_deref(),
                args.committer_email.as_deref(),
            )?,
            parse_stack_choices(&args.choices)?,
        )?;
        apply(prepared.operation)?;
        return rebase_outcome(
            cli,
            "completed",
            Some(prepared.operation),
            Some(&prepared.receipt),
        );
    }

    let current = repo
        .pending_switch()?
        .filter(|p| p.plan.rebase_recipe().is_some());
    if args.pending {
        return if let Some(p) = current {
            rebase_outcome(
                cli,
                if p.applying { "applying" } else { "prepared" },
                Some(p.operation),
                p.plan.rebase_recipe(),
            )
        } else {
            rebase_outcome(cli, "none", None, None)
        };
    }
    let p = current.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no pending active-branch rebase")
    })?;
    if args.abort {
        if !repo.cancel_prepared_switch(p.operation)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "rebase is applying; continue it instead",
            ));
        }
        return rebase_outcome(cli, "aborted", Some(p.operation), p.plan.rebase_recipe());
    }
    if !args.proceed {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "choose --continue or --abort",
        ));
    }
    apply(p.operation)?;
    rebase_outcome(cli, "completed", Some(p.operation), p.plan.rebase_recipe())
}

#[cfg(any(unix, windows))]
fn rebase_outcome(
    cli: &crate::Cli,
    phase: &str,
    operation: Option<Uuid>,
    receipt: Option<&ravel::rebase::Recipe>,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        return writeln!(
            out,
            "{}",
            json!({
                "schema":1, "status":phase, "operation":operation, "rebase":receipt
            })
        );
    }
    if let Some(receipt) = receipt {
        writeln!(
            out,
            "Rebase {phase}: {} commits, {} -> {}.",
            receipt.steps.len(),
            receipt.source,
            receipt.head
        )
    } else {
        writeln!(out, "No pending rebase.")
    }
}
