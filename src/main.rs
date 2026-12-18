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
    /// Stage explicit repository-root-relative regular files.
    Add {
        #[arg(required = true)]
        paths: Vec<ravel::path::RepoPath>,
    },
    /// Remove tracked paths from the next commit without deleting working files.
    Rm {
        #[arg(long)]
        cached: bool,
        #[arg(required = true)]
        paths: Vec<ravel::path::RepoPath>,
    },
    /// Clear selected staged additions and removals without modifying files.
    Unstage {
        #[arg(required = true)]
        paths: Vec<ravel::path::RepoPath>,
    },
    /// Commit explicitly staged files to the active branch.
    Commit {
        #[arg(short, long)]
        message: String,
        #[arg(long)]
        author_name: Option<String>,
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Compare the current commit, staged index, and working tree.
    Status {
        #[arg(long)]
        tracked_only: bool,
    },
    /// List branches, or create a branch from an existing committed tip.
    Branch {
        name: Option<ravel::refs::BranchName>,
        #[arg(long)]
        from: Option<ravel::refs::BranchName>,
    },
    /// Switch to an identical committed tree without rewriting any files.
    Switch { branch: ravel::refs::BranchName },
    /// Recreate a missing tracked file without overwriting any working entry.
    Restore {
        path: ravel::path::RepoPath,
        #[arg(long)]
        from: Option<ravel::refs::BranchName>,
    },
    /// Show the first-parent history of the active branch.
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.command {
        Command::Root => print_roots(&cli),
        Command::Init => init(&cli),
        Command::Add { paths } => add(&cli, paths.clone()),
        Command::Rm { cached, paths } => rm(&cli, *cached, paths.clone()),
        Command::Unstage { paths } => unstage(&cli, paths.clone()),
        Command::Commit {
            message,
            author_name,
            author_email,
        } => commit(
            &cli,
            message,
            author_name.as_deref(),
            author_email.as_deref(),
        ),
        Command::Log { limit } => log(&cli, *limit),
        Command::Branch { name, from } => branch(&cli, name.as_ref(), from.as_ref()),
        Command::Switch { branch } => switch(&cli, branch),
        Command::Restore { path, from } => restore(&cli, path, from.as_ref()),
        Command::Status { tracked_only } => status(&cli, *tracked_only),
    };
    let code = match cli.command {
        Command::Root => "ROOT_DISCOVERY",
        Command::Init => "REPOSITORY_INIT",
        Command::Add { .. } => "INDEX_ADD",
        Command::Rm { .. } => "INDEX_REMOVE",
        Command::Unstage { .. } => "INDEX_UNSTAGE",
        Command::Commit { .. } => "COMMIT",
        Command::Log { .. } => "LOG",
        Command::Branch { .. } => "BRANCH",
        Command::Switch { .. } => "SWITCH",
        Command::Restore { .. } => "RESTORE",
        Command::Status { .. } => "STATUS",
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
            ExitCode::from(match e.kind() {
                io::ErrorKind::InvalidInput => 2,
                io::ErrorKind::WouldBlock => 3,
                _ => 1,
            })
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

fn repository_at(cli: &Cli) -> io::Result<Repository> {
    let at = match &cli.at {
        Some(at) => at.clone(),
        None => std::env::current_dir()?,
    };
    let root = Roots::discover(&at)?
        .repository
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel repository"))?;
    Repository::open(&root)
}

fn add(cli: &Cli, paths: Vec<ravel::path::RepoPath>) -> io::Result<()> {
    let repository = repository_at(cli)?;
    let entries = repository.stage_files(paths)?;
    let mut out = io::stdout().lock();
    if cli.json {
        let records: Vec<_> = entries
            .iter()
            .map(ravel::index::StagedReceipt::from)
            .collect();
        serde_json::to_writer(&mut out, &json!({"schema":1,"staged":records}))?;
        writeln!(out)
    } else {
        for entry in entries {
            writeln!(out, "staged {}", entry.path.as_str())?;
        }
        Ok(())
    }
}

fn commit(cli: &Cli, message: &str, name: Option<&str>, email: Option<&str>) -> io::Result<()> {
    fn author(cli: Option<&str>, key: &str) -> io::Result<Vec<u8>> {
        cli.map(str::to_owned)
            .or_else(|| std::env::var(key).ok())
            .filter(|v| !v.is_empty())
            .map(String::into_bytes)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("set {key} or pass the corresponding author option"),
                )
            })
    }
    let repo = repository_at(cli)?;
    let branch = repo.current_branch()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let who = ravel::format::Identity {
        name: author(name, "RAVEL_AUTHOR_NAME")?,
        email: author(email, "RAVEL_AUTHOR_EMAIL")?,
        seconds: i64::try_from(now.as_secs()).map_err(io::Error::other)?,
        offset_minutes: 0,
    };
    let id = repo.commit_staged(&branch, who, message.as_bytes().to_vec())?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"commit":id.to_string()}))
    } else {
        writeln!(out, "committed {id}")
    }
}

fn log(cli: &Cli, limit: usize) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let branch = repo.current_branch()?;
    let history = repo.first_parent_log(&branch, limit)?;
    let mut out = io::stdout().lock();
    if cli.json {
        let records: Vec<_> = history.iter().map(|(id, c)| {
            json!({"id":id.to_string(),"parents": c.parents.iter().map(ToString::to_string).collect::<Vec<_>>(),
                   "message_bytes":c.message,"seconds":c.author.seconds})
        }).collect();
        writeln!(out, "{}", json!({"schema":1,"commits":records}))
    } else {
        for (id, entry) in history {
            let text = String::from_utf8_lossy(&entry.message);
            let first = text.lines().next().unwrap_or_default();
            writeln!(out, "{id}  {}", first.escape_debug())?;
        }
        Ok(())
    }
}

fn status(cli: &Cli, tracked_only: bool) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let branch = repo.current_branch()?;
    let status = repo.status(&branch, !tracked_only)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"paths":status}))
    } else if status.is_empty() {
        let summary = if tracked_only {
            "no tracked changes"
        } else {
            "working tree clean"
        };
        writeln!(out, "{summary}")
    } else {
        for row in status {
            writeln!(
                out,
                "{:?}	{:?}	{}",
                row.staged,
                row.working,
                row.path.escape_debug()
            )?;
        }
        Ok(())
    }
}

fn rm(cli: &Cli, cached: bool, paths: Vec<ravel::path::RepoPath>) -> io::Result<()> {
    if !cached {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "use rm --cached; worktree deletion is not implemented",
        ));
    }
    let repo = repository_at(cli)?;
    let branch = repo.current_branch()?;
    let paths = repo.stage_removals(&branch, paths)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"removed":paths.iter().map(ravel::path::RepoPath::as_str).collect::<Vec<_>>()})
        )
    } else {
        for path in paths {
            writeln!(out, "staged removal {}", path.as_str())?;
        }
        Ok(())
    }
}

fn unstage(cli: &Cli, paths: Vec<ravel::path::RepoPath>) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let changed = repo.unstage(paths)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"unstaged":changed}))
    } else {
        writeln!(out, "unstaged {changed} path(s)")
    }
}

fn branch(
    cli: &Cli,
    name: Option<&ravel::refs::BranchName>,
    from: Option<&ravel::refs::BranchName>,
) -> io::Result<()> {
    use ravel::refs::RefUpdate;
    let repo = repository_at(cli)?;
    let default = repo.current_branch()?;
    let mut out = io::stdout().lock();
    if let Some(name) = name {
        let source = from.unwrap_or(&default);
        let id = repo.read_branch(source)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "source branch has no commits")
        })?;
        if repo.compare_and_set_branch(name, None, id)? != RefUpdate::Applied {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "branch already exists",
            ));
        }
        if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"name":name.as_str(),"tip":id.to_string()})
            )
        } else {
            writeln!(out, "created {} at {id}", name.as_str())
        }
    } else {
        if from.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--from requires a new branch name",
            ));
        }
        let rows = repo.branches()?;
        if cli.json {
            let rows: Vec<_> = rows
                .iter()
                .map(|(name, id)| json!({"name":name.as_str(),"tip":id.to_string()}))
                .collect();
            writeln!(
                out,
                "{}",
                json!({"schema":1,"current":default.as_str(),"branches":rows})
            )
        } else {
            if !rows.iter().any(|(name, _)| name == &default) {
                writeln!(out, "* {} (unborn)", default.as_str())?;
            }
            for (name, id) in rows {
                writeln!(
                    out,
                    "{} {} {id}",
                    if name == default { '*' } else { ' ' },
                    name.as_str()
                )?;
            }
            Ok(())
        }
    }
}

fn restore(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    from: Option<&ravel::refs::BranchName>,
) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let default = repo.current_branch()?;
    let id = repo.restore_missing(from.unwrap_or(&default), path)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"path":path.as_str(),"object":id.to_string()})
        )
    } else {
        writeln!(out, "restored {}", path.as_str())
    }
}

fn switch(cli: &Cli, branch: &ravel::refs::BranchName) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let changed = repo.switch_identical(branch)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"branch":branch.as_str(),"changed":changed})
        )
    } else if changed {
        writeln!(out, "switched to {}", branch.as_str())
    } else {
        writeln!(out, "already on {}", branch.as_str())
    }
}
