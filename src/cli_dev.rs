use clap::{Args, Subcommand};
use ravel::{
    dev_spec::{DevComputeBudget, DevSource, DevSpec, PinnedDevDefinition},
    path::RepoPath,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Args)]
pub(super) struct DefinitionArgs {
    file: PathBuf,
    /// Read this tracked repository path from an immutable Commit.
    #[arg(long, conflicts_with = "snapshot")]
    revision: Option<Revision>,
    /// Read this tracked component path from a published Project Snapshot.
    #[arg(long, requires = "component")]
    snapshot: Option<SnapshotSelector>,
    /// Name of the component containing the definition.
    #[arg(long, requires = "snapshot")]
    component: Option<String>,
}

enum LoadedDefinition {
    Local(DevSpec),
    Pinned(PinnedDevDefinition),
}

impl LoadedDefinition {
    fn definition(&self) -> &DevSpec {
        match self {
            Self::Local(spec) => spec,
            Self::Pinned(plan) => plan.definition(),
        }
    }
    fn source(&self) -> Option<&DevSource> {
        match self {
            Self::Local(_) => None,
            Self::Pinned(plan) => Some(plan.source()),
        }
    }
}

impl DefinitionArgs {
    fn load(&self, cli: &crate::Cli) -> io::Result<LoadedDefinition> {
        if let Some(revision) = &self.revision {
            let repo = crate::repository_at(cli)?;
            return Ok(LoadedDefinition::Pinned(
                repo.dev_definition(revision, &self.tracked_path()?)?,
            ));
        }
        if let (Some(snapshot), Some(component)) = (&self.snapshot, &self.component) {
            let at = cli
                .at
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let project = crate::cli_project::project_at(&at)?;
            return Ok(LoadedDefinition::Pinned(project.dev_definition(
                snapshot,
                component,
                &self.tracked_path()?,
            )?));
        }
        Ok(LoadedDefinition::Local(read(&self.file)?))
    }

    fn tracked_path(&self) -> io::Result<RepoPath> {
        self.file
            .to_str()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "tracked path must be UTF-8")
            })?
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }
}

#[derive(Subcommand)]
pub(super) enum DevCommand {
    /// Validate a strict service definition without contacting Docker.
    Validate {
        #[command(flatten)]
        definition: DefinitionArgs,
        /// Check an aggregate compute budget without contacting Docker.
        #[arg(long)]
        resource_budget: Option<DevComputeBudget>,
    },
    /// Start an explicitly trusted local Docker Compose environment.
    Up {
        name: String,
        #[command(flatten)]
        definition: DefinitionArgs,
        #[arg(long)]
        trusted_docker: bool,
        /// Maximum logical source bytes for all tracked service inputs (default: 512 MiB).
        #[arg(long)]
        source_byte_budget: Option<u64>,
        /// Approve aggregate CPU_MILLIS:MEMORY_MIB for all services.
        #[arg(long)]
        resource_budget: Option<DevComputeBudget>,
        #[arg(long, conflicts_with = "revision")]
        project: bool,
    },
    /// Stop services and preserve the last combined logs.
    Down {
        name: String,
        #[arg(long)]
        project: bool,
    },
    Status {
        name: String,
        #[arg(long)]
        project: bool,
    },
    Logs {
        name: String,
        service: Option<String>,
        #[arg(long)]
        project: bool,
    },
    Port {
        name: String,
        service: String,
        target: u16,
        #[arg(long)]
        project: bool,
    },
    Restart {
        name: String,
        service: String,
        #[arg(long)]
        project: bool,
    },
    /// Open a shell inside a named service, optionally with an explicit argv.
    Shell {
        name: String,
        service: String,
        #[arg(long)]
        project: bool,
        #[arg(last = true)]
        argv: Vec<String>,
    },
}
pub(super) fn run(cli: &crate::Cli, cmd: &DevCommand) -> io::Result<()> {
    if let DevCommand::Validate {
        definition,
        resource_budget,
    } = cmd
    {
        let loaded = definition.load(cli)?;
        let spec = loaded.definition();
        let source = loaded.source();
        if source.is_none() && spec.requires_tracked_inputs() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tracked development inputs require --revision or --snapshot",
            ));
        }
        let id = spec.identity()?;
        let order = spec.order()?;
        let resources = if resource_budget.is_some() {
            spec.admit_compute(*resource_budget)?
        } else {
            spec.compute_plan()?
        };
        let mut out = io::stdout().lock();
        if cli.json {
            let mut report = json!({"schema":1,"identity":id.to_string(),"services":order,"resource_plan":resources,"started":false});
            if let Some(source) = source {
                report["source"] = json!(source);
            }
            return writeln!(out, "{report}");
        }
        writeln!(
            out,
            "Validated development environment {id}: {}. No services started.",
            order.join(" -> ")
        )?;
        if let Some(source) = source {
            writeln!(out, "Definition: {}", json!(source))?;
        }
        writeln!(
            out,
            "Requested limits: {} CPU millis, {} MiB.",
            resources.total.cpu_millis, resources.total.memory_mib
        )?;
        if resources.explicit_budget_required && resource_budget.is_none() {
            writeln!(
                out,
                "Starting this definition requires an explicit --resource-budget."
            )?;
        }
        return Ok(());
    }
    #[cfg(unix)]
    {
        let (name, project, create) = match cmd {
            DevCommand::Up {
                name,
                project,
                trusted_docker,
                definition,
                ..
            } => {
                if !trusted_docker {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "dev up requires --trusted-docker and locally available pinned images",
                    ));
                }
                (name, *project || definition.snapshot.is_some(), true)
            }
            DevCommand::Down { name, project }
            | DevCommand::Status { name, project }
            | DevCommand::Logs { name, project, .. }
            | DevCommand::Port { name, project, .. }
            | DevCommand::Restart { name, project, .. }
            | DevCommand::Shell { name, project, .. } => (name, *project, false),
            DevCommand::Validate { .. } => unreachable!(),
        };
        let parsed = if let DevCommand::Up {
            definition,
            resource_budget,
            ..
        } = cmd
        {
            let parsed = definition.load(cli)?;
            // Reject resource oversubscription before creating Runtime metadata.
            parsed.definition().admit_compute(*resource_budget)?;
            Some(parsed)
        } else {
            None
        };
        let metadata = crate::cli_pipeline::Source::context(cli, project)?.metadata();
        let env = ravel::dev_env::DevEnv::open(&metadata, name, create)?;
        let mut out = io::stdout().lock();
        let value = match cmd {
            DevCommand::Up {
                source_byte_budget,
                resource_budget,
                ..
            } => {
                let started = match parsed
                    .ok_or_else(|| io::Error::other("missing development definition"))?
                {
                    LoadedDefinition::Local(spec) => {
                        if source_byte_budget.is_some() {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "a source budget requires pinned development inputs",
                            ));
                        }
                        env.up_with_resource_budget(&spec, *resource_budget)?
                    }
                    LoadedDefinition::Pinned(plan) => {
                        env.up_pinned_with_budgets(&plan, *source_byte_budget, *resource_budget)?
                    }
                };
                json!({"schema":1,"environment":started})
            }
            DevCommand::Down { .. } => {
                env.down()?;
                json!({"schema":1,"stopped":name})
            }
            DevCommand::Status { .. } => json!({"schema":1,"environment":env.status()?}),
            DevCommand::Logs { service, .. } => {
                let logs = env.logs(service.as_deref())?;
                if !cli.json {
                    return out.write_all(&logs);
                }
                json!({"schema":1,"log":String::from_utf8_lossy(&logs)})
            }
            DevCommand::Port {
                service, target, ..
            } => {
                let port = env.port(service, *target)?;
                if !cli.json {
                    return writeln!(out, "{port}");
                }
                json!({"schema":1,"address":port})
            }
            DevCommand::Restart { service, .. } => {
                json!({"schema":1,"environment":env.restart(service)?})
            }
            DevCommand::Shell { service, argv, .. } => {
                drop(out);
                return env.shell(service, argv);
            }
            DevCommand::Validate { .. } => unreachable!(),
        };
        if cli.json {
            writeln!(out, "{value}")
        } else {
            writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&value).map_err(io::Error::other)?
            )
        }
    }
    #[cfg(not(unix))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "local development execution requires Linux Docker Compose",
        ))
    }
}
fn read(file: &Path) -> io::Result<DevSpec> {
    let text = ravel::io::read_bounded(File::open(file)?, 128 << 10)?;
    DevSpec::parse(std::str::from_utf8(&text).map_err(io::Error::other)?)
}
