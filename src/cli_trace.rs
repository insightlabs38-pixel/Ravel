//! `ravel trace-change`: exact presence of one change across histories.
use clap::Args;
use ravel::{
    change_trace::{DEFAULT_TRACE_BUDGET, Presence, RepositoryTrace},
    selector::Revision,
};
use std::io::{self, Write};

#[derive(Args)]
pub(super) struct TraceChangeArgs {
    /// The Commit whose change to trace (its difference from its first parent).
    revision: Revision,
    /// A history to report on; repeatable. Defaults to every branch and tag.
    #[arg(long = "head", value_name = "REVISION")]
    heads: Vec<String>,
    /// Also report path-free copies of substantial hunks (moved or vendored
    /// files). Computes a patch identity for every examined Commit.
    #[arg(long)]
    relocated: bool,
    /// For each head without the whole change, preview an exact in-memory
    /// replay onto it: clean, conflicted, or already present. Writes nothing.
    #[arg(long)]
    plan: bool,
    /// Distinct Commits the trace may examine.
    #[arg(long, default_value_t = DEFAULT_TRACE_BUDGET)]
    budget: usize,
}

pub(super) fn run(cli: &crate::Cli, args: &TraceChangeArgs) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let target = repo.inspect_revision(&args.revision)?.id;
    let heads = if args.heads.is_empty() {
        repo.trace_default_heads()?
    } else {
        args.heads
            .iter()
            .map(|head| {
                let revision: Revision = head.parse()?;
                Ok((head.clone(), repo.inspect_revision(&revision)?.id))
            })
            .collect::<io::Result<Vec<_>>>()?
    };
    let trace = repo.trace_change(target, &heads, args.relocated, args.budget, args.plan)?;
    let mut out = io::stdout().lock();
    if cli.json {
        return writeln!(
            out,
            "{}",
            serde_json::json!({"schema":1,"change_trace":trace})
        );
    }
    human(&mut out, &trace)
}

pub(super) fn human(out: &mut impl Write, trace: &RepositoryTrace) -> io::Result<()> {
    writeln!(
        out,
        "Change {} ({} fragment(s) in {} path(s)): {}",
        trace.target,
        trace.fragments,
        trace.paths.len(),
        trace.subject.escape_debug()
    )?;
    for row in &trace.carriers {
        writeln!(
            out,
            "  {:<16} {} {}/{}  {}",
            format!("{:?}", row.relation).to_lowercase(),
            row.commit,
            row.matched,
            row.total,
            row.subject.escape_debug()
        )?;
    }
    for head in &trace.heads {
        let how = match head.state.presence {
            Presence::Carried if head.by_ancestry => "carried by ancestry".to_owned(),
            Presence::Carried => format!(
                "carried by exact copy {}",
                head.state
                    .carrier
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            ),
            Presence::Reverted => format!(
                "reverted by {}",
                head.state
                    .reverter
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            ),
            Presence::Partial | Presence::Relocated => format!(
                "{} via {}",
                format!("{:?}", head.state.presence).to_lowercase(),
                head.state
                    .partial
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            ),
            other => format!("{other:?}").to_lowercase(),
        };
        let replay = head
            .replay
            .as_ref()
            .map_or(String::new(), |r| format!("; replay {}", replay_text(r)));
        writeln!(
            out,
            "{:<24} {how}{replay}",
            head.label.escape_debug().to_string()
        )?;
    }
    writeln!(
        out,
        "Examined {} Commit(s); {} patch identities computed, {} dismissed by exact path checks.",
        trace.stats.commits, trace.stats.signatures, trace.stats.prefiltered
    )
}

pub(super) fn replay_text(r: &ravel::change_trace::ReplayPreview) -> String {
    use ravel::change_trace::ReplayOutcome;
    match r.outcome {
        ReplayOutcome::Clean if r.exact == Some(true) => "is clean and exact".to_owned(),
        ReplayOutcome::Clean => format!("is clean but carries {}/{} fragments", r.matched, r.total),
        ReplayOutcome::Conflicted => format!(
            "conflicts in {}",
            r.conflicts
                .iter()
                .map(|c| c.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ReplayOutcome::NoChange => "would change nothing".to_owned(),
    }
}
