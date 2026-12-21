//! `ravel backport-status`: upstream Commits against a release history.
use crate::cli_trace::replay_text;
use clap::Args;
use ravel::{backport_status::BackportPreview, selector::Revision};
use std::io::{self, Write};

#[derive(Args)]
pub(super) struct BackportStatusArgs {
    /// History whose changes should have reached the release (for example main).
    #[arg(long)]
    upstream: Revision,
    /// Release history to check.
    #[arg(long, default_value = "@")]
    release: Revision,
    /// Show only rows with these statuses (copied, contained, reverted, partial, missing).
    #[arg(long = "only")]
    only: Vec<String>,
    /// Preview an in-memory replay of each Commit that is not fully present.
    #[arg(long)]
    plan: bool,
    /// Preview a parent-first prefix of missing or partial changes. Stop at the first conflict.
    #[arg(long, conflicts_with = "plan")]
    series: bool,
    /// Distinct Commits both sides may load together.
    #[arg(long, default_value_t = ravel::backport_status::DEFAULT_BACKPORT_BUDGET)]
    budget: usize,
}

pub(super) fn backport_status(cli: &crate::Cli, args: &BackportStatusArgs) -> io::Result<()> {
    let repo = crate::repository_at(cli)?;
    let upstream = repo.inspect_revision(&args.upstream)?.id;
    let release = repo.inspect_revision(&args.release)?.id;
    let preview = preview_mode(args.plan, args.series);
    let mut report = repo.backport_status_with_preview(upstream, release, args.budget, preview)?;
    filter_rows(&mut report, &args.only)?;
    let mut out = io::stdout().lock();
    if cli.json {
        return writeln!(
            out,
            "{}",
            serde_json::json!({"schema":1,"backport_status":report})
        );
    }
    print_backports(&mut out, &report)
}

pub(super) fn preview_mode(plan: bool, series: bool) -> BackportPreview {
    if series {
        BackportPreview::Series
    } else {
        plan.into()
    }
}

pub(super) fn filter_rows(
    report: &mut ravel::backport_status::BackportReport,
    only: &[String],
) -> io::Result<()> {
    if only.is_empty() {
        return Ok(());
    }
    for name in only {
        if !["copied", "contained", "reverted", "partial", "missing"].contains(&name.as_str()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--only takes copied, contained, reverted, partial or missing",
            ));
        }
    }
    report.rows.retain(|row| {
        only.iter()
            .any(|name| format!("{:?}", row.status).eq_ignore_ascii_case(name))
    });
    Ok(())
}

pub(super) fn print_backports(
    out: &mut impl Write,
    report: &ravel::backport_status::BackportReport,
) -> io::Result<()> {
    for row in &report.rows {
        let detail = match (&row.via, &row.reverted_by) {
            (Some(via), Some(revert)) => format!(" via {via}, reverted by {revert}"),
            (Some(via), None) => format!(" via {via} ({}/{})", row.matched, row.total),
            _ => String::new(),
        };
        let detail = match &row.replay {
            Some(r) => format!("{detail}; replay {}", replay_text(r)),
            None => detail,
        };
        writeln!(
            out,
            "{:<9} {}  {}{detail}",
            format!("{:?}", row.status).to_lowercase(),
            row.commit,
            row.subject.escape_debug()
        )?;
    }
    if let Some(series) = &report.series {
        writeln!(
            out,
            "Backport series: {} of {} prospective steps complete; {} reverted changes excluded.",
            series.completed, series.considered, series.reverted_excluded
        )?;
        for step in &series.steps {
            let state = match step.outcome {
                ravel::change_trace::ReplayOutcome::Clean => "clean",
                ravel::change_trace::ReplayOutcome::Conflicted => "conflicted",
                ravel::change_trace::ReplayOutcome::NoChange => "no change",
            };
            writeln!(out, "  {}: {state}", step.source)?;
            for conflict in &step.conflicts {
                writeln!(
                    out,
                    "    {}: {}",
                    conflict.path.escape_debug(),
                    conflict.kind
                )?;
            }
        }
        writeln!(out, "Unpublished prefix Tree: {}", series.prefix_tree)?;
    }
    let counts: Vec<String> = report
        .counts
        .iter()
        .map(|(status, n)| format!("{n} {}", format!("{status:?}").to_lowercase()))
        .collect();
    writeln!(
        out,
        "{} upstream-only Commit(s): {}. {} patch identities, {} related pairs.",
        report.stats.upstream_only,
        if counts.is_empty() {
            "none".to_owned()
        } else {
            counts.join(", ")
        },
        report.stats.signatures,
        report.stats.related_pairs
    )
}
