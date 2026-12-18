use clap::{Parser, Subcommand};
use ravel::{context::Roots, repository::Repository};
use serde::Serialize;
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about = "Ravel native development tools")]
struct Cli {
    /// Directory from which to resolve repository and project context.
    #[arg(long, global = true)]
    at: Option<PathBuf>,
    /// Emit versioned JSON instead of human-readable output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find the nearest repository and project roots independently.
    Root,
    /// Initialize a native repository in an existing directory.
    Init,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Root => print_roots(&cli),
        Command::Init => init(&cli),
    };
    let code = match cli.command {
        Command::Root => "ROOT_DISCOVERY",
        Command::Init => "REPOSITORY_INIT",
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            let mut stderr = io::stderr().lock();
            if cli.json {
                let _ = writeln!(
                    stderr,
                    "{}",
                    json!({"schema":1,"code":code,"message":e.to_string()})
                );
            } else {
                let _ = writeln!(stderr, "ravel: {e}");
            }
            ExitCode::from(1)
        }
    }
}

fn print_roots(cli: &Cli) -> io::Result<()> {
    let at = match &cli.at {
        Some(at) => at.clone(),
        None => std::env::current_dir()?,
    };
    let roots = Roots::discover(&at)?;
    let mut out = io::stdout().lock();
    if cli.json {
        #[derive(Serialize)]
        struct RootOutput<'a> {
            schema: u32,
            roots: &'a Roots,
        }
        serde_json::to_writer(
            &mut out,
            &RootOutput {
                schema: 1,
                roots: &roots,
            },
        )?;
        writeln!(out)
    } else {
        for (label, path) in [("repository", roots.repository), ("project", roots.project)] {
            if let Some(path) = path {
                writeln!(out, "{label}: {}", path.display())?;
            } else {
                writeln!(out, "{label}: (none)")?;
            }
        }
        Ok(())
    }
}

fn init(cli: &Cli) -> io::Result<()> {
    let at = match &cli.at {
        Some(at) => at.clone(),
        None => std::env::current_dir()?,
    };
    let at = std::fs::canonicalize(at)?;
    if cli.json && at.to_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "repository path is not representable as JSON text",
        ));
    }
    let repo = Repository::initialize(&at)?;
    let mut out = io::stdout().lock();
    if cli.json {
        #[derive(Serialize)]
        struct InitOutput<'a> {
            schema: u32,
            repository: &'a ravel::repository::RepositoryInfo,
        }
        serde_json::to_writer(
            &mut out,
            &InitOutput {
                schema: 1,
                repository: repo.info(),
            },
        )?;
        writeln!(out)
    } else {
        writeln!(
            out,
            "Initialized Ravel repository {} on {}",
            repo.info().id,
            repo.info().default_branch
        )
    }
}
