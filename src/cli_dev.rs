use clap::Subcommand;
use ravel::dev_spec::DevSpec;
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(super) enum DevCommand {
    /// Validate a strict service definition without contacting Docker.
    Validate { file: PathBuf },
    /// Start an explicitly trusted local Docker Compose environment.
    Up {
        name: String,
        file: PathBuf,
        #[arg(long)]
        trusted_docker: bool,
        #[arg(long)]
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
    if let DevCommand::Validate { file } = cmd {
        let spec = read(file)?;
        let id = spec.identity()?;
        let order = spec.order()?;
        let mut out = io::stdout().lock();
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"identity":id.to_string(),"services":order,"started":false})
            );
        }
        return writeln!(
            out,
            "Validated development environment {id}: {}. No services started.",
            order.join(" -> ")
        );
    }
    #[cfg(unix)]
    {
        let (name, project, create) = match cmd {
            DevCommand::Up {
                name,
                project,
                trusted_docker,
                ..
            } => {
                if !trusted_docker {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "dev up requires --trusted-docker and locally available pinned images",
                    ));
                }
                (name, *project, true)
            }
            DevCommand::Down { name, project }
            | DevCommand::Status { name, project }
            | DevCommand::Logs { name, project, .. }
            | DevCommand::Port { name, project, .. }
            | DevCommand::Restart { name, project, .. }
            | DevCommand::Shell { name, project, .. } => (name, *project, false),
            DevCommand::Validate { .. } => unreachable!(),
        };
        let parsed = if let DevCommand::Up { file, .. } = cmd {
            Some(read(file)?)
        } else {
            None
        };
        let metadata = crate::cli_pipeline::Source::context(cli, project)?.metadata();
        let env = ravel::dev_env::DevEnv::open(&metadata, name, create)?;
        let mut out = io::stdout().lock();
        let value = match cmd {
            DevCommand::Up { .. } => {
                json!({"schema":1,"environment":env.up(&parsed.ok_or_else(|| io::Error::other("missing development definition"))?)?})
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
