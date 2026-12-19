use clap::Subcommand;
use ravel::shared_pool::SharedPool;
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};

#[derive(Subcommand)]
pub(super) enum PoolCommand {
    /// Create an independent shared pool with a durable enrollment ledger.
    Init { path: PathBuf },
    /// List repository enrollments without changing any objects or refs.
    Status { path: PathBuf },
}
pub(super) fn run(cli: &crate::Cli, command: &PoolCommand) -> io::Result<()> {
    let pool = match command {
        PoolCommand::Init { path } => SharedPool::initialize(path)?,
        PoolCommand::Status { path } => SharedPool::open(path)?,
    };
    let members = pool.members()?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"pool":{"id":pool.id(),"root":pool.root(),"members":members}})
        )
    } else {
        writeln!(out, "Shared pool {}: {}", pool.id(), pool.root().display())?;
        for m in members {
            writeln!(out, "{} {}", m.repository, m.root.display())?;
        }
        Ok(())
    }
}
