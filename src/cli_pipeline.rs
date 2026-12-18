use clap::Subcommand;
use ravel::{path::RepoPath, selector::Revision, snapshots::SnapshotSelector};
use serde_json::json;
use std::{
    io::{self, Write},
    path::Path,
};
#[derive(Subcommand)]
pub(super) enum PipelineCommand {
    /// Parse and validate a pinned pipeline without executing it.
    Validate {
        path: RepoPath,
        #[arg(long, conflicts_with = "snapshot")]
        from: Option<Revision>,
        #[arg(long, requires = "component")]
        snapshot: Option<SnapshotSelector>,
        #[arg(long, requires = "snapshot")]
        component: Option<String>,
    },
}
pub(super) fn run(cli: &crate::Cli, c: &PipelineCommand) -> io::Result<()> {
    let PipelineCommand::Validate {
        path,
        from,
        snapshot,
        component,
    } = c;
    let plan = if let Some(snapshot) = snapshot {
        let current;
        let at = match &cli.at {
            Some(at) => at.as_path(),
            None => {
                current = std::env::current_dir()?;
                Path::new(&current)
            }
        };
        crate::cli_project::project_at(at)?.pipeline_plan(
            snapshot,
            component.as_deref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Project pipeline needs a component",
                )
            })?,
            path,
        )?
    } else {
        crate::repository_at(cli)?
            .pipeline_plan(from.as_ref().unwrap_or(&Revision::Current), path)?
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"pipeline":plan.pipeline.to_string(),"config":plan.config.to_string(),
        "history":plan.history.to_string(),"content":plan.content.to_string(),"order":plan.order,"executed":false})
        )
    } else {
        writeln!(
            out,
            "Validated pipeline {}: {}. No commands were run.",
            plan.pipeline,
            plan.order.join(" -> ")
        )
    }
}
