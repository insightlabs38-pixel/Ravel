use clap::Subcommand;
use ravel::{backend_config::BackendSpec, run_store::RunStore};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum BackendCommand {
    Validate {
        definition: PathBuf,
    },
    Init {
        name: String,
        #[arg(long)]
        port: u16,
    },
    Promote {
        name: String,
        definition: PathBuf,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        task: String,
        #[arg(long)]
        expect: Option<Uuid>,
    },
    Rollback {
        name: String,
        #[arg(long)]
        to: Uuid,
        #[arg(long)]
        expect: Uuid,
    },
    /// Retry exactly the currently desired failed generation.
    Retry {
        name: String,
        #[arg(long)]
        expect: Uuid,
    },
    Stop {
        name: String,
        #[arg(long)]
        expect: Uuid,
    },
    Status {
        name: String,
    },
    Serve {
        name: String,
        #[arg(long)]
        trusted_docker: bool,
        /// Stop serving after this many requests.
        #[arg(long)]
        requests: Option<usize>,
    },
}
pub(super) fn run(cli: &crate::Cli, project: bool, cmd: &BackendCommand) -> io::Result<()> {
    if let BackendCommand::Validate { definition } = cmd {
        let spec = read(definition)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"image":spec.image,"port":spec.container_port,"executed":false})
            )
        } else {
            writeln!(
                out,
                "Validated backend definition. No container was started."
            )
        };
    }
    let source = crate::cli_pipeline::Source::context(cli, project)?;
    let store = RunStore::open(
        &source.metadata(),
        matches!(cmd, BackendCommand::Init { .. }),
    )?;
    let value = match cmd {
        BackendCommand::Validate { .. } => unreachable!(),
        BackendCommand::Init { name, port } => {
            json!({"schema":1,"backend":store.create_backend(name,*port)?})
        }
        BackendCommand::Promote {
            name,
            definition,
            run,
            task,
            expect,
        } => {
            json!({"schema":1,"generation":store.publish_backend(name,*expect,*run,task,&read(definition)?)?})
        }
        BackendCommand::Rollback { name, to, expect } => {
            json!({"schema":1,"backend":store.select_backend(name,Some(*expect),Some(*to))?})
        }
        BackendCommand::Retry { name, expect } => {
            json!({"schema":1,"backend":store.retry_backend(name,*expect)?})
        }
        BackendCommand::Stop { name, expect } => {
            json!({"schema":1,"backend":store.select_backend(name,Some(*expect),None)?})
        }
        BackendCommand::Status { name } => json!({"schema":1,"backend":store.backend(name)?}),
        BackendCommand::Serve {
            name,
            trusted_docker,
            requests,
        } => {
            if !trusted_docker {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "backend serve requires --trusted-docker",
                ));
            }
            #[cfg(unix)]
            {
                return store.serve_backend(name, *requests);
            }
            #[cfg(not(unix))]
            {
                let _ = (name, requests);
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "backend supervision requires Linux Docker",
                ));
            }
        }
    };
    let mut out = io::stdout().lock();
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
fn read(path: &Path) -> io::Result<BackendSpec> {
    let bytes = ravel::io::read_bounded(File::open(path)?, 64 << 10)?;
    BackendSpec::parse(std::str::from_utf8(&bytes).map_err(io::Error::other)?)
}
