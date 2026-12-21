use clap::Subcommand;
use ravel::{local_remote::LocalRemote, object::ObjectId, refs::BranchName, selector::Revision};
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
// Keep heavy argument builders in separate frames from the family builder.
#[derive(clap::Args)]
pub(super) struct RemoteInitArgs {
    path: PathBuf,
    /// Initialize from a local native repository without sharing its pool.
    #[arg(long, requires = "seed_commit")]
    seed: Option<PathBuf>,
    /// Exact native Commit to retain as the new remote's main branch.
    #[arg(long, requires = "seed")]
    seed_commit: Option<ObjectId>,
    /// Override the decoded transfer-byte budget for this build.
    #[arg(long, requires = "seed")]
    byte_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct RemotePushArgs {
    path: PathBuf,
    #[arg(long, default_value = "@")]
    from: Revision,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    expect: Option<ObjectId>,
    /// Admit this many decoded filesystem transfer bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct RemoteFetchArgs {
    path: PathBuf,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    into: BranchName,
    #[arg(long)]
    base: Option<ObjectId>,
    /// Refuse if the named ref no longer points to this exact Commit.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    /// Admit this many decoded filesystem transfer bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct RemoteCloneArgs {
    path: PathBuf,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    /// Refuse if the named ref no longer points to this exact Commit.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    #[arg(long)]
    into: PathBuf,
    /// Publish a fresh packed layout that requires the packed repository reader.
    #[arg(long)]
    packed: bool,
    /// Keep the compatibility loose receiver instead of reusing complete compact source packs.
    #[arg(long, conflicts_with = "packed")]
    loose: bool,
    /// Admit this many decoded local transfer bytes instead of the usual 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Verify and publish repository history without materializing working files.
    #[arg(long)]
    no_checkout: bool,
    /// Copy an exact verified source pack instead of encoding it a second time when possible.
    #[arg(long, requires = "packed")]
    reuse_pack: bool,
}

fn packed_local_clone(
    packed: ravel::bundle::PackedRestoreReceipt,
    report_reuse: bool,
    automatic: bool,
) -> serde_json::Value {
    let mut reply = json!({"schema":1,"transfer":packed.bundle,"pack":packed.pack,
        "minimum_repository_schema":packed.minimum_repository_schema});
    if let Some(metadata) = packed.metadata_pack {
        reply["metadata_pack"] = json!(metadata);
    }
    if let Some(groups) = packed.metadata_groups {
        reply["metadata_groups"] = json!(groups);
    }
    if report_reuse {
        reply["reused_blob_pack"] = json!(packed.reused_blob_pack);
    }
    let multiple = !packed.additional_packs.is_empty();
    if multiple {
        reply["additional_packs"] = json!(packed.additional_packs);
    }
    if automatic {
        reply["storage_selection"] = json!(if multiple {
            "exact_compact_source_packs"
        } else {
            "exact_compact_source_pack"
        });
    }
    reply
}

#[derive(clap::Args)]
pub(super) struct RemotePullArgs {
    path: PathBuf,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    /// Refuse before fetching or changing the worktree if this ref advanced.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    /// Admit this many decoded filesystem transfer bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[derive(Subcommand)]
pub(super) enum RemoteCommand {
    /// Use a verified, explicitly configured S3-compatible remote.
    #[cfg(feature = "s3")]
    S3(S3Args),
    /// Probe an explicitly trusted ZeroS3 program, then use verified local S3 exchange.
    #[cfg(feature = "s3")]
    Zeros3 {
        /// Local trusted ZeroS3 executable; Ravel invokes its documented probe.
        #[arg(long)]
        program: PathBuf,
        #[command(flatten)]
        remote: S3Args,
    },
    Init(RemoteInitArgs),
    List {
        path: PathBuf,
    },
    /// Read one filesystem-remote branch ref without listing or fetching.
    Head {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
    /// Compare exact local and filesystem-remote Commit histories without fetching.
    Compare {
        path: PathBuf,
        #[arg(long, default_value = "@")]
        from: Revision,
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
    #[command(flatten)]
    Project(FileProjectCommand),
    /// Publish a fast-forward at the expected ref (omit --expect for a new ref).
    Push(RemotePushArgs),
    /// Receive into a new inactive tracking branch without editing files.
    Fetch(RemoteFetchArgs),
    /// Restore and verify a working clone into a fresh location.
    Clone(RemoteCloneArgs),
    /// Export exact selected paths without cloning repository history.
    ExportPaths {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        /// Refuse if the named ref no longer points to this exact Commit.
        #[arg(long)]
        expect_head: Option<ObjectId>,
        #[arg(long = "select", required = true)]
        paths: Vec<ravel::path::RepoPath>,
        #[arg(long)]
        into: PathBuf,
    },
    /// Apply a guarded fast-forward to the active worktree.
    Pull(RemotePullArgs),
}
fn named_head(branch: &BranchName, head: Option<ObjectId>) -> serde_json::Value {
    json!({"schema":1,"branch":branch.as_str(),"head":head.map(|id| id.to_string())})
}

#[derive(clap::Args)]
pub(super) struct ProjectWorkspaceScopeArgs {
    #[arg(long = "component", required_unless_present_any = ["paths", "paths_from"])]
    components: Vec<String>,
    /// Exact mount or path under a mount; repeat to select several paths.
    #[arg(long = "select", conflicts_with_all = ["components", "paths_from"])]
    paths: Vec<ravel::path::RepoPath>,
    /// Read a bounded UTF-8 file of literal mounted selectors, one per line.
    #[arg(long, conflicts_with_all = ["components", "paths", "include_dependencies"])]
    paths_from: Option<PathBuf>,
    /// Maximum input manifest bytes, default 1 MiB.
    #[arg(long, requires = "paths_from")]
    paths_byte_budget: Option<u64>,
    #[arg(long, requires = "components", conflicts_with_all = ["paths", "paths_from"])]
    include_dependencies: bool,
}

impl ProjectWorkspaceScopeArgs {
    fn read_manifest(&self) -> io::Result<Option<Vec<ravel::path::RepoPath>>> {
        if self.components.is_empty() && self.paths.is_empty() && self.paths_from.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "specify --component, --select, or --paths-from for Project workspace export",
            ));
        }
        if (!self.paths.is_empty() || self.paths_from.is_some())
            && (!self.components.is_empty() || self.include_dependencies)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "exact paths cannot be combined with components or dependencies",
            ));
        }
        self.paths_from
            .as_ref()
            .map(|input| {
                ravel::project_exchange::read_workspace_path_manifest(
                    input,
                    self.paths_byte_budget.unwrap_or(1 << 20),
                )
            })
            .transpose()
    }

    fn selection(
        &self,
        expect_snapshot: Option<ObjectId>,
    ) -> ravel::project_exchange::RemoteWorkspaceSelection<'_> {
        ravel::project_exchange::RemoteWorkspaceSelection {
            components: &self.components,
            include_dependencies: self.include_dependencies,
            expect_snapshot,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum FileProjectCommand {
    /// Publish an exact Project Snapshot to a filesystem remote ref.
    #[command(name = "project-push")]
    Push {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        from: ravel::snapshots::SnapshotSelector,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        expect: Option<ObjectId>,
        /// Explicit decoded byte budget for the filesystem object-bank transfer.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Restore a filesystem remote Project into a new directory.
    #[command(name = "project-clone")]
    Clone {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        /// Refuse before opening the archive or resume stage if the source moved.
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
        #[arg(long, default_value = "main")]
        reference: BranchName,
        /// Explicit decoded byte budget for the filesystem object-bank transfer.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Bring verified Project history into a tracking name, not a published ref.
    #[command(name = "project-fetch")]
    Fetch {
        path: PathBuf,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long = "into")]
        tracking: BranchName,
        /// Require the exact source Snapshot before copying any objects.
        #[arg(long)]
        expect_snapshot: ObjectId,
        /// Require this current tracking Snapshot; otherwise the name must be new.
        #[arg(long)]
        expect_tracking: Option<ObjectId>,
        /// Explicit decoded byte budget for the filesystem object-bank transfer.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Describe exact Project component pins without copying any object bodies.
    #[command(name = "project-describe")]
    Describe {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
    /// Restore one exact published component without transferring its siblings.
    #[command(name = "project-clone-component")]
    CloneComponent {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        component: String,
        /// Refuse before reading objects if the named Project ref has advanced.
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
        /// Store this exact history in an independent packed native pool.
        #[arg(long)]
        packed: bool,
        /// Admit this many decoded bytes for the selected component closure.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Export selected paths from one exact published Project component.
    #[command(name = "project-export-paths")]
    ExportPaths {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        component: String,
        #[arg(long = "select", required = true)]
        paths: Vec<ravel::path::RepoPath>,
        /// Refuse before reading objects if the named Project ref has advanced.
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
    },
    /// Export exact components or composed paths into one fresh plain workspace.
    #[command(name = "project-export-workspace")]
    ExportWorkspace {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[command(flatten)]
        scope: ProjectWorkspaceScopeArgs,
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
    },
    /// List the named refs for one Project on a filesystem remote.
    #[command(name = "project-refs")]
    Refs {
        path: PathBuf,
        #[arg(long)]
        project: uuid::Uuid,
    },
}

pub(super) fn run(cli: &crate::Cli, c: &RemoteCommand) -> io::Result<()> {
    let result = match c {
        #[cfg(feature = "s3")]
        RemoteCommand::S3(args) => s3(cli, args)?,
        #[cfg(feature = "s3")]
        RemoteCommand::Zeros3 { program, remote } => {
            crate::cli_zeros3::probe(program, &remote.endpoint, &remote.region)?;
            s3(cli, remote)?
        }
        RemoteCommand::Init(RemoteInitArgs {
            path,
            seed,
            seed_commit,
            byte_budget,
        }) => {
            if let (Some(source), Some(tip)) = (seed, seed_commit) {
                let repo = ravel::repository::Repository::open(source)?;
                let seeded = LocalRemote::initialize_seeded(path, &repo, *tip, *byte_budget)?;
                json!({"schema":1,"root":std::fs::canonicalize(path)?,"seed":seeded})
            } else {
                let remote = LocalRemote::initialize(path)?;
                json!({"schema":1,"root":remote.root()})
            }
        }
        RemoteCommand::List { path } => {
            let rows: Vec<_> = LocalRemote::open(path)?
                .branches()?
                .into_iter()
                .map(|(branch, head)| json!({"branch":branch.as_str(),"head":head.to_string()}))
                .collect();
            json!({"schema":1,"branches":rows})
        }
        RemoteCommand::Head { path, branch } => {
            named_head(branch, LocalRemote::open(path)?.head(branch)?)
        }
        RemoteCommand::Compare { path, from, branch } => {
            let repository = crate::repository_at(cli)?;
            json!({"schema":1,"comparison":LocalRemote::open(path)?.compare_history(&repository,from,branch)?})
        }
        RemoteCommand::Project(FileProjectCommand::Push {
            path,
            from,
            branch,
            expect,
            byte_budget,
        }) => {
            let at = cli
                .at
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let project = crate::cli_project::project_at(&at)?;
            json!({"schema":1,"project_transfer":LocalRemote::open(path)?.push_project_with_budget(&project,from,branch,*expect,*byte_budget)?})
        }
        RemoteCommand::Project(FileProjectCommand::Clone {
            path,
            project,
            branch,
            expect_snapshot,
            into,
            reference,
            byte_budget,
        }) => {
            json!({"schema":1,"project_transfer":LocalRemote::open(path)?.clone_project_with_budget(*project,branch,into,reference,*expect_snapshot,*byte_budget)?})
        }
        RemoteCommand::Project(FileProjectCommand::Fetch {
            path,
            branch,
            tracking,
            expect_snapshot,
            expect_tracking,
            byte_budget,
        }) => {
            let at = cli.at.clone().map_or_else(std::env::current_dir, Ok)?;
            let project = crate::cli_project::project_at(&at)?;
            let receipt = LocalRemote::open(path)?.fetch_project_with_budget(
                &project,
                branch,
                tracking,
                *expect_snapshot,
                *expect_tracking,
                *byte_budget,
            )?;
            json!({"schema":1,"project_fetch":receipt})
        }
        RemoteCommand::Project(FileProjectCommand::Describe {
            path,
            project,
            branch,
        }) => {
            json!({"schema":1,"branch":branch.as_str(),
                "inventory":LocalRemote::open(path)?.describe_project(*project,branch)?})
        }
        RemoteCommand::Project(FileProjectCommand::CloneComponent {
            path,
            project,
            branch,
            component,
            expect_snapshot,
            into,
            packed,
            byte_budget,
        }) => {
            json!({"schema":1,"projection":LocalRemote::open(path)?.clone_project_component_with_options(*project,branch,component,*expect_snapshot,into,ravel::local_remote::ComponentCloneOptions{packed:*packed,byte_budget:*byte_budget})?})
        }
        RemoteCommand::Project(FileProjectCommand::ExportPaths {
            path,
            project,
            branch,
            component,
            paths,
            expect_snapshot,
            into,
        }) => {
            json!({"schema":1,"export":LocalRemote::open(path)?.export_project_paths_at(*project,branch,component,paths,*expect_snapshot,into)?})
        }
        RemoteCommand::Project(FileProjectCommand::ExportWorkspace {
            path,
            project,
            branch,
            scope,
            expect_snapshot,
            into,
        }) => {
            let manifest = scope.read_manifest()?;
            let remote = LocalRemote::open(path)?;
            let export = if let Some(paths) = manifest {
                remote.export_project_workspace_manifest(
                    *project,
                    branch,
                    &paths,
                    *expect_snapshot,
                    into,
                )?
            } else if scope.paths.is_empty() {
                remote.export_project_workspace(
                    *project,
                    branch,
                    &scope.selection(*expect_snapshot),
                    into,
                )?
            } else {
                remote.export_project_workspace_paths(
                    *project,
                    branch,
                    &scope.paths,
                    *expect_snapshot,
                    into,
                )?
            };
            json!({"schema":1,"workspace_export":export})
        }
        RemoteCommand::Project(FileProjectCommand::Refs { path, project }) => {
            json!({"schema":1,"project_refs":LocalRemote::open(path)?.project_refs(*project)?})
        }
        RemoteCommand::Push(RemotePushArgs {
            path,
            from,
            branch,
            expect,
            byte_budget,
        }) => {
            json!({"schema":1,"transfer":LocalRemote::open(path)?.push_with_budget(&crate::repository_at(cli)?,from,branch,*expect,*byte_budget)?})
        }
        RemoteCommand::Fetch(RemoteFetchArgs {
            path,
            branch,
            into,
            base,
            expect_head,
            byte_budget,
        }) => {
            json!({"schema":1,"transfer":LocalRemote::open(path)?.fetch_at_with_budget(branch,&crate::repository_at(cli)?,into,*base,*expect_head,*byte_budget)?})
        }
        RemoteCommand::Clone(RemoteCloneArgs {
            path,
            branch,
            expect_head,
            into,
            packed,
            loose,
            byte_budget,
            no_checkout,
            reuse_pack,
        }) => {
            if (!*packed && *reuse_pack) || (*loose && *packed) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--reuse-pack requires --packed; --loose excludes --packed",
                ));
            }
            let remote = LocalRemote::open(path)?;
            if *packed {
                let result = remote.clone_to_packed_at_with_options(
                    branch,
                    *expect_head,
                    into,
                    ravel::local_remote::PackedCloneOptions {
                        byte_budget: *byte_budget,
                        checkout: !*no_checkout,
                        reuse_blob_pack: *reuse_pack,
                    },
                )?;
                packed_local_clone(result, *reuse_pack, false)
            } else if *loose {
                let transfer = if *no_checkout {
                    remote.clone_history_at_with_budget(branch, *expect_head, into, *byte_budget)?
                } else {
                    remote.clone_to_at_with_budget(branch, *expect_head, into, *byte_budget)?
                };
                json!({"schema":1,"transfer":transfer})
            } else {
                use ravel::local_remote::LocalCloneOutcome::{Loose, Packed};
                match remote.clone_adaptively_with_checkout(
                    branch,
                    *expect_head,
                    into,
                    *byte_budget,
                    !*no_checkout,
                )? {
                    Loose(result) => json!({"schema":1,"transfer":result}),
                    Packed(result) => packed_local_clone(*result, true, true),
                }
            }
        }
        RemoteCommand::ExportPaths {
            path,
            branch,
            expect_head,
            paths,
            into,
        } => {
            json!({"schema":1,"export":LocalRemote::open(path)?.export_paths_at(branch,paths,*expect_head,into)?})
        }
        RemoteCommand::Pull(RemotePullArgs {
            path,
            branch,
            expect_head,
            byte_budget,
        }) => {
            #[cfg(any(unix, windows))]
            {
                json!({"schema":1,"commit":LocalRemote::open(path)?.pull_fast_forward_at_with_budget(branch,&crate::repository_at(cli)?,*expect_head,*byte_budget)?.to_string()})
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = (path, branch, expect_head, byte_budget);
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "fast-forward worktree pull is not qualified on this platform",
                ));
            }
        }
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{result}")
    } else if let Some(receipt) = result.get("project_fetch") {
        writeln!(
            out,
            "Fetched Snapshot {} as tracking:{} ({} copied, {} reused)",
            receipt["snapshot"].as_str().unwrap_or_default(),
            receipt["tracking"].as_str().unwrap_or_default(),
            receipt["copied_objects"],
            receipt["reused_objects"]
        )
    } else if let Some(receipt) = result.get("project_transfer") {
        writeln!(
            out,
            "Transferred Project {} through Snapshot {}",
            receipt["project"], receipt["snapshot"]
        )
    } else if let Some(head) = result
        .get("head")
        .filter(|_| result.get("branch").is_some())
    {
        writeln!(
            out,
            "{}: {}",
            result["branch"].as_str().unwrap_or_default(),
            head.as_str().unwrap_or("(no remote branch)")
        )
    } else if let Some(comparison) = result.get("comparison") {
        writeln!(
            out,
            "Local {} vs {}: {}",
            comparison["local"].as_str().unwrap_or_default(),
            comparison["remote"]
                .as_str()
                .unwrap_or("(no remote branch)"),
            comparison["relation"].as_str().unwrap_or_default()
        )?;
        if let (Some(local), Some(remote)) = (
            comparison["local_only"].as_u64(),
            comparison["remote_only"].as_u64(),
        ) {
            writeln!(
                out,
                "{local} local-only commits, {remote} remote-only commits; verified commit ancestry, not payloads."
            )?;
            for base in comparison["merge_bases"].as_array().into_iter().flatten() {
                writeln!(out, "  common base: {}", base.as_str().unwrap_or_default())?;
            }
        }
        Ok(())
    } else if let Some(transfer) = result.get("transfer") {
        if let Some(pack) = result.get("pack") {
            writeln!(
                out,
                "Verified a packed clone with {} Blobs",
                pack["entries"]
            )?;
        }
        writeln!(
            out,
            "Transferred {} objects for {}",
            transfer["objects"],
            transfer["commit"].as_str().unwrap_or_default()
        )
    } else if let Some(workspace) = result.get("workspace_export") {
        writeln!(
            out,
            "Exported {} components of Snapshot {} into a plain directory",
            workspace["components"].as_array().map_or(0, Vec::len),
            workspace["snapshot"].as_str().unwrap_or_default()
        )
    } else if let Some(inventory) = result.get("inventory") {
        writeln!(
            out,
            "Project {} branch {} at Snapshot {} (verified metadata only)",
            inventory["project"].as_str().unwrap_or_default(),
            result["branch"].as_str().unwrap_or_default(),
            inventory["snapshot"].as_str().unwrap_or_default()
        )?;
        for row in inventory["components"].as_array().into_iter().flatten() {
            writeln!(
                out,
                "{} {} {}",
                row["name"].as_str().unwrap_or_default(),
                row["mount"].as_str().unwrap_or_default(),
                row["commit"].as_str().unwrap_or_default()
            )?;
        }
        Ok(())
    } else if let Some(rows) = result["project_refs"].as_array() {
        for row in rows {
            writeln!(
                out,
                "{} {}",
                row["branch"].as_str().unwrap_or_default(),
                row["snapshot"].as_str().unwrap_or_default()
            )?;
        }
        Ok(())
    } else if let Some(rows) = result["branches"].as_array() {
        for row in rows {
            writeln!(
                out,
                "{} {}",
                row["branch"].as_str().unwrap_or_default(),
                row["head"].as_str().unwrap_or_default()
            )?;
        }
        Ok(())
    } else if let Some(commit) = result["commit"].as_str() {
        writeln!(out, "Active commit {commit}")
    } else if let Some(id) = result["s3_remote"].as_str() {
        writeln!(out, "Initialized S3 remote {id}")
    } else {
        writeln!(
            out,
            "Initialized filesystem remote {}",
            result["root"].as_str().unwrap_or_default()
        )
    }
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
pub(super) struct S3Args {
    #[arg(long)]
    endpoint: String,
    #[arg(long, default_value = "us-east-1")]
    region: String,
    #[arg(long)]
    bucket: String,
    #[arg(long)]
    prefix: String,
    /// Reuse an existing exact --resume-dir without writing to it.
    #[arg(long, global = true)]
    resume_read_only: bool,
    #[command(subcommand)]
    command: S3Command,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3RepositoryPushArgs {
    #[arg(long, default_value = "@")]
    from: Revision,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    expect: Option<ObjectId>,
    /// Admit this many standalone repository object bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3RepositoryFetchArgs {
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    into: BranchName,
    #[arg(long)]
    base: Option<ObjectId>,
    /// Refuse if the named ref no longer points to this exact Commit.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    /// Store verified large-Blob parts in a separate, exact-head Unix directory.
    #[arg(long, requires = "expect_head")]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Admit this many standalone repository object bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3RepositoryCloneArgs {
    #[arg(long, default_value = "main")]
    branch: BranchName,
    /// Refuse if the named ref no longer points to this exact Commit.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    #[arg(long)]
    into: PathBuf,
    /// Verify and publish repository history without materializing working files.
    #[arg(long)]
    no_checkout: bool,
    /// Save checked large-Blob parts in a private exact-ref Unix directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Admit this many standalone repository object bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3RepositoryPullArgs {
    #[arg(long, default_value = "main")]
    branch: BranchName,
    /// Refuse before fetching or changing the worktree if this ref advanced.
    #[arg(long)]
    expect_head: Option<ObjectId>,
    /// Admit this many standalone repository object bytes instead of 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupAdmission {
    /// Logical distinct payload bytes admitted by the checked archive.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Encoded pack plus manifest bytes admitted for transfer (default: 2 GiB).
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupPushArgs {
    backup: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    /// Optional recovery channel to advance only after full verified upload.
    #[arg(long)]
    channel: Option<BranchName>,
    /// Prior exact backup ID. Omit this when creating a new channel.
    #[arg(long, requires = "channel")]
    expect_channel: Option<ObjectId>,
    #[command(flatten)]
    admission: S3PinBackupAdmission,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupFetchArgs {
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
    #[command(flatten)]
    admission: S3PinBackupAdmission,
    /// Retain checked parts in a private cache bound to this exact backup.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit retained encoded part bytes, independently of archive budgets.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupInspectArgs {
    id: ObjectId,
    #[command(flatten)]
    admission: S3PinBackupAdmission,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupProjectArgs {
    /// Exact independently recorded backup identity.
    id: ObjectId,
    #[arg(long)]
    pin: BranchName,
    #[arg(long)]
    expect_artifact: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Select exact relative file paths (repeatable).
    #[arg(long = "select", required = true)]
    files: Vec<ravel::path::RepoPath>,
    /// Maximum logical bytes of selected output files.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Maximum manifest plus verified part bytes read, not the whole pack size.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupImportAllArgs {
    /// Exact independently recorded backup identity.
    id: ObjectId,
    /// Optional local namespace for every imported pin.
    #[arg(long)]
    prefix: Option<BranchName>,
    #[arg(long)]
    project: bool,
    /// Aggregate distinct decoded bytes across the complete pin set.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Complete encoded pack plus manifest budget, before any part request.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupImportArgs {
    /// Exact independently recorded backup identity.
    id: ObjectId,
    #[arg(long)]
    pin: BranchName,
    #[arg(long)]
    expect_artifact: ObjectId,
    /// Use this local pin name instead of the archive name.
    #[arg(long = "as")]
    local_name: Option<BranchName>,
    #[arg(long)]
    project: bool,
    /// Maximum logical bytes of the one pinned artifact.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Maximum manifest plus verified part bytes read, not the whole backup size.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3PinBackupSeedArgs {
    /// Exact independently recorded backup identity.
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Maximum checked part bytes to retain (default: 512 MiB).
    #[arg(long)]
    resume_byte_budget: Option<u64>,
    /// Maximum manifest and part bytes to admit (default: 2 GiB).
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

// Keep large release and range builders off the nested S3 command frame.
#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ReleasePushArgs {
    archive: PathBuf,
    #[arg(long)]
    expect: ObjectId,
    /// Explicit logical artifact admission for a large archive.
    #[arg(long)]
    artifact_budget: Option<u64>,
    #[command(flatten)]
    source_admission: crate::cli_project::ReleaseSourceAdmission,
    /// Bound S3 payload bytes independently of source and logical artifact admission.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    /// Verify the sealed source in private packed repositories, without changing the archive.
    #[arg(long)]
    packed_source: bool,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ReleaseFetchArgs {
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Explicit logical artifact admission before requesting any payload.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Keep independently verified parts in this private Unix directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    #[command(flatten)]
    source_admission: crate::cli_project::ReleaseSourceAdmission,
    /// Bound S3 payload bytes independently of source and logical artifact admission.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    /// Verify the sealed source in private packed repositories, without changing the archive.
    #[arg(long)]
    packed_source: bool,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ReleaseFetchSourceArgs {
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Verify native source using independent packed repositories.
    #[arg(long)]
    packed_source: bool,
    /// Save the original manifest and sealed source for offline comparison instead of a Project.
    #[arg(long)]
    capsule: bool,
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    #[command(flatten)]
    source_admission: crate::cli_project::ReleaseSourceAdmission,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ReleaseFetchOutputsArgs {
    id: ObjectId,
    #[arg(long)]
    artifact: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Recover only this exact output path; repeat for more.
    #[arg(long = "select")]
    paths: Vec<ravel::path::RepoPath>,
    /// Maximum logical bytes across the selected outputs.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Keep independently verified parts in this private Unix directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Bound S3 payload bytes independently of source and logical artifact admission.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ArtifactPushArgs {
    id: ObjectId,
    #[arg(long)]
    project: bool,
    /// Maximum logical artifact bytes to publish. Defaults to 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ArtifactFetchArgs {
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
    /// Recover only this exact file; repeat for several paths.
    #[arg(long = "select")]
    paths: Vec<ravel::path::RepoPath>,
    /// Maximum logical bytes across selected paths. Defaults to 512 MiB.
    #[arg(long)]
    artifact_budget: Option<u64>,
    /// Keep independently verified parts in this private Unix directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3BlobRangeWitnessArgs {
    id: ObjectId,
    #[arg(long)]
    into: PathBuf,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3BlobRangeArgs {
    id: ObjectId,
    #[arg(long)]
    expect_layout: ObjectId,
    #[arg(long)]
    offset: u64,
    #[arg(long)]
    length: u64,
    #[arg(long)]
    into: PathBuf,
    /// Maximum checked body bytes to read. Defaults to 64 MiB.
    #[arg(long)]
    download_budget: Option<u64>,
    /// Read smaller checked windows from an exact independently pinned witness.
    #[arg(long, requires = "expect_witness")]
    witness: Option<PathBuf>,
    #[arg(long, requires = "witness")]
    expect_witness: Option<ObjectId>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectArchivePathsArgs {
    /// A framed archive name under archive-backups, or a native:ID publication selector.
    archive_name: String,
    #[arg(long)]
    expect_project: uuid::Uuid,
    #[arg(long)]
    expect_snapshot: ObjectId,
    /// Select an exact path in the Project's composed workspace.
    #[arg(long = "path", required = true)]
    paths: Vec<ravel::path::RepoPath>,
    #[arg(long)]
    into: PathBuf,
    /// Admit this many transferred bytes instead of 2 GiB.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    /// Limit decoded frame and directory work separately from transfer.
    #[arg(long)]
    decode_byte_budget: Option<u64>,
    /// Limit checked typed body payload bytes, default 2 GiB.
    #[arg(long)]
    byte_budget: Option<u64>,
    #[arg(long)]
    object_budget: Option<usize>,
    #[arg(long)]
    metadata_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectArchiveCheckArgs {
    /// A direct archive name or exact native:ID publication selector.
    archive_name: String,
    /// Independently pinned Project UUID.
    #[arg(long)]
    expect_project: uuid::Uuid,
    /// Independently pinned primary Snapshot ID.
    #[arg(long)]
    expect_snapshot: ObjectId,
    /// Directory for a private canonical archive spool (default: system temporary directory).
    #[arg(long)]
    scratch: Option<PathBuf>,
    /// Admit this many transferred bytes instead of 2 GiB.
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    /// Bound checked typed body payload bytes (default: 2 GiB).
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Bound the number of canonical native records.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Bound retained record metadata and reassembly index overhead.
    #[arg(long)]
    metadata_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectArchivePushArgs {
    /// Local verified Project archive: raw, compact, or family-framed.
    archive: PathBuf,
    /// Independently pinned Project UUID.
    #[arg(long)]
    expect_project: uuid::Uuid,
    /// Independently pinned primary Snapshot ID.
    #[arg(long)]
    expect_snapshot: ObjectId,
    /// Directory for private verified preparation (default: system temporary directory).
    #[arg(long)]
    scratch: Option<PathBuf>,
    /// Bound the encoded input and immutable descriptor bytes (default: 2 GiB).
    #[arg(long)]
    transfer_byte_budget: Option<u64>,
    /// Bound verified typed body payload bytes (default: 2 GiB).
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Bound the number of canonical native records.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Bound retained record metadata.
    #[arg(long)]
    metadata_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(Subcommand)]
enum S3Command {
    /// Use a disposable object to diagnose conditional write compatibility; publish nothing.
    ProbeConditionalWrites,
    /// Exercise both conditional write guards, then initialize a new prefix.
    Init {
        /// Allow any single Blob within the existing total transfer budget; requires current Ravel readers.
        #[arg(long)]
        wide_blobs: bool,
    },
    /// Publish an exact portable artifact backup without moving any remote ref.
    PinBackupPush(S3PinBackupPushArgs),
    /// Observe an offsite channel's exact backup ID without downloading it.
    PinBackupChannel {
        name: BranchName,
    },
    /// Recover an exact portable artifact backup into a new directory.
    PinBackupFetch(S3PinBackupFetchArgs),
    /// Recover exact selected files without downloading a complete artifact backup.
    PinBackupProject(S3PinBackupProjectArgs),
    /// Restore one offsite artifact into a local Runtime pin without importing a Run.
    PinBackupImport(S3PinBackupImportArgs),
    /// Verify and restore a whole offsite pin set without staging an encoded pack.
    PinBackupImportAll(S3PinBackupImportAllArgs),
    /// Prepare a new portable read-only resume seed without recovering the archive.
    PinBackupSeed(S3PinBackupSeedArgs),
    /// Inspect one exact backup manifest and budget requirements without requesting any parts.
    PinBackupInspect(S3PinBackupInspectArgs),
    /// Recover exact mounted paths from a framed offsite Project archive.
    ProjectArchivePaths(S3ProjectArchivePathsArgs),
    /// Verify all records, exact pins and checksum of an offsite Project archive.
    ProjectArchiveCheck(S3ProjectArchiveCheckArgs),
    /// Publish exactly one immutable Project archive without writing a remote ref.
    ProjectArchivePush(S3ProjectArchivePushArgs),
    /// Publish an immutable verified static release archive.
    ReleasePush(S3ReleasePushArgs),
    /// Inspect an exact remote release descriptor without fetching source or output parts.
    ReleaseInspect {
        id: ObjectId,
        /// Compare expected payload bytes with this transfer budget (default: 2 GiB).
        #[arg(long)]
        transfer_byte_budget: Option<u64>,
    },
    /// Compare two pinned release descriptors without downloading any body parts.
    ReleaseCompare {
        before: ObjectId,
        after: ObjectId,
        /// Also compare exact output paths, modes, and Blob identities for this service.
        #[arg(long)]
        service: Option<String>,
    },
    /// Recover a verified static release archive into a new directory.
    ReleaseFetch(S3ReleaseFetchArgs),
    /// Restore only the native Project source of an exact release, without fetching outputs.
    ReleaseFetchSource(S3ReleaseFetchSourceArgs),
    /// Recover exact selected release outputs without downloading their source capsule.
    ReleaseFetchOutputs(S3ReleaseFetchOutputsArgs),
    /// Upload one verified artifact by its complete content ID, not its Run.
    ArtifactPush(S3ArtifactPushArgs),
    /// Restore one exact artifact to a fresh directory without importing provenance.
    ArtifactFetch(S3ArtifactFetchArgs),
    #[command(flatten)]
    Project(S3ProjectCommand),
    List {
        /// List Snapshot heads for this exact Project ID rather than repository branches.
        #[arg(long)]
        project: Option<uuid::Uuid>,
        /// Return up to this many sorted names, even on remotes with thousands of branches.
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..=1024))]
        limit: Option<u16>,
        /// Exclude this branch and all earlier names; use the preceding page's next_after.
        #[arg(long, requires = "limit")]
        after: Option<BranchName>,
        /// List only descendants of this slash-separated branch namespace.
        #[arg(long, requires = "limit")]
        scope: Option<BranchName>,
    },
    /// Read one S3 branch ref without listing or fetching.
    Head {
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
    /// Verify one complete segmented Blob before recording its exact layout identity.
    BlobLayout {
        id: ObjectId,
        /// Maximum bytes to read in verifying the whole Blob. Defaults to 512 MiB.
        #[arg(long)]
        download_budget: Option<u64>,
        /// Prove the layout from the local repository's exact Blob, without fetching remote bodies.
        #[arg(long, conflicts_with = "download_budget")]
        local_proof: bool,
    },
    /// Write a narrow-read witness from an exact local Blob and its verified remote layout.
    BlobRangeWitness(S3BlobRangeWitnessArgs),
    /// Read exact range bytes under an independently known, verified layout ID.
    BlobRange(S3BlobRangeArgs),
    /// Upload the exact verified closure before advancing the expected remote head.
    Push(S3RepositoryPushArgs),
    /// Receive exact immutable objects on a new inactive branch.
    Fetch(S3RepositoryFetchArgs),
    Clone(S3RepositoryCloneArgs),
    /// Download selected exact paths without cloning the remote graph.
    ExportPaths {
        #[arg(long, default_value = "main")]
        branch: BranchName,
        /// Refuse if the named ref no longer points to this exact Commit.
        #[arg(long)]
        expect_head: Option<ObjectId>,
        #[arg(long = "select", required = true)]
        paths: Vec<ravel::path::RepoPath>,
        #[arg(long)]
        into: PathBuf,
    },
    Pull(S3RepositoryPullArgs),
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectPushArgs {
    #[arg(long, default_value = "main")]
    from: ravel::snapshots::SnapshotSelector,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    expect: Option<ObjectId>,
    /// Explicitly admit this many decoded Project object bytes.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Publish a paged object catalog for wider Projects; older readers refuse.
    #[arg(long)]
    paged_bank: bool,
    /// Write bounded compressed catalog pages. Implies a paged bank.
    #[arg(long)]
    compact_catalog: bool,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectCloneArgs {
    #[arg(long)]
    project: uuid::Uuid,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    /// Refuse before opening the archive or resume stage if the source moved.
    #[arg(long)]
    expect_snapshot: Option<ObjectId>,
    #[arg(long)]
    into: PathBuf,
    #[arg(long, default_value = "main")]
    reference: BranchName,
    /// Save and reuse checked parts in this private, exact-pinned Unix directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Explicitly admit this many decoded Project object bytes.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Recover from this exact immutable bank without reading a remote ref.
    #[arg(long, requires = "expect_snapshot", conflicts_with = "branch")]
    bank: Option<ObjectId>,
    /// Stream verified history into independent packed repository pools.
    #[arg(long, requires = "expect_snapshot")]
    packed: bool,
    /// Soft per-pack stored-data target. One wider Blob may occupy a pack by itself.
    #[arg(long, requires = "packed")]
    pack_target_bytes: Option<u64>,
    /// Write structured transfer phases to stderr, leaving stdout for the receipt.
    #[arg(long, requires = "packed")]
    progress: bool,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectFetchArgs {
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long = "into")]
    tracking: BranchName,
    #[arg(long)]
    expect_snapshot: ObjectId,
    #[arg(long)]
    expect_tracking: Option<ObjectId>,
    /// Reuse verified parts in an independent, exact-pinned private directory.
    #[arg(long)]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Prefer using checked local metadata to downloading it from the provider.
    #[arg(long)]
    reuse_local_metadata: bool,
    /// Explicitly admit this many decoded Project object bytes.
    #[arg(long)]
    byte_budget: Option<u64>,
}

#[cfg(feature = "s3")]
#[derive(clap::Args)]
struct S3ProjectCloneComponentArgs {
    #[arg(long)]
    project: uuid::Uuid,
    #[arg(long, default_value = "main")]
    branch: BranchName,
    #[arg(long)]
    component: String,
    /// Refuse before reading objects if the named Project ref has advanced.
    #[arg(long)]
    expect_snapshot: Option<ObjectId>,
    #[arg(long)]
    into: PathBuf,
    /// Explicitly admit this many decoded Project object bytes.
    #[arg(long)]
    byte_budget: Option<u64>,
    /// Stream the selected component into a verified packed native repository.
    #[arg(long)]
    packed: bool,
    /// Soft per-pack stored-data target. One wider Blob may occupy a pack by itself.
    #[arg(long, requires = "packed")]
    pack_target_bytes: Option<u64>,
    /// Resume checked segmented parts in an independent private Unix directory.
    #[arg(long, requires = "expect_snapshot")]
    resume_dir: Option<PathBuf>,
    /// Limit verified part cache storage; defaults to 512 MiB.
    #[arg(long, requires = "resume_dir")]
    resume_byte_budget: Option<u64>,
    /// Read only paged catalog ranges needed by this component, not the whole bank.
    #[arg(long)]
    sparse_catalog: bool,
    /// Recover from this exact immutable bank without reading a remote ref.
    #[arg(long, requires = "expect_snapshot", conflicts_with = "branch")]
    bank: Option<ObjectId>,
}

#[cfg(feature = "s3")]
#[derive(Subcommand)]
enum S3ProjectCommand {
    /// Publish an exact Project Snapshot history by conditional ref update.
    #[command(name = "project-push")]
    Push(S3ProjectPushArgs),
    /// Restore a verified Project archive from a remote ref into a new directory.
    #[command(name = "project-clone")]
    Clone(S3ProjectCloneArgs),
    /// Bring verified S3 Project history into a tracking name, not a published ref.
    #[command(name = "project-fetch")]
    Fetch(S3ProjectFetchArgs),
    /// Describe exact Project component pins without downloading any object bodies.
    #[command(name = "project-describe")]
    Describe {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
    },
    /// Capture an exact immutable bank reference for independent read mirrors.
    #[command(name = "project-bank-pin")]
    BankPin {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
    },
    /// Restore one exact Project component without fetching sibling objects.
    #[command(name = "project-clone-component")]
    CloneComponent(S3ProjectCloneComponentArgs),
    /// Export selected paths from one exact published Project component.
    #[command(name = "project-export-paths")]
    ExportPaths {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[arg(long)]
        component: String,
        #[arg(long = "select", required = true)]
        paths: Vec<ravel::path::RepoPath>,
        /// Refuse before reading objects if the named Project ref has advanced.
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
    },
    /// Export exact components or composed paths into one fresh plain workspace.
    #[command(name = "project-export-workspace")]
    ExportWorkspace {
        #[arg(long)]
        project: uuid::Uuid,
        #[arg(long, default_value = "main")]
        branch: BranchName,
        #[command(flatten)]
        scope: ProjectWorkspaceScopeArgs,
        #[arg(long)]
        expect_snapshot: Option<ObjectId>,
        #[arg(long)]
        into: PathBuf,
    },
}

#[cfg(feature = "s3")]
fn s3(cli: &crate::Cli, args: &S3Args) -> io::Result<serde_json::Value> {
    use ravel::s3_remote::{S3Config, S3Remote};
    let (resume_dir, resume_budget) = match &args.command {
        S3Command::Fetch(S3RepositoryFetchArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::Clone(S3RepositoryCloneArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::PinBackupFetch(S3PinBackupFetchArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::ReleaseFetch(S3ReleaseFetchArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::ReleaseFetchSource(S3ReleaseFetchSourceArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::ReleaseFetchOutputs(S3ReleaseFetchOutputsArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::ArtifactFetch(S3ArtifactFetchArgs {
            resume_dir,
            resume_byte_budget,
            ..
        })
        | S3Command::Project(
            S3ProjectCommand::Clone(S3ProjectCloneArgs {
                resume_dir,
                resume_byte_budget,
                ..
            })
            | S3ProjectCommand::Fetch(S3ProjectFetchArgs {
                resume_dir,
                resume_byte_budget,
                ..
            })
            | S3ProjectCommand::CloneComponent(S3ProjectCloneComponentArgs {
                resume_dir,
                resume_byte_budget,
                ..
            }),
        ) => (resume_dir.as_deref(), *resume_byte_budget),
        _ => (None, None),
    };
    if args.resume_read_only && resume_dir.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--resume-read-only requires --resume-dir on a supported fetch",
        ));
    }
    let config = S3Config {
        endpoint: &args.endpoint,
        region: &args.region,
        bucket: &args.bucket,
        prefix: &args.prefix,
    };
    if let S3Command::ProjectArchivePaths(args) = &args.command {
        let proof = S3Remote::recover_project_archive_paths(
            &config,
            &args.archive_name,
            &args.into,
            ravel::project_exchange::ArchiveWorkspaceSelection {
                project: args.expect_project,
                snapshot: args.expect_snapshot,
                paths: &args.paths,
                byte_budget: args.byte_budget,
                object_budget: args.object_budget,
                decode_byte_budget: args.decode_byte_budget,
                metadata_budget: args.metadata_budget,
            },
            args.transfer_byte_budget,
        )?;
        return Ok(json!({"schema":1, "project_archive_projection":proof}));
    }
    if let S3Command::ProjectArchiveCheck(args) = &args.command {
        let temporary = std::env::temp_dir();
        let proof = S3Remote::check_project_archive(
            &config,
            ravel::s3_remote::ProjectArchiveCheckRequest {
                name: &args.archive_name,
                scratch: args.scratch.as_deref().unwrap_or(&temporary),
                project: args.expect_project,
                snapshot: args.expect_snapshot,
                budget: ravel::project_exchange::ProjectArchiveBudget {
                    payload_bytes: args.byte_budget,
                    objects: args.object_budget,
                },
                transfer_budget: args.transfer_byte_budget,
                metadata_budget: args.metadata_budget,
            },
        )?;
        return Ok(json!({"schema":1, "project_archive_check":proof}));
    }
    if let S3Command::ProjectArchivePush(args) = &args.command {
        let temporary = std::env::temp_dir();
        let proof = S3Remote::publish_project_archive(
            &config,
            ravel::s3_remote::ProjectArchivePushRequest {
                path: &args.archive,
                scratch: args.scratch.as_deref().unwrap_or(&temporary),
                project: args.expect_project,
                snapshot: args.expect_snapshot,
                archive: ravel::project_exchange::ProjectArchiveBudget {
                    payload_bytes: args.byte_budget,
                    objects: args.object_budget,
                },
                transfer_budget: args.transfer_byte_budget,
                metadata_budget: args.metadata_budget,
            },
        )?;
        return Ok(json!({"schema":1, "project_archive_publication":proof}));
    }
    if let S3Command::ProbeConditionalWrites = args.command {
        let observation = S3Remote::probe_conditional_writes(&config)?;
        return Ok(json!({"schema":1, "conditional_write_probe":observation}));
    }
    if let S3Command::Init { wide_blobs } = args.command {
        return if wide_blobs {
            let remote = S3Remote::initialize_wide(&config)?;
            Ok(json!({"schema":1, "s3_remote":remote.id(), "segment_profile":"wide"}))
        } else {
            Ok(json!({"schema":1, "s3_remote": S3Remote::initialize(&config)?.id()}))
        };
    }
    let workspace_manifest = if let S3Command::Project(S3ProjectCommand::ExportWorkspace {
        scope,
        ..
    }) = &args.command
    {
        scope.read_manifest()?
    } else {
        None
    };
    let transfer_budget = match &args.command {
        S3Command::Push(S3RepositoryPushArgs { byte_budget, .. })
        | S3Command::Fetch(S3RepositoryFetchArgs { byte_budget, .. })
        | S3Command::Clone(S3RepositoryCloneArgs { byte_budget, .. })
        | S3Command::Pull(S3RepositoryPullArgs { byte_budget, .. }) => *byte_budget,
        _ => None,
    };
    let project_budget = match &args.command {
        S3Command::Project(
            S3ProjectCommand::Push(S3ProjectPushArgs { byte_budget, .. })
            | S3ProjectCommand::Clone(S3ProjectCloneArgs { byte_budget, .. })
            | S3ProjectCommand::Fetch(S3ProjectFetchArgs { byte_budget, .. })
            | S3ProjectCommand::CloneComponent(S3ProjectCloneComponentArgs { byte_budget, .. }),
        ) => *byte_budget,
        _ => None,
    };
    let release_budget = match &args.command {
        S3Command::ReleasePush(S3ReleasePushArgs {
            transfer_byte_budget,
            ..
        })
        | S3Command::ReleaseInspect {
            transfer_byte_budget,
            ..
        }
        | S3Command::ReleaseFetch(S3ReleaseFetchArgs {
            transfer_byte_budget,
            ..
        })
        | S3Command::ReleaseFetchSource(S3ReleaseFetchSourceArgs {
            transfer_byte_budget,
            ..
        })
        | S3Command::ReleaseFetchOutputs(S3ReleaseFetchOutputsArgs {
            transfer_byte_budget,
            ..
        }) => *transfer_byte_budget,
        _ => None,
    };
    let remote = S3Remote::open(&config)?
        .with_repository_byte_budget(transfer_budget)
        .with_project_byte_budget(project_budget)
        .with_release_transfer_byte_budget(release_budget)
        .with_resume_byte_budget(resume_budget)
        .with_read_only_resume(args.resume_read_only);
    Ok(match &args.command {
        S3Command::Init { .. }
        | S3Command::ProbeConditionalWrites
        | S3Command::ProjectArchivePaths(_)
        | S3Command::ProjectArchiveCheck(_)
        | S3Command::ProjectArchivePush(_) => unreachable!(),
        S3Command::PinBackupPush(args) => {
            let budgets = (
                args.admission.artifact_budget,
                args.admission.transfer_byte_budget,
            );
            if let Some(name) = &args.channel {
                let report = remote.push_pin_backup_channel(
                    &args.backup,
                    args.expect,
                    name,
                    args.expect_channel,
                    budgets,
                )?;
                json!({"schema":1,"pin_backup_transfer":report.transfer,
                       "pin_backup_channel":report.channel, "channel_changed":report.channel_changed})
            } else {
                json!({"schema":1,"pin_backup_transfer":remote.push_pin_backup(
                    &args.backup, args.expect, budgets.0, budgets.1,
                )?})
            }
        }
        S3Command::PinBackupChannel { name } => {
            json!({"schema":1,"pin_backup_channel":remote.pin_backup_channel(name)?})
        }
        S3Command::PinBackupFetch(args) => {
            let (archive, resume) = remote.fetch_pin_backup_resuming(
                args.id,
                &args.into,
                args.admission.artifact_budget,
                args.admission.transfer_byte_budget,
                resume_dir,
            )?;
            if let Some(stats) = resume {
                json!({"schema":1,"artifact_pin_backup":archive,"resume":stats})
            } else {
                json!({"schema":1,"artifact_pin_backup":archive})
            }
        }
        S3Command::PinBackupProject(args) => {
            json!({"schema":1,"pin_backup_projection":remote.project_pin_backup(
                args.id, &args.pin, args.expect_artifact, &args.files, &args.into,
                (args.artifact_budget, args.transfer_byte_budget),
            )?})
        }
        S3Command::PinBackupImportAll(args) => {
            let context = crate::cli_pipeline::Source::context(cli, args.project)?;
            json!({"schema":1,"pin_backup_import_all":remote.import_pin_backup_all(
                args.id,
                &context.metadata(),
                args.prefix.as_ref(),
                (args.artifact_budget, args.transfer_byte_budget),
            )?})
        }
        S3Command::PinBackupImport(args) => {
            let context = crate::cli_pipeline::Source::context(cli, args.project)?;
            json!({"schema":1,"pin_backup_import":remote.import_pin_backup(
                args.id, &args.pin, args.expect_artifact,
                ravel::s3_remote::PinImportTarget {
                    metadata: &context.metadata(),
                    name: args.local_name.as_ref().unwrap_or(&args.pin),
                },
                (args.artifact_budget, args.transfer_byte_budget),
            )?})
        }
        S3Command::PinBackupSeed(args) => {
            json!({"schema":1,"pin_backup_seed":remote
                .with_resume_byte_budget(args.resume_byte_budget)
                .prepare_pin_backup_seed(args.id, &args.into, args.transfer_byte_budget)?})
        }
        S3Command::PinBackupInspect(args) => {
            json!({"schema":1,"pin_backup_admission":remote.inspect_pin_backup(
                args.id, args.admission.artifact_budget, args.admission.transfer_byte_budget,
            )?})
        }
        S3Command::ReleasePush(S3ReleasePushArgs {
            archive,
            expect,
            artifact_budget,
            source_admission,
            transfer_byte_budget: _,
            packed_source,
        }) => {
            json!({"schema":1,"release_transfer":remote.push_static_release_profile(
                archive, *expect,
                ravel::release_archive::ReleaseArchiveVerification {
                    artifact_budget: *artifact_budget, source_budget: (*source_admission).into(),
                    packed_source: *packed_source,
                },
            )?})
        }
        S3Command::ReleaseInspect { id, .. } => {
            json!({"schema":1,"release_admission":remote.inspect_static_release(*id)?})
        }
        S3Command::ReleaseCompare {
            before,
            after,
            service,
        } => {
            let (report, metadata_bytes) =
                remote.compare_static_releases(*before, *after, service.as_deref())?;
            json!({"schema":1,"archive_comparison":report,"descriptor_bytes":metadata_bytes,"payload_bytes":0})
        }
        S3Command::ReleaseFetch(S3ReleaseFetchArgs {
            id,
            into,
            artifact_budget,
            resume_dir,
            resume_byte_budget: _,
            source_admission,
            transfer_byte_budget: _,
            packed_source,
        }) => {
            let (receipt, stats) = remote.fetch_static_release_profile(
                *id,
                into,
                ravel::release_archive::ReleaseArchiveVerification {
                    artifact_budget: *artifact_budget,
                    source_budget: (*source_admission).into(),
                    packed_source: *packed_source,
                },
                resume_dir.as_deref(),
            )?;
            if let Some(stats) = stats {
                json!({"schema":1,"release_archive":receipt,"resume_parts":stats})
            } else {
                json!({"schema":1,"release_archive":receipt})
            }
        }
        S3Command::ReleaseFetchSource(S3ReleaseFetchSourceArgs {
            id,
            into,
            packed_source,
            capsule,
            resume_dir,
            source_admission,
            ..
        }) => {
            use ravel::s3_remote::ReleaseSourceForm;
            let form = if *capsule {
                ReleaseSourceForm::SealedCapsule
            } else {
                ReleaseSourceForm::NativeProject
            };
            let (proof, stats) = remote.fetch_release_source_profile(
                *id,
                into,
                (*source_admission).into(),
                *packed_source,
                resume_dir.as_deref(),
                form,
            )?;
            let key = if *capsule {
                "release_source_capsule"
            } else {
                "release_source"
            };
            if let Some(stats) = stats {
                json!({"schema":1,(key):proof,"resume_parts":stats})
            } else {
                json!({"schema":1,(key):proof})
            }
        }
        S3Command::ReleaseFetchOutputs(S3ReleaseFetchOutputsArgs {
            id,
            artifact,
            into,
            paths,
            artifact_budget,
            resume_dir,
            resume_byte_budget: _,
            transfer_byte_budget: _,
        }) => {
            if let Some(stage) = resume_dir {
                let (receipt, stats) = remote.fetch_release_outputs_resuming(
                    *id,
                    *artifact,
                    paths,
                    into,
                    *artifact_budget,
                    stage,
                )?;
                json!({"schema":1,"release_outputs":receipt,"resume_parts":stats})
            } else {
                json!({"schema":1,"release_outputs":remote.fetch_release_outputs(*id,*artifact,paths,into,*artifact_budget)?})
            }
        }
        S3Command::ArtifactPush(S3ArtifactPushArgs {
            id,
            project,
            artifact_budget,
        }) => {
            let context = crate::cli_pipeline::Source::context(cli, *project)?;
            let store = ravel::run_store::RunStore::open_read_only(&context.metadata())?;
            json!({"schema":1,"artifact_transfer":remote.push_artifact_with_budget(&store,*id,*artifact_budget)?})
        }
        S3Command::ArtifactFetch(S3ArtifactFetchArgs {
            id,
            into,
            paths,
            artifact_budget,
            resume_dir,
            resume_byte_budget: _,
        }) => {
            if let Some(stage) = resume_dir {
                let (projection, stats) =
                    remote.fetch_artifact_resuming(*id, into, paths, *artifact_budget, stage)?;
                if paths.is_empty() {
                    json!({"schema":1,"artifact":projection.artifact,"resume_parts":stats})
                } else {
                    json!({"schema":1,"projection":projection,"resume_parts":stats})
                }
            } else if paths.is_empty() {
                json!({"schema":1,"artifact":remote.fetch_artifact_with_budget(*id,into,*artifact_budget)?})
            } else {
                json!({"schema":1,"projection":remote.fetch_artifact_paths_with_budget(*id,into,paths,*artifact_budget)?})
            }
        }
        S3Command::Project(S3ProjectCommand::Push(S3ProjectPushArgs {
            from,
            branch,
            expect,
            paged_bank,
            compact_catalog,
            ..
        })) => {
            let at = cli
                .at
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let project = crate::cli_project::project_at(&at)?;
            let receipt = if *compact_catalog {
                remote.push_project_with_compact_catalog(&project, from, branch, *expect)?
            } else if *paged_bank {
                remote.push_project_with_paged_bank(&project, from, branch, *expect)?
            } else {
                remote.push_project(&project, from, branch, *expect)?
            };
            json!({"schema":1,"project_transfer":receipt})
        }
        S3Command::Project(S3ProjectCommand::Clone(S3ProjectCloneArgs {
            project,
            branch,
            expect_snapshot,
            into,
            reference,
            resume_dir,
            bank,
            packed,
            pack_target_bytes,
            progress,
            ..
        })) => {
            if *packed {
                let snapshot = (*expect_snapshot).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a packed Project clone needs --expect-snapshot",
                    )
                })?;
                let (receipt, stats) = remote.clone_packed_project_with_options(
                    (*project, snapshot),
                    branch,
                    *bank,
                    (into, reference),
                    ravel::s3_remote::S3PackedProjectOptions {
                        resume_dir: resume_dir.as_deref(),
                        pack_target_bytes: *pack_target_bytes,
                    },
                    |phase| {
                        if *progress {
                            let mut stderr = std::io::stderr().lock();
                            if serde_json::to_writer(&mut stderr, &phase).is_ok() {
                                let _ = writeln!(stderr);
                            }
                        }
                    },
                )?;
                let mut result = json!({
                    "schema": 1,
                    "project_transfer": receipt,
                    "storage": "packed_independent_repositories"
                });
                if let Some(stats) = stats {
                    result["resume_parts"] = serde_json::to_value(stats)?;
                }
                if let Some(bank) = bank {
                    result["project_bank_pin"] =
                        serde_json::to_value(ravel::s3_remote::S3PinnedProjectBank {
                            project: *project,
                            snapshot,
                            bank: *bank,
                        })?;
                }
                result
            } else if let Some(bank) = bank {
                let pin = ravel::s3_remote::S3PinnedProjectBank {
                    project: *project,
                    snapshot: (*expect_snapshot).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "an immutable bank needs --expect-snapshot",
                        )
                    })?,
                    bank: *bank,
                };
                let (receipt, stats) = remote.clone_pinned_project_bank(
                    pin,
                    into,
                    reference,
                    resume_dir.as_deref(),
                )?;
                if let Some(stats) = stats {
                    json!({"schema":1,"project_transfer":receipt,"resume_parts":stats,"project_bank_pin":pin})
                } else {
                    json!({"schema":1,"project_transfer":receipt,"project_bank_pin":pin})
                }
            } else if let Some(cache) = resume_dir {
                let (receipt, stats) = remote.clone_project_resuming_at(
                    *project,
                    branch,
                    into,
                    reference,
                    *expect_snapshot,
                    cache,
                )?;
                json!({"schema":1,"project_transfer":receipt,"resume_parts":stats})
            } else {
                json!({"schema":1,"project_transfer":remote.clone_project_at(*project,branch,into,reference,*expect_snapshot)?})
            }
        }
        S3Command::Project(S3ProjectCommand::Fetch(S3ProjectFetchArgs {
            branch,
            tracking,
            expect_snapshot,
            expect_tracking,
            resume_dir,
            reuse_local_metadata,
            ..
        })) => {
            let at = cli.at.clone().map_or_else(std::env::current_dir, Ok)?;
            let project = crate::cli_project::project_at(&at)?;
            let (receipt, stats) = remote.fetch_project_with_options(
                &project,
                branch,
                tracking,
                *expect_snapshot,
                *expect_tracking,
                ravel::s3_remote::ProjectFetchOptions {
                    resume_dir: resume_dir.as_deref(),
                    reuse_local_metadata: *reuse_local_metadata,
                },
            )?;
            if let Some(stats) = stats {
                json!({"schema":1,"project_fetch":receipt,"resume_parts":stats})
            } else {
                json!({"schema":1,"project_fetch":receipt})
            }
        }
        S3Command::Project(S3ProjectCommand::Describe { project, branch }) => {
            json!({"schema":1,"branch":branch.as_str(),
                "inventory":remote.describe_project(*project,branch)?})
        }
        S3Command::Project(S3ProjectCommand::BankPin {
            project,
            branch,
            expect_snapshot,
        }) => {
            json!({"schema":1,"project_bank_pin":remote.pin_project_bank(*project, branch, *expect_snapshot)?})
        }
        S3Command::Project(S3ProjectCommand::CloneComponent(S3ProjectCloneComponentArgs {
            project,
            branch,
            component,
            expect_snapshot,
            into,
            packed,
            resume_dir,
            sparse_catalog,
            bank,
            pack_target_bytes,
            ..
        })) => {
            let (projection, stats) = remote.clone_project_component_with_options(
                *project,
                branch,
                component,
                into,
                ravel::s3_remote::S3ComponentCloneOptions {
                    expected_snapshot: *expect_snapshot,
                    packed: *packed,
                    resume_dir: resume_dir.as_deref(),
                    sparse_catalog: *sparse_catalog,
                    pack_target_bytes: *pack_target_bytes,
                    bank: *bank,
                },
            )?;
            if let Some(stats) = stats {
                json!({"schema":1,"projection":projection,"resume_parts":stats})
            } else {
                json!({"schema":1,"projection":projection})
            }
        }
        S3Command::Project(S3ProjectCommand::ExportPaths {
            project,
            branch,
            component,
            paths,
            expect_snapshot,
            into,
        }) => {
            let (export, object_bytes, descriptor_bytes) = remote.export_project_paths_at(
                *project,
                branch,
                component,
                paths,
                *expect_snapshot,
                into,
            )?;
            json!({"schema":1,"export":export,
                "transferred_object_bytes":object_bytes,
                "transferred_descriptor_bytes":descriptor_bytes})
        }
        S3Command::Project(S3ProjectCommand::ExportWorkspace {
            project,
            branch,
            scope,
            expect_snapshot,
            into,
        }) => {
            let (export, object_bytes, descriptor_bytes) = if let Some(paths) = workspace_manifest {
                remote.export_project_workspace_manifest(
                    *project,
                    branch,
                    &paths,
                    *expect_snapshot,
                    into,
                )?
            } else if scope.paths.is_empty() {
                remote.export_project_workspace(
                    *project,
                    branch,
                    &scope.selection(*expect_snapshot),
                    into,
                )?
            } else {
                remote.export_project_workspace_paths(
                    *project,
                    branch,
                    &scope.paths,
                    *expect_snapshot,
                    into,
                )?
            };
            json!({"schema":1,"workspace_export":export,"transferred_object_bytes":object_bytes,
                "transferred_descriptor_bytes":descriptor_bytes})
        }
        S3Command::Head { branch } => named_head(branch, remote.head(branch)?),
        S3Command::BlobLayout {
            id,
            download_budget,
            local_proof,
        } => {
            let proof = if *local_proof {
                remote.verify_repository_layout_from_local(&crate::repository_at(cli)?, *id)?
            } else {
                remote.verify_repository_blob_layout(*id, *download_budget)?
            };
            json!({"schema":1,"blob_layout":proof})
        }
        S3Command::BlobRangeWitness(S3BlobRangeWitnessArgs { id, into }) => {
            let proof =
                remote.write_repository_range_witness(&crate::repository_at(cli)?, *id, into)?;
            json!({"schema":1,"blob_range_witness":proof})
        }
        S3Command::BlobRange(S3BlobRangeArgs {
            id,
            expect_layout,
            offset,
            length,
            into,
            download_budget,
            witness,
            expect_witness,
        }) => {
            let proof = if let (Some(witness), Some(expect_witness)) = (witness, expect_witness) {
                remote.export_repository_witness_range(ravel::s3_remote::RepositoryWitnessRead {
                    blob: *id,
                    expect_layout: *expect_layout,
                    witness,
                    expect_witness: *expect_witness,
                    offset: *offset,
                    length: *length,
                    into,
                    download_budget: *download_budget,
                })?
            } else {
                remote.export_repository_blob_range(
                    *id,
                    *expect_layout,
                    *offset,
                    *length,
                    into,
                    *download_budget,
                )?
            };
            json!({"schema":1,"blob_range":proof})
        }
        S3Command::List {
            project,
            limit,
            after,
            scope,
        } => {
            let heads = if let Some(limit) = limit {
                let page = remote.ref_page(
                    *project,
                    scope.as_ref(),
                    after.as_ref(),
                    usize::from(*limit),
                )?;
                let mut result = json!({"schema":1, "branches": page.heads.into_iter()
                    .map(|(branch, head)| json!({"branch":branch.as_str(),"head":head.to_string()}))
                    .collect::<Vec<_>>(), "next_after": page.next_after.as_ref().map(BranchName::as_str)});
                if let Some(project) = project {
                    result["project"] = json!(project);
                }
                return Ok(result);
            } else if let Some(project) = project {
                remote.project_branches(*project)?
            } else {
                remote.branches()?
            };
            let rows: Vec<_> = heads
                .into_iter()
                .map(|(branch, head)| json!({"branch":branch.as_str(),"head":head.to_string()}))
                .collect();
            if let Some(project) = project {
                json!({"schema":1, "project":project, "branches":rows})
            } else {
                json!({"schema":1, "branches": rows})
            }
        }
        S3Command::Push(S3RepositoryPushArgs {
            from,
            branch,
            expect,
            ..
        }) => {
            json!({"schema":1, "transfer":remote.push(&crate::repository_at(cli)?,from,branch,*expect)?})
        }
        S3Command::Fetch(S3RepositoryFetchArgs {
            branch,
            into,
            base,
            expect_head,
            resume_dir,
            ..
        }) => {
            let repo = crate::repository_at(cli)?;
            if let Some(stage) = resume_dir {
                let expected = expect_head.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "resume requires an exact remote head",
                    )
                })?;
                let (transfer, stats) =
                    remote.fetch_resuming_at(branch, &repo, into, *base, expected, stage)?;
                json!({"schema":1,"transfer":transfer,"resume_parts":stats})
            } else {
                json!({"schema":1,"transfer":remote.fetch_at(branch,&repo,into,*base,*expect_head)?})
            }
        }
        S3Command::Clone(S3RepositoryCloneArgs {
            branch,
            expect_head,
            into,
            resume_dir,
            no_checkout,
            ..
        }) => {
            let (transfer, stats) = remote.clone_to_with_stage(
                branch,
                *expect_head,
                into,
                resume_dir.as_deref(),
                !*no_checkout,
            )?;
            if let Some(stats) = stats {
                json!({"schema":1,"transfer":transfer,"resume_parts":stats})
            } else {
                json!({"schema":1,"transfer":transfer})
            }
        }
        S3Command::ExportPaths {
            branch,
            expect_head,
            paths,
            into,
        } => {
            let (export, bytes) = remote.export_paths_at(branch, paths, *expect_head, into)?;
            json!({"schema":1,"export":export,"native_bytes_read":bytes})
        }
        S3Command::Pull(S3RepositoryPullArgs {
            branch,
            expect_head,
            ..
        }) => {
            #[cfg(any(unix, windows))]
            {
                json!({"schema":1, "commit":remote.pull_fast_forward_at(branch,&crate::repository_at(cli)?,*expect_head)?.to_string()})
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = (branch, expect_head);
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "S3 worktree pull is not qualified on this platform",
                ));
            }
        }
    })
}
