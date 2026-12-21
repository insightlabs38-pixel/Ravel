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
    let trace = repo.trace_change(target, &heads, args.relocated, args.budget)?;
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
        writeln!(out, "{:<24} {how}", head.label.escape_debug().to_string())?;
    }
    writeln!(
        out,
        "Examined {} Commit(s); {} patch identities computed, {} dismissed by exact path checks.",
        trace.stats.commits, trace.stats.signatures, trace.stats.prefiltered
    )
}
