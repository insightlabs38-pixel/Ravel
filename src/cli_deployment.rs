use clap::Subcommand;
use ravel::run_store::RunStore;
use serde_json::json;
use std::io::{self, Write};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum DeployCommand {
    /// Record a named loopback static deployment.
    Init {
        name: String,
        #[arg(long)]
        port: u16,
        /// Serve through verified temporary storage under this per-generation byte budget.
        #[arg(long)]
        spool_budget: Option<u64>,
    },
    /// Verify and select a successful task's artifact.
    Promote {
        name: String,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        task: String,
        #[arg(long)]
        expect: Option<Uuid>,
    },
    /// Select a prior verified generation and stop any active follow rule.
    Rollback {
        name: String,
        #[arg(long)]
        to: Uuid,
        #[arg(long)]
        expect: Uuid,
    },
    /// Follow future successful executions of this exact pipeline/task.
    Follow {
        name: String,
        #[arg(long)]
        pipeline: ravel::object::ObjectId,
        #[arg(long)]
        task: String,
        /// Refuse to arm if a different generation is currently desired.
        #[arg(long)]
        expect: Option<Uuid>,
    },
    /// Stop automatic promotion without changing desired source.
    Unfollow { name: String },
    /// Reconcile matching local successful Runs once.
    Refresh { name: String },
    /// Inspect desired and last observed healthy generations.
    Status { name: String },
    /// Run the loopback supervisor in the foreground.
    Serve {
        name: String,
        /// Stop serving after this many requests.
        #[arg(long)]
        requests: Option<usize>,
    },
}

pub(super) fn run(cli: &crate::Cli, project: bool, cmd: &DeployCommand) -> io::Result<()> {
    let source = crate::cli_pipeline::Source::context(cli, project)?;
    let store = if matches!(cmd, DeployCommand::Status { .. }) {
        RunStore::open_read_only(&source.metadata())?
    } else {
        RunStore::open(
            &source.metadata(),
            matches!(cmd, DeployCommand::Init { .. }),
        )?
    };
    let value = match cmd {
        DeployCommand::Init {
            name,
            port,
            spool_budget,
        } => {
            let deployment = match spool_budget {
                Some(bytes) => store.create_deployment_spooled(name, *port, *bytes)?,
                None => store.create_deployment(name, *port)?,
            };
            json!({"schema":1,"deployment":deployment})
        }
        DeployCommand::Promote {
            name,
            run,
            task,
            expect,
        } => {
            let prior = expect.or(store.deployment(name)?.desired);
            json!({"schema":1,"generation":store.promote(name,prior,*run,task)?})
        }
        DeployCommand::Rollback { name, to, expect } => {
            json!({"schema":1,"generation":store.rollback(name,*expect,*to)?})
        }
        DeployCommand::Follow {
            name,
            pipeline,
            task,
            expect,
        } => {
            let expected = expect.or(store.deployment(name)?.desired);
            json!({"schema":1,"follow":store.follow_deployment_at(name,expected,*pipeline,task)?})
        }
        DeployCommand::Unfollow { name } => {
            json!({"schema":1,"unfollowed":store.unfollow_deployment(name)?})
        }
        DeployCommand::Refresh { name } => {
            json!({"schema":1,"deployment":store.refresh_deployment(name)?,"follow":store.deployment_follow(name)?})
        }
        DeployCommand::Status { name } => {
            json!({"schema":1,"deployment":store.deployment(name)?,"follow":store.deployment_follow(name)?,
                   "supervisor_presence":store.deployment_supervisor(name)})
        }
        DeployCommand::Serve { name, requests } => {
            let listener = store.bind_deployment(name)?;
            let url = format!("http://{}", listener.local_addr()?);
            {
                let mut out = io::stdout().lock();
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"url":url,"deployment":name}))?;
                } else {
                    writeln!(out, "Supervising {name} at {url}")?;
                }
                out.flush()?;
            }
            return store.supervise(name, listener, *requests);
        }
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{value}")
    } else if let Some(generation) = value.get("generation") {
        writeln!(
            out,
            "Desired generation {} (artifact {})",
            generation["id"].as_str().unwrap_or_default(),
            generation["artifact"].as_str().unwrap_or_default()
        )
    } else if let Some(follow) = value
        .get("follow")
        .filter(|_| value.get("deployment").is_none())
    {
        writeln!(
            out,
            "Following successful Runs for task {}.",
            follow["task"].as_str().unwrap_or_default()
        )
    } else if let Some(unfollowed) = value.get("unfollowed") {
        writeln!(out, "Follow rule removed: {unfollowed}")
    } else {
        let deployment = &value["deployment"];
        writeln!(
            out,
            "Deployment {} at loopback port {}\nDesired: {}\nLast observed: {}",
            deployment["name"].as_str().unwrap_or_default(),
            deployment["port"],
            deployment["desired"].as_str().unwrap_or("none"),
            deployment["serving"].as_str().unwrap_or("none")
        )?;
        if let Some(bytes) = deployment["spool_budget"].as_u64() {
            writeln!(out, "Static spool budget: {bytes} bytes per generation")?;
        }
        if let Some(presence) = value["supervisor_presence"].as_str() {
            writeln!(out, "Local supervisor: {}", presence.replace('_', " "))?;
        }
        if let Some(error) = deployment["error"].as_str() {
            writeln!(out, "Last reload error: {}", error.escape_debug())?;
        }
        Ok(())
    }
}
