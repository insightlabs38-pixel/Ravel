#[cfg(feature = "backend")]
mod cli_backend;
mod cli_backport;
mod cli_bundle;
mod cli_change;
mod cli_change_set;
mod cli_deployment;
mod cli_dev;
mod cli_pack;
mod cli_patch;
mod cli_pipeline;
mod cli_pool;
mod cli_project;
mod cli_remote;
mod cli_replay;
mod cli_rollout;
#[cfg(feature = "signing")]
mod cli_signature;
mod cli_snapshot;
mod cli_trace;
mod cli_workspace;
#[cfg(feature = "s3")]
mod cli_zeros3;

use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_complete::{Generator, Shell};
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

// Keep CLI names flat while avoiding one giant stack frame in Clap's
// debug-mode command builder, particularly on the 1 MiB Windows main stack.
#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    RepositorySetup(RepositorySetupCommand),
    #[command(flatten)]
    Local(LocalCommand),
    #[command(flatten)]
    Product(ProductCommand),
    #[command(flatten)]
    Exchange(ExchangeCommand),
}

#[derive(Subcommand)]
enum RepositorySetupCommand {
    /// Show this executable's compiled profile and optional package source revision.
    BuildInfo,
    /// Write a static completion script for this executable. Does not load a repository.
    Completion {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Find the nearest repository and project roots independently.
    Root,
    /// Verify reachable repository metadata and Blob envelopes or bytes.
    Verify {
        /// Also rehash every reachable Blob's bytes, not only their envelopes.
        #[arg(long)]
        deep: bool,
        /// Check one resolved Commit rather than the entire repository's retained roots.
        #[arg(long)]
        revision: Option<ravel::selector::Revision>,
        /// Check the selected tree and its Blobs, not parent commits or older trees.
        #[arg(long, requires = "revision")]
        tree_only: bool,
        /// Refuse when a selector no longer resolves to this exact native Commit.
        #[arg(long, requires = "revision")]
        expect_commit: Option<ravel::object::ObjectId>,
        /// Maximum typed graph work before refusal (default: one million objects).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Diagnose repository state without repairing or modifying it.
    Doctor {
        /// Also rehash every reachable Blob's bytes, not only their envelopes.
        #[arg(long)]
        deep: bool,
        /// Report recorded CI and deployment state without starting or probing anything.
        #[arg(long, conflicts_with = "deep")]
        runtime: bool,
        /// Include local artifact storage and its recorded deployment roles.
        #[arg(long, requires = "runtime")]
        artifact_storage: bool,
        /// Verify exact artifact bytes instead of just observing their envelopes.
        #[arg(long, requires = "artifact_storage")]
        artifact_deep: bool,
        /// Observe physical loose files and both packed formats in the bound pool.
        #[arg(long, conflicts_with = "runtime")]
        storage: bool,
    },
    /// Initialize a native repository in an existing directory.
    Init {
        /// Use an existing independent shared object pool.
        #[arg(long)]
        pool: Option<std::path::PathBuf>,
    },
    /// Create or inspect a machine-local shared object pool.
    Pool {
        #[command(subcommand)]
        command: cli_pool::PoolCommand,
    },
    /// Build, inspect and reorganize verified Blob pack representations.
    Pack {
        #[command(subcommand)]
        command: cli_pack::PackCommand,
    },
}

#[derive(Subcommand)]
enum LocalCommand {
    /// Stage exact files or recursively scan selected paths.
    Add {
        /// Allow directory scopes alongside explicit files; use "." for the root.
        #[arg(long)]
        recursive: bool,
        /// Also stage missing tracked files within the named directory scopes.
        #[arg(long, requires = "recursive")]
        include_deletions: bool,
        /// Also stage portable symbolic links without following them (Linux and macOS).
        #[arg(long)]
        safe_links: bool,
        /// Maximum directory entries visited by recursive staging (default: 262144).
        #[arg(long, requires = "recursive")]
        discovery_entries: Option<u64>,
        /// Maximum total bytes of visited path names (default: 33554432).
        #[arg(long, requires = "recursive")]
        discovery_path_bytes: Option<u64>,
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Stage removal of clean tracked files; --cached keeps working files.
    Rm {
        /// Remove only from the staged index; do not change the worktree.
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
        /// The commit message.
        #[arg(short, long)]
        message: String,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
        /// Logical object limit for the complete deep proof. Defaults to one million.
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Compare the current commit, staged index, and working tree.
    Status {
        /// Compare tracked paths only; skip discovering untracked files.
        #[arg(long)]
        tracked_only: bool,
        /// Report paths hidden by the root .ravelignore, without walking ignored directories.
        #[arg(long, conflicts_with = "tracked_only")]
        ignored: bool,
        /// Inspect only these exact paths or literal directory prefixes.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Read a UTF-8 manifest of literal paths, one per line; "-" reads stdin.
        #[arg(long, conflicts_with = "paths")]
        paths_from: Option<PathBuf>,
        /// Admit this many manifest bytes (default: 1048576).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
    },
    /// Compare working, staged, or committed files.
    Diff {
        /// Compare the staged index with the current commit instead of the working tree.
        #[arg(long, conflicts_with_all = ["from", "to"])]
        staged: bool,
        /// Compare two committed revisions: the older side (requires --to).
        #[arg(long, requires = "to")]
        from: Option<ravel::selector::Revision>,
        /// Compare two committed revisions: the newer side (requires --from).
        #[arg(long, requires = "from")]
        to: Option<ravel::selector::Revision>,
        /// Print per-file statistics without individual changed lines.
        #[arg(long)]
        stat: bool,
        /// List changed committed paths only, without opening Blob payloads.
        #[arg(long, requires_all = ["from", "to"], conflicts_with_all = ["stat", "staged"])]
        name_only: bool,
        /// Include only these literal paths or directory prefixes.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Read literal path names from a UTF-8 manifest; "-" reads stdin.
        #[arg(long, requires = "name_only", conflicts_with = "paths")]
        paths_from: Option<PathBuf>,
        /// Admit this many manifest bytes (default: 1048576).
        #[arg(long, requires = "paths_from")]
        paths_byte_budget: Option<u64>,
    },
    /// Compare one committed JSON file semantically, without reading the worktree.
    DiffJson {
        path: ravel::path::RepoPath,
        #[arg(long)]
        from: ravel::selector::Revision,
        #[arg(long)]
        to: ravel::selector::Revision,
    },
    /// Preview a conservative three-way merge of one committed JSON file.
    MergeJsonPlan {
        path: ravel::path::RepoPath,
        #[arg(long)]
        base: ravel::selector::Revision,
        #[arg(long)]
        ours: ravel::selector::Revision,
        #[arg(long)]
        theirs: ravel::selector::Revision,
        #[command(flatten)]
        keyed_array: JsonArrayArgs,
    },
    /// Preview a three-way TOML value merge without reprinting the document.
    MergeTomlPlan {
        path: ravel::path::RepoPath,
        #[arg(long)]
        base: ravel::selector::Revision,
        #[arg(long)]
        ours: ravel::selector::Revision,
        #[arg(long)]
        theirs: ravel::selector::Revision,
    },
    /// List branches, or create a branch at an exact revision without switching.
    Branch {
        name: Option<ravel::refs::BranchName>,
        /// An existing branch, tag:NAME, commit:FULL_ID, or @ for the current tip.
        #[arg(long, value_parser = parse_branch_source)]
        from: Option<ravel::selector::Revision>,
        /// Logical object limit for the complete deep proof.
        #[arg(long, requires = "name")]
        object_budget: Option<usize>,
        /// Return one live page of 1–1000 committed branches.
        #[arg(long, conflicts_with_all = ["name", "from"], value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: Option<u16>,
        /// Start strictly after this exact name, even if it no longer exists.
        #[arg(long, requires = "limit")]
        after: Option<ravel::refs::BranchName>,
    },
    /// Rename a committed branch under an exact-tip guard, without moving working files.
    BranchRename {
        old: ravel::refs::BranchName,
        new: ravel::refs::BranchName,
        #[arg(long)]
        expect: ravel::object::ObjectId,
    },
    /// List, inspect or create immutable tags. Use tag:NAME to select a revision.
    Tag(TagArgs),
    /// Inspect a verified commit or tag and optionally summarize its changes.
    Show {
        #[arg(default_value = "@")]
        revision: ravel::selector::Revision,
        /// Also summarize the paths this commit changes against its first parent.
        #[arg(long)]
        stat: bool,
    },
    /// Switch branches or recover an interrupted worktree transition.
    Switch(SwitchArgs),
    /// Recreate a missing ordinary file or checked link without overwriting.
    Restore {
        path: ravel::path::RepoPath,
        /// Take the committed file from this branch instead of the active one.
        #[arg(long)]
        from: Option<ravel::refs::BranchName>,
        /// Take the file from this exact Commit, tag or typed revision.
        #[arg(long, conflicts_with_all = ["from", "from_index"])]
        revision: Option<ravel::selector::Revision>,
        /// Recreate the exact staged view instead of taking only committed bytes.
        #[arg(long, conflicts_with = "from")]
        from_index: bool,
    },
    /// Attribute exact committed lines along this path's first-parent history.
    Blame {
        path: ravel::path::RepoPath,
        #[arg(long, default_value = "@")]
        from: ravel::selector::Revision,
        #[arg(long, default_value_t = 512)]
        limit: usize,
        /// Follow only unique, verified byte-and-mode exact renames.
        #[arg(long)]
        follow_renames: bool,
    },
    /// Show first-parent history, or walk all parents of a selected revision.
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Start from this revision instead of the current commit.
        #[arg(long)]
        from: Option<ravel::selector::Revision>,
        /// Show only commits that change this exact path.
        #[arg(long)]
        path: Option<ravel::path::RepoPath>,
        /// Walk every parent in topological order instead of first-parent history.
        #[arg(long)]
        all_parents: bool,
        /// Page first-parent history after inspecting this many commits, even if no rows match.
        #[arg(long, conflicts_with = "all_parents")]
        scan_budget: Option<usize>,
    },
    /// Commit an exact portable symbolic link on an inactive branch.
    LinkRecord(LinkRecordArgs),
    /// Write verified immutable revision files into a new directory.
    Materialize {
        #[arg(default_value = "@")]
        revision: ravel::selector::Revision,
        /// New directory to create; an existing path is never overwritten.
        #[arg(long)]
        into: PathBuf,
        /// Select exact root-relative files or directories; repeat as needed.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Preserve checked relative symbolic links within a fresh export.
        #[arg(long)]
        safe_links: bool,
        /// Export stored link target bytes as ordinary files; never create or follow links.
        #[arg(long, conflicts_with = "safe_links")]
        literal_links: bool,
        /// Preserve case-distinct ordinary files in a fresh directory when the receiver can represent them.
        #[arg(long, conflicts_with_all = ["safe_links", "literal_links"])]
        exact_case: bool,
    },
}

#[derive(Subcommand)]
enum ProductCommand {
    /// Trace an exact edit or its revert across branches and tags.
    TraceChange(cli_trace::TraceChangeArgs),
    /// Classify upstream edits as copied, contained, reverted, partial or missing.
    BackportStatus(cli_backport::BackportStatusArgs),
    /// Manage stable logical Changes independently of the staged index.
    Change {
        #[command(subcommand)]
        command: cli_change::ChangeCommand,
    },
    /// Publish and supervise loopback static deployment generations.
    Deploy {
        #[arg(long, global = true)]
        project: bool,
        #[command(subcommand)]
        command: cli_deployment::DeployCommand,
    },
    /// Publish and supervise a verified local artifact-backed service.
    #[cfg(feature = "backend")]
    Backend {
        #[arg(long, global = true)]
        project: bool,
        #[command(subcommand)]
        command: cli_backend::BackendCommand,
    },
    /// Manage explicitly trusted multi-service development environments.
    Dev {
        #[command(subcommand)]
        command: cli_dev::DevCommand,
    },
    /// Inspect, run and attest explicit pinned pipeline definitions.
    Pipeline {
        #[command(subcommand)]
        command: cli_pipeline::PipelineCommand,
    },
    /// Sign or verify exact local repository and Project identities.
    #[cfg(feature = "signing")]
    Signature {
        #[command(subcommand)]
        command: cli_signature::SignatureCommand,
    },
    /// Evaluate a bounded commit-set expression over pinned repository history.
    Query {
        expression: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Coordinate independent native repositories in a Project.
    Project {
        #[command(subcommand)]
        command: cli_project::ProjectCommand,
    },
}

#[derive(Subcommand)]
enum ExchangeCommand {
    /// Export or stage a portable exact file delta without rewriting the worktree.
    Patch {
        #[command(subcommand)]
        command: cli_patch::PatchCommand,
    },
    /// Exchange native histories through an explicit filesystem location.
    Remote {
        #[command(subcommand)]
        command: cli_remote::RemoteCommand,
    },
    /// Exchange a native commit and its complete closure.
    Bundle {
        #[command(subcommand)]
        command: cli_bundle::BundleCommand,
    },
    /// Inspect and exchange native history with local Git repositories.
    Git {
        #[command(subcommand)]
        command: GitCommand,
    },
    /// Inspect or reverse a recorded repository operation.
    Op {
        #[command(subcommand)]
        command: OpCommand,
    },
    /// Show audited changes to one branch tip.
    Reflog {
        branch: Option<ravel::refs::BranchName>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Merge a commit or recover a pending merge.
    Merge(MergeArgs),
    /// Replay one clean commit delta, or recover its exact prepared operation.
    CherryPick(cli_replay::CherryPickArgs),
    /// Replay an exact linear range onto a new base and update only the active branch.
    Rebase(cli_replay::RebaseArgs),
    /// Rebase a linear history into a new inactive branch, leaving existing refs and files intact.
    ReplayStack(cli_replay::ReplayStackArgs),
    /// Preview replaying one commit without changing branches or working files.
    CherryPickPlan {
        source: ravel::selector::Revision,
        #[arg(long)]
        mainline: Option<usize>,
    },
    /// Print all maximal common ancestors of two revisions.
    MergeBase {
        left: ravel::selector::Revision,
        right: ravel::selector::Revision,
    },
}

// Keep bulk Git argument construction off the shared debug CLI stack frame.
#[derive(clap::Args)]
struct GitImportBorrowedArgs {
    source: PathBuf,
    #[arg(long, required_unless_present = "ref_set", conflicts_with = "ref_set")]
    from_commit: Option<String>,
    /// Restore the exact reviewed branch and tag pins instead of one Commit.
    #[arg(long)]
    ref_set: Option<PathBuf>,
    /// Bound the number of reviewed refs.
    #[arg(long, requires = "ref_set")]
    ref_budget: Option<u32>,
    /// An approved independent local object store; repeat for multiple donors.
    #[arg(long, required = true)]
    donor: Vec<PathBuf>,
    #[arg(long)]
    into: PathBuf,
    /// Materialize the exact result as an ordinary native working tree.
    #[arg(long)]
    checkout: bool,
    /// Install checked relative symbolic links in the fresh working tree.
    #[arg(long, requires = "checkout")]
    checkout_safe_links: bool,
    /// Maximum stored bytes copied from the clone's own object database.
    #[arg(long, default_value_t = 512 << 20)]
    primary_copy_budget: u64,
    /// Independently bound decoded Git object bytes across the local stores.
    #[arg(long)]
    decoded_byte_budget: Option<u64>,
    /// Admit trusted local Git streaming of oversized selected Blobs.
    #[arg(long)]
    large_blob_budget: Option<u64>,
}

#[derive(clap::Args)]
struct GitImportArgs {
    source: PathBuf,
    /// New native repository directory to create.
    #[arg(long)]
    into: PathBuf,
    /// Import just this exact local branch and its ancestry, without tags.
    #[arg(long)]
    branch: Option<ravel::refs::BranchName>,
    /// Import the exact complete Git Commit ID as native main, independent of source refs.
    #[arg(long, conflicts_with_all = ["branch", "complete_donor"])]
    from_commit: Option<String>,
    /// Restore a manifest of exact local Git branch and tag object IDs.
    #[arg(long, conflicts_with_all = ["branch", "from_commit", "linked_common", "complete_donor", "reftable"])]
    ref_set: Option<PathBuf>,
    /// Also materialize the imported active branch before publishing the new repository.
    #[arg(long)]
    checkout: bool,
    /// Install checked relative symbolic links in the fresh working tree.
    #[arg(long, requires = "checkout")]
    checkout_safe_links: bool,
    /// Preserve opaque Git commit and tag signatures for exact same-format export.
    #[arg(long)]
    preserve_signed: bool,
    /// Reject otherwise preservable signatures, legacy encodings and submodule pins.
    #[arg(long, conflicts_with_all = ["preserve_signed", "preserve_encoding", "preserve_gitlinks"])]
    strict_metadata: bool,
    /// Explicit common Git repository; detached linked worktrees require --from-commit.
    #[arg(long)]
    linked_common: Option<PathBuf>,
    /// Complete offline Git object store for reconstructing a shallow branch.
    #[arg(long, conflicts_with = "linked_common")]
    complete_donor: Option<PathBuf>,
    /// Read an approved local Git reftable with the trusted Git executable.
    #[arg(long, conflicts_with = "complete_donor")]
    reftable: bool,
    /// Override the oversized Blob allowance and authorize local Git where native streaming is unavailable.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    /// Preserve exact submodule pins (default on Linux, macOS and Windows). Checkout still requires bindings.
    #[arg(long)]
    preserve_gitlinks: bool,
    /// Preserve annotated Git tags of Blobs, Trees and other Tags.
    #[arg(long)]
    preserve_object_tags: bool,
    /// Retain an exact legacy message encoding declaration and original bytes.
    #[arg(long)]
    preserve_encoding: bool,
    /// Preserve Windows device basenames as history only, never working files.
    #[arg(long, conflicts_with = "checkout")]
    preserve_device_names: bool,
    /// Store ordinary history Blobs directly in verified compact packs.
    #[arg(long)]
    compact_blobs: bool,
    /// Group a bounded cohort of history Trees and Commits before publication.
    #[arg(long)]
    group_metadata: bool,
    /// Keep imported records loose instead of packing when history grows.
    #[arg(long, conflicts_with_all = ["compact_blobs", "group_metadata"])]
    loose: bool,
    /// Read shallow or partial local history offline. Missing objects are never fetched.
    #[arg(long, conflicts_with_all = ["linked_common", "complete_donor", "from_commit"])]
    local_partial: bool,
    /// Supply missing exact objects from approved offline repositories. Repeat to add donors in order.
    #[arg(long, requires = "local_partial")]
    missing_from: Vec<PathBuf>,
    /// Explicit ref-row admission; the default remains 10,000.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    ref_budget: Option<u32>,
    /// Explicit typed object and dependency-frontier budget (default: one million).
    #[arg(long)]
    object_budget: Option<usize>,
    /// Write migration phases as newline-separated JSON to stderr.
    #[arg(long)]
    progress: bool,
}

#[derive(clap::Args)]
struct GitExportArgs {
    #[arg(long)]
    into: PathBuf,
    /// Export only the selected Commit and its ancestors.
    #[arg(long)]
    from: Option<ravel::selector::Revision>,
    /// Name the single exported branch (defaults to main).
    #[arg(long, requires = "from")]
    branch: Option<ravel::refs::BranchName>,
    /// Git object format of the new repository (sha1 or sha256).
    #[arg(long, default_value = "sha1")]
    algorithm: ravel::git_exchange::GitAlgorithm,
    /// Stream objects into an indexed Git pack in the new repository.
    #[arg(long)]
    packed: bool,
    /// Keep loose Git objects even when the verified history is large.
    #[arg(long, conflicts_with = "packed")]
    loose: bool,
    /// Also flush all exported payload files before publishing (slower).
    #[arg(long)]
    durable: bool,
    /// Use trusted local Git to publish a bare repository with reftable refs.
    #[arg(long)]
    reftable: bool,
    /// Export retained Windows device names into bare Git tree objects only.
    #[arg(long)]
    preserve_device_names: bool,
    /// Override the 512 MiB aggregate native streaming allowance for oversized Blobs.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    /// Explicit ref-row admission; the default remains 10,000.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    ref_budget: Option<u32>,
    /// Explicit typed object and dependency-frontier budget (default: one million).
    #[arg(long)]
    object_budget: Option<usize>,
    /// Write exact export phases as newline-separated JSON to stderr.
    #[arg(long)]
    progress: bool,
}

#[derive(clap::Args)]
struct GitBridgeFetchArgs {
    source: PathBuf,
    #[arg(long)]
    branch: ravel::refs::BranchName,
    #[arg(long)]
    expect_git: String,
    #[arg(long)]
    into: ravel::refs::BranchName,
    #[arg(long)]
    expect_local: Option<ravel::object::ObjectId>,
    #[arg(long)]
    preserve_signed: bool,
    /// Retain typed submodule pins without opening their repositories.
    #[arg(long)]
    preserve_gitlinks: bool,
    /// Verify the proposed transfer in scratch without changing the receiver.
    #[arg(long)]
    plan: bool,
    /// Reuse the prior exact native tracking tip, then verify the whole new closure.
    #[arg(long, conflicts_with = "plan")]
    reuse_boundary: bool,
    /// Admit this many decoded bytes of oversized Blobs in the exact retained source.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    /// Admit this many decoded bytes of newly translated Git objects.
    #[arg(long)]
    decoded_byte_budget: Option<u64>,
    /// Bound Git graph translation and exact native closure verification.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Put new bounded Blob bodies in packs on an already fenced receiver.
    #[arg(long)]
    packed: bool,
    /// Approve a local fallback object store for a shallow or partial source.
    #[arg(long)]
    missing_from: Vec<PathBuf>,
    /// Copy at most this many primary stored bytes from a shared Git clone.
    #[arg(long, requires = "missing_from", conflicts_with = "reftable")]
    borrowed_primary_budget: Option<u64>,
    /// Approve the common Git object store of this linked source worktree.
    #[arg(long)]
    linked_common: Option<PathBuf>,
    /// Read the exact branch from a local Git reftable, without writing Git refs.
    #[arg(long)]
    reftable: bool,
}

#[derive(clap::Args)]
struct GitBridgePushArgs {
    target: PathBuf,
    /// Name of the branch in a bare Git repository.
    #[arg(long, required_unless_present = "review_ref")]
    branch: Option<ravel::refs::BranchName>,
    /// Name beneath refs/ravel/review; never moves a local Git branch.
    #[arg(long, conflicts_with_all = ["branch", "reftable", "preserve_device_names"])]
    review_ref: Option<ravel::refs::BranchName>,
    #[arg(long, default_value = "@")]
    from: ravel::selector::Revision,
    #[arg(long)]
    expect_native: ravel::object::ObjectId,
    #[arg(long, required_unless_present = "expect_absent")]
    expect_git: Option<String>,
    #[arg(long, conflicts_with = "expect_git")]
    expect_absent: bool,
    #[arg(long)]
    plan: bool,
    /// Explicit typed object budget for verification and translation of the source closure.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Install the exact missing Git objects as an immutable pack and index.
    #[arg(long)]
    packed: bool,
    /// Preserve Windows device names only in bare Git objects; no checkout is performed.
    #[arg(long)]
    preserve_device_names: bool,
    /// Maximum total decoded bytes of oversized Blobs in the published closure.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    /// Require a local bare Git reftable and use its checked ref transaction.
    #[arg(long)]
    reftable: bool,
}

#[derive(clap::Args)]
struct ImportGitBundleArgs {
    source: PathBuf,
    #[arg(long)]
    into: PathBuf,
    /// Branch advertised by the independently received Git bundle.
    #[arg(long, requires = "expect_git", required_unless_present = "ref_set")]
    branch: Option<ravel::refs::BranchName>,
    /// Full independently expected Git Commit for this branch.
    #[arg(long, requires = "branch")]
    expect_git: Option<String>,
    /// Select independently reviewed branches and tags advertised by the final bundle.
    #[arg(long, conflicts_with_all = ["branch", "expect_git"])]
    ref_set: Option<PathBuf>,
    /// Limit the number of reviewed branch and tag roots.
    #[arg(long, requires = "ref_set")]
    ref_budget: Option<usize>,
    /// Earlier local bundle providing prerequisites; repeat in oldest-first order.
    #[arg(long = "base-bundle")]
    base_bundles: Vec<PathBuf>,
    /// Limit combined stored bytes of final and base bundles (default: 512 MiB).
    #[arg(long)]
    bundle_byte_budget: Option<u64>,
    /// Independently bound pack records and native graph verification.
    #[arg(long)]
    object_budget: Option<usize>,
    /// Explicitly admit oversized ordinary Git Blobs in the native import.
    #[arg(long)]
    large_blob_budget: Option<u64>,
    /// Materialize the imported active branch in the new native repository.
    #[arg(long)]
    checkout: bool,
    /// Install checked relative symbolic links in the fresh working tree.
    #[arg(long, requires = "checkout")]
    checkout_safe_links: bool,
}

#[derive(Subcommand)]
enum GitCommand {
    /// Import an exact Commit from a shared Git clone using only approved local donors.
    ImportBorrowed(GitImportBorrowedArgs),

    /// Import complete local SHA-1 or SHA-256 history into a new native repository.
    Import(GitImportArgs),
    /// Adopt exactly reviewed refs from complete or incremental local Git bundles, without fetching.
    ImportBundle(ImportGitBundleArgs),
    /// Write a JSON manifest of explicitly selected local Git branch and tag object IDs.
    CaptureRefSet {
        source: PathBuf,
        #[arg(long)]
        head: ravel::refs::BranchName,
        #[arg(long = "branch")]
        branches: Vec<ravel::refs::BranchName>,
        #[arg(long = "tag")]
        tags: Vec<ravel::tags::TagName>,
        /// Use approved local Git to read a reftable instead of the Git files ref store.
        #[arg(long)]
        reftable: bool,
    },
    /// Show the exact independent Git submodule pins in a native revision.
    Gitlinks(GitlinkInspectArgs),
    /// Atomically add, repin and remove exact local Gitlinks on an inactive branch.
    EditGitlinks(EditGitlinksArgs),
    /// Commit one exact Gitlink update on an inactive native branch.
    RepinLink {
        path: ravel::path::RepoPath,
        #[arg(long)]
        branch: ravel::refs::BranchName,
        /// Only update this exact current native Commit.
        #[arg(long)]
        expect_native: ravel::object::ObjectId,
        /// The currently recorded exact Git Commit ID.
        #[arg(long)]
        expect_link: String,
        /// An independently approved local Git repository containing the new commit.
        #[arg(long)]
        donor: PathBuf,
        /// The exact new Git Commit to record, never a ref or symbolic name.
        #[arg(long = "commit")]
        git_commit: String,
        #[arg(short, long)]
        message: String,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Export one native tree with every Gitlink bound to an explicit local donor.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Materialize {
        #[arg(default_value = "@")]
        revision: ravel::selector::Revision,
        /// New directory to create; an existing path is never overwritten.
        #[arg(long)]
        into: PathBuf,
        /// Select literal exported paths, including inside explicitly bound Gitlinks.
        #[arg(long = "path")]
        paths: Vec<ravel::path::RepoPath>,
        /// Bind one exact native path to its complete local Git object store (PATH=REPO).
        #[arg(long = "bind", required = true)]
        bindings: Vec<ravel::materialize::GitlinkBinding>,
        /// Hydrate one selected LFS pointer from an explicit local store (PATH=DIR).
        #[arg(long = "lfs")]
        lfs_bindings: Vec<ravel::materialize::GitlinkLfsBinding>,
        /// Bound total hydrated bytes independently of the Git donor metadata and bodies.
        #[arg(long, requires = "lfs_bindings")]
        lfs_byte_budget: Option<u64>,
        /// Maximum decoded bytes examined across all independent donor snapshots.
        #[arg(long, default_value_t = 512 << 20)]
        donor_budget: u64,
        /// Use trusted local Git to stream oversized donor Blobs up to this total.
        #[arg(long)]
        large_blob_budget: Option<u64>,
        /// Preserve safe relative symbolic links within each independent mount (Linux/macOS).
        #[arg(long)]
        safe_links: bool,
        /// Export stored link target bytes as ordinary files; never create or follow links.
        #[arg(long, conflicts_with = "safe_links")]
        literal_links: bool,
    },
    /// Restore explicitly selected Git LFS payloads from a local object store.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    MaterializeLfs {
        #[arg(default_value = "@")]
        revision: ravel::selector::Revision,
        /// The explicitly approved Git LFS objects directory, not a URL.
        #[arg(long)]
        store: PathBuf,
        #[arg(long = "path", required = true)]
        paths: Vec<ravel::path::RepoPath>,
        #[arg(long)]
        into: PathBuf,
        #[arg(long, default_value_t = 2u64 << 30)]
        byte_budget: u64,
    },
    /// Inspect selected local Git history without creating a native repository.
    Inspect {
        source: PathBuf,
        #[arg(long)]
        branch: Option<ravel::refs::BranchName>,
        /// Count supported diagnostic blocker categories instead of stopping at the first.
        #[arg(long)]
        summarize_blockers: bool,
    },
    /// Check exact Git round-trip compatibility in disposable scratch.
    Check {
        source: PathBuf,
        #[arg(long)]
        branch: Option<ravel::refs::BranchName>,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Verify one exact Git Commit independent of current refs.
        #[arg(long, conflicts_with_all = ["branch", "ref_set", "local_partial"])]
        from_commit: Option<String>,
        /// Use this explicit independent local donor for a shared clone (repeatable).
        #[arg(long, conflicts_with_all = ["branch", "linked_common", "local_partial", "missing_from", "reftable"])]
        borrowed_donor: Vec<PathBuf>,
        /// Bound stored primary data copied from the shared clone.
        #[arg(long, requires = "borrowed_donor")]
        primary_copy_budget: Option<u64>,
        /// Authorize the common Git repository of a linked worktree.
        #[arg(long, conflicts_with_all = ["ref_set", "local_partial"])]
        linked_common: Option<PathBuf>,
        /// Rehearse the exact heads and tags captured in a reviewed ref manifest.
        #[arg(long, conflicts_with_all = ["branch", "reftable", "local_partial"])]
        ref_set: Option<PathBuf>,
        /// Read exact heads and tags from an approved local reftable.
        #[arg(long)]
        reftable: bool,
        /// Check an explicitly approved partial or shallow source offline.
        #[arg(long)]
        local_partial: bool,
        /// Supply exact missing objects from local donors, never from a remote.
        #[arg(long)]
        missing_from: Vec<PathBuf>,
        /// Verify exact reverse export with preserved Git commit signatures.
        #[arg(long)]
        preserve_signed: bool,
        /// Rehearse without preserving signatures, legacy encodings or submodule pins.
        #[arg(long, conflicts_with_all = ["preserve_signed", "preserve_encoding", "preserve_gitlinks"])]
        strict_metadata: bool,
        /// Verify exact submodule pins (default on Linux, macOS and Windows).
        #[arg(long)]
        preserve_gitlinks: bool,
        #[arg(long)]
        preserve_object_tags: bool,
        #[arg(long)]
        preserve_encoding: bool,
        /// Retain Windows device names only in exact Git history.
        #[arg(long)]
        preserve_device_names: bool,
        /// Keep verified Blob bodies packed in both disposable repositories.
        #[arg(long)]
        packed: bool,
        /// Maximum decoded source bytes (default: 512 MiB).
        #[arg(long)]
        decoded_byte_budget: Option<u64>,
        /// Maximum typed objects and pending graph work (default: 65,536).
        #[arg(long)]
        object_budget: Option<usize>,
        /// Maximum scanned ref rows (default: 10,000).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        ref_budget: Option<u32>,
        /// Override the oversized Blob allowance and authorize local Git where native streaming is unavailable.
        #[arg(long)]
        large_blob_budget: Option<u64>,
    },
    /// Compare a local Git branch to one native revision without moving either ref.
    Compare {
        source: PathBuf,
        #[arg(long)]
        branch: ravel::refs::BranchName,
        #[arg(long)]
        against: ravel::selector::Revision,
        #[arg(long)]
        scratch: Option<PathBuf>,
    },
    /// Export native branches and tags, or one exact revision, to a new bare Git repository.
    Export(GitExportArgs),
    /// Preview or fetch a pinned local Git branch into an inactive native branch.
    BridgeFetch(GitBridgeFetchArgs),
    /// Publish an exact native revision to a local Git branch or isolated review ref.
    BridgePush(GitBridgePushArgs),
    /// Look up a full SHA-1 or SHA-256 Git object ID from import.
    Map { id: String },
    /// Show original Git IDs actually recorded for a native object.
    MapNative {
        /// Native object ID; omit to use the current native Commit.
        id: Option<ravel::object::ObjectId>,
    },
}

#[derive(Subcommand)]
enum OpCommand {
    /// List recent successful operations.
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Inspect a recorded operation.
    Show { id: uuid::Uuid },
    /// Create a compensating commit for an eligible active-tip operation.
    Undo {
        id: uuid::Uuid,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Restore the prior content by compensating for the specified undo.
    Redo {
        id: uuid::Uuid,
        /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
        #[arg(long)]
        author_name: Option<String>,
        /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
        #[arg(long)]
        author_email: Option<String>,
    },
    /// Finish an interrupted reversal.
    Resume,
    /// Cancel a reversal only before file application begins.
    Abort,
}

#[derive(Args)]
struct TagArgs {
    /// Omit to list tags instead of creating one.
    name: Option<ravel::tags::TagName>,
    /// Inspect one verified tag without creating or moving it.
    #[arg(long, conflicts_with_all = ["name", "limit", "after"])]
    show: Option<ravel::tags::TagName>,
    /// Restore a tagged Blob or Tree into a new path; never change a ref.
    #[arg(long, requires = "into", conflicts_with_all = ["name", "show", "limit", "after"])]
    extract: Option<ravel::tags::TagName>,
    #[arg(long, requires = "extract")]
    into: Option<PathBuf>,
    /// Return a page of up to 1000 tags in exact name order.
    #[arg(long, conflicts_with = "name", value_parser = clap::value_parser!(u16).range(1..=1000))]
    limit: Option<u16>,
    /// Start strictly after this name, even if it does not exist.
    #[arg(long, requires = "limit")]
    after: Option<ravel::tags::TagName>,
    #[arg(long, requires = "name")]
    target: Option<ravel::selector::Revision>,
    /// Logical object limit for complete target verification.
    #[arg(long, requires = "name")]
    object_budget: Option<usize>,
    /// Create an annotated tag instead of a lightweight tag.
    #[arg(long, short, requires = "name")]
    message: Option<String>,
    /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
    #[arg(long, requires = "message")]
    author_name: Option<String>,
    /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
    #[arg(long, requires = "message")]
    author_email: Option<String>,
}

#[derive(Args)]
#[group(skip)]
struct JsonArrayArgs {
    /// Explicit JSON pointer for an ordered array; empty means the whole file.
    #[arg(long, requires = "array_key")]
    array_pointer: Option<String>,
    /// A unique string property that identifies each row.
    #[arg(long, requires = "array_pointer")]
    array_key: Option<String>,
}

#[derive(Args)]
#[group(skip)]
struct JsonResolutionArrayArgs {
    /// Explicit JSON pointer for an ordered array on each selected JSON conflict path.
    #[arg(long, requires_all = ["array_key", "resolve_json"])]
    array_pointer: Option<String>,
    /// A unique string property that identifies each row.
    #[arg(long, requires_all = ["array_pointer", "resolve_json"])]
    array_key: Option<String>,
}

fn json_array_rule(
    pointer: Option<&str>,
    key: Option<&str>,
) -> io::Result<Option<ravel::json_merge::JsonArrayRule>> {
    pointer
        .zip(key)
        .map(|(pointer, key)| ravel::json_merge::JsonArrayRule::new(pointer, key))
        .transpose()
}

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("merge_action").args(["target","pending","proceed","abort","ours","theirs","base","resolve_file","resolve_json","resolve_toml","resolve_pipeline","render"]).required(true).multiple(false)))]
struct MergeArgs {
    target: Option<ravel::selector::Revision>,
    /// Inspect what would merge without creating a draft or publishing files.
    #[arg(long, requires = "target", conflicts_with = "message")]
    preview: bool,
    /// Inspect conflicts and recorded choices, or a prepared file transition.
    #[arg(long)]
    pending: bool,
    /// Continue a resolved draft or finish a prepared file transition.
    #[arg(long = "continue")]
    proceed: bool,
    /// Abort a conflict draft or a merge that has not begun file application.
    #[arg(long)]
    abort: bool,
    /// Resolve a path to the active side, including its absence.
    #[arg(long)]
    ours: Option<ravel::path::RepoPath>,
    /// Resolve a path to the selected revision's side.
    #[arg(long)]
    theirs: Option<ravel::path::RepoPath>,
    /// Resolve a path to the common ancestor's version.
    #[arg(long)]
    base: Option<ravel::path::RepoPath>,
    /// Record clean structural JSON plans for selected conflict paths (repeatable).
    #[arg(long, conflicts_with = "message")]
    resolve_json: Vec<ravel::path::RepoPath>,
    /// Resolve these exact pending paths by merging committed TOML values without reformatting.
    #[arg(long, conflicts_with = "message")]
    resolve_toml: Vec<ravel::path::RepoPath>,
    #[command(flatten)]
    keyed_array: JsonResolutionArrayArgs,

    /// Record a clean typed pipeline merge for one exact pending conflict path.
    #[arg(long, conflicts_with = "message")]
    resolve_pipeline: Option<ravel::path::RepoPath>,
    /// Record an edited regular-file resolution without altering the worktree.
    /// Without --using, the resolution is read from the working file itself.
    #[arg(long = "resolve-file", conflicts_with = "message")]
    resolve_file: Option<ravel::path::RepoPath>,
    /// Render a pending text conflict without writing worktree files.
    #[arg(long)]
    render: Option<ravel::path::RepoPath>,
    /// Deliberately allow conflict marker text in a supplied resolution.
    #[arg(long, requires = "resolve_file")]
    allow_markers: bool,
    /// Read the resolution bytes from this separate ordinary file instead of the working file.
    #[arg(long, requires = "resolve_file")]
    using: Option<PathBuf>,
    /// Give the recorded resolution executable mode instead of regular mode.
    #[arg(long, requires = "resolve_file")]
    executable: bool,
    /// Message for the merge commit.
    #[arg(short, long)]
    message: Option<String>,
    /// Author name; defaults to the RAVEL_AUTHOR_NAME environment variable.
    #[arg(long, requires = "message")]
    author_name: Option<String>,
    /// Author email; defaults to the RAVEL_AUTHOR_EMAIL environment variable.
    #[arg(long, requires = "message")]
    author_email: Option<String>,
}

#[derive(Args)]
struct GitlinkInspectArgs {
    #[arg(default_value = "@")]
    revision: ravel::selector::Revision,
    /// Also verify and show the exact ordinary .gitmodules Blob, when present.
    #[arg(long)]
    with_config: bool,
}

#[derive(Args)]
struct EditGitlinksArgs {
    /// Schema-1 JSON edit plan; donor paths are relative to this file.
    plan: PathBuf,
    #[arg(long)]
    branch: ravel::refs::BranchName,
    #[arg(long)]
    expect_native: ravel::object::ObjectId,
    #[arg(short, long)]
    message: String,
    #[arg(long)]
    author_name: Option<String>,
    #[arg(long)]
    author_email: Option<String>,
    /// Bound the exact native graph proof before ref publication.
    #[arg(long)]
    object_budget: Option<usize>,
}

#[derive(Args)]
struct LinkRecordArgs {
    path: ravel::path::RepoPath,
    /// Literal portable relative path to a committed ordinary file.
    #[arg(long)]
    target: String,
    #[arg(long)]
    branch: ravel::refs::BranchName,
    #[arg(long)]
    expect_native: ravel::object::ObjectId,
    /// Require a fresh link path.
    #[arg(
        long,
        conflicts_with = "expect_link",
        required_unless_present = "expect_link"
    )]
    expect_absent: bool,
    /// Replace only an existing Symlink carrying this exact native Blob.
    #[arg(long)]
    expect_link: Option<ravel::object::ObjectId>,
    #[arg(short, long)]
    message: String,
    #[arg(long)]
    author_name: Option<String>,
    #[arg(long)]
    author_email: Option<String>,
    /// Bound the deep typed graph proof before inactive-branch publication.
    #[arg(long)]
    object_budget: Option<usize>,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct SwitchArgs {
    /// Destination branch.
    branch: Option<ravel::refs::BranchName>,
    /// Show the pending switch and whether file changes have begun.
    #[arg(long)]
    pending: bool,
    /// Finish the pending switch without overwriting unexpected files.
    #[arg(long)]
    resume: bool,
    /// Cancel a pending switch that has not begun to change files.
    #[arg(long)]
    abort_prepared: bool,
    /// Retry private cleanup for a completed switch.
    #[arg(long)]
    cleanup: Option<uuid::Uuid>,
}

fn main() -> ExitCode {
    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "linux-static-policy"
    ))]
    ravel::linux_static_policy::dispatch_worker();
    #[cfg(all(windows, feature = "windows-host"))]
    ravel::windows_pipeline::dispatch_worker();
    let cli = Cli::parse();
    let result = match &cli.command {
        Command::RepositorySetup(RepositorySetupCommand::BuildInfo) => build_info(&cli),
        Command::RepositorySetup(RepositorySetupCommand::Completion { shell }) => {
            completions(&cli, *shell)
        }
        Command::RepositorySetup(RepositorySetupCommand::Root) => print_roots(&cli),
        Command::RepositorySetup(RepositorySetupCommand::Init { pool }) => {
            init(&cli, pool.as_deref())
        }
        Command::RepositorySetup(RepositorySetupCommand::Pool { command }) => {
            cli_pool::run(&cli, command)
        }
        Command::RepositorySetup(RepositorySetupCommand::Pack { command }) => {
            cli_pack::run(&cli, command)
        }
        Command::RepositorySetup(RepositorySetupCommand::Verify {
            deep,
            revision,
            tree_only,
            expect_commit,
            object_budget,
        }) => {
            if let Some(revision) = revision {
                verify_revision(
                    &cli,
                    revision,
                    *expect_commit,
                    *deep,
                    *tree_only,
                    *object_budget,
                )
            } else {
                verify(&cli, *deep, false, *object_budget)
            }
        }
        Command::RepositorySetup(RepositorySetupCommand::Doctor {
            deep,
            runtime: false,
            storage,
            ..
        }) => verify(&cli, *deep, *storage, None),
        Command::RepositorySetup(RepositorySetupCommand::Doctor {
            runtime: true,
            artifact_storage,
            artifact_deep,
            ..
        }) => repository_at(&cli).and_then(|repo| {
            runtime_doctor(
                &cli,
                &repo.info().root,
                false,
                artifact_storage.then_some(*artifact_deep),
            )
        }),
        Command::Local(LocalCommand::Add {
            paths,
            recursive,
            include_deletions,
            safe_links,
            discovery_entries,
            discovery_path_bytes,
        }) => {
            let mut budget = ravel::index::RecursiveBudget::default();
            if let Some(limit) = discovery_entries {
                budget.max_entries = *limit;
            }
            if let Some(limit) = discovery_path_bytes {
                budget.max_path_bytes = *limit;
            }
            add(
                &cli,
                paths,
                *recursive,
                *include_deletions,
                *safe_links,
                budget,
            )
        }
        Command::Local(LocalCommand::Rm { cached, paths }) => rm(&cli, *cached, paths.clone()),
        Command::Local(LocalCommand::Unstage { paths }) => unstage(&cli, paths.clone()),
        Command::Local(LocalCommand::Commit {
            message,
            author_name,
            author_email,
            object_budget,
        }) => commit(
            &cli,
            message,
            author_name.as_deref(),
            author_email.as_deref(),
            *object_budget,
        ),
        Command::Local(LocalCommand::Log {
            limit,
            from,
            path,
            all_parents,
            scan_budget,
        }) => log(
            &cli,
            ravel::graph::HistoryQuery {
                start: from.as_ref(),
                path: path.as_ref(),
                all_parents: *all_parents,
                limit: *limit,
            },
            *scan_budget,
        ),
        Command::Exchange(ExchangeCommand::MergeBase { left, right }) => {
            merge_base(&cli, left, right)
        }
        Command::Exchange(ExchangeCommand::Merge(args)) => merge(&cli, args),
        Command::Exchange(ExchangeCommand::CherryPick(args)) => cli_replay::run(&cli, args),
        Command::Exchange(ExchangeCommand::Rebase(args)) => cli_replay::run_rebase(&cli, args),
        Command::Exchange(ExchangeCommand::ReplayStack(args)) => cli_replay::run_stack(&cli, args),
        Command::Exchange(ExchangeCommand::CherryPickPlan { source, mainline }) => {
            cherry_pick_plan(&cli, source, *mainline)
        }
        Command::Exchange(ExchangeCommand::Op { command }) => operation(&cli, command),
        Command::Exchange(ExchangeCommand::Git { command }) => git_exchange(&cli, command),
        Command::Exchange(ExchangeCommand::Bundle { command }) => cli_bundle::run(&cli, command),
        Command::Exchange(ExchangeCommand::Patch { command }) => cli_patch::run(&cli, command),
        Command::Exchange(ExchangeCommand::Remote { command }) => cli_remote::run(&cli, command),
        #[cfg(feature = "signing")]
        Command::Product(ProductCommand::Signature { command }) => {
            cli_signature::run(&cli, command)
        }
        Command::Product(ProductCommand::Query { expression, limit }) => {
            query_history(&cli, expression, *limit)
        }
        Command::Product(ProductCommand::TraceChange(args)) => cli_trace::run(&cli, args),
        Command::Product(ProductCommand::BackportStatus(args)) => {
            cli_backport::backport_status(&cli, args)
        }
        Command::Product(ProductCommand::Project { command }) => cli_project::run(&cli, command),
        #[cfg(feature = "backend")]
        Command::Product(ProductCommand::Backend { project, command }) => {
            cli_backend::run(&cli, *project, command)
        }
        Command::Product(ProductCommand::Dev { command }) => cli_dev::run(&cli, command),
        Command::Product(ProductCommand::Pipeline { command }) => cli_pipeline::run(&cli, command),
        Command::Product(ProductCommand::Deploy { project, command }) => {
            cli_deployment::run(&cli, *project, command)
        }
        Command::Product(ProductCommand::Change { command }) => cli_change::run(&cli, command),
        Command::Local(LocalCommand::LinkRecord(args)) => record_link(&cli, args),
        Command::Local(LocalCommand::Materialize {
            revision,
            into,
            paths,
            safe_links,
            literal_links,
            exact_case,
        }) => materialize(
            &cli,
            revision,
            into,
            paths,
            *safe_links,
            *literal_links,
            *exact_case,
        ),
        Command::Exchange(ExchangeCommand::Reflog { branch, limit }) => {
            reflog(&cli, branch.as_ref(), *limit)
        }
        Command::Local(LocalCommand::Tag(args)) => tag(&cli, args),
        Command::Local(LocalCommand::Blame {
            path,
            from,
            limit,
            follow_renames,
        }) => blame(&cli, path, from, *limit, *follow_renames),
        Command::Local(LocalCommand::Show { revision, stat }) => show(&cli, revision, *stat),
        Command::Local(LocalCommand::Diff {
            staged,
            from,
            to,
            stat,
            name_only,
            paths,
            paths_from,
            paths_byte_budget,
        }) => diff(
            &cli,
            *staged,
            from.as_ref().zip(to.as_ref()),
            *stat,
            *name_only,
            paths,
            paths_from
                .as_deref()
                .map(|source| (source, paths_byte_budget.unwrap_or(1 << 20))),
        ),
        Command::Local(LocalCommand::DiffJson { path, from, to }) => {
            diff_json(&cli, path, from, to)
        }
        Command::Local(LocalCommand::MergeJsonPlan {
            path,
            base,
            ours,
            theirs,
            keyed_array,
        }) => merge_json_plan(&cli, path, base, ours, theirs, keyed_array),
        Command::Local(LocalCommand::MergeTomlPlan {
            path,
            base,
            ours,
            theirs,
        }) => merge_toml_plan(&cli, path, base, ours, theirs),
        Command::Local(LocalCommand::Branch {
            name,
            from,
            object_budget,
            limit,
            after,
        }) => branch(
            &cli,
            name.as_ref(),
            from.as_ref(),
            *object_budget,
            *limit,
            after.as_ref(),
        ),
        Command::Local(LocalCommand::BranchRename { old, new, expect }) => {
            rename_branch(&cli, old, new, *expect)
        }
        Command::Local(LocalCommand::Switch(args)) => switch(&cli, args),
        Command::Local(LocalCommand::Restore {
            path,
            from,
            revision,
            from_index,
        }) => restore(&cli, path, from.as_ref(), revision.as_ref(), *from_index),
        Command::Local(LocalCommand::Status {
            tracked_only,
            ignored,
            paths,
            paths_from,
            paths_byte_budget,
        }) => status(
            &cli,
            *tracked_only,
            *ignored,
            paths,
            paths_from.as_deref(),
            *paths_byte_budget,
        ),
    };
    let code = match cli.command {
        Command::RepositorySetup(RepositorySetupCommand::Root) => "ROOT_DISCOVERY",
        Command::RepositorySetup(RepositorySetupCommand::BuildInfo) => "BUILD_INFO",
        Command::RepositorySetup(RepositorySetupCommand::Completion { .. }) => "COMPLETION",
        Command::RepositorySetup(RepositorySetupCommand::Init { .. }) => "REPOSITORY_INIT",
        Command::RepositorySetup(RepositorySetupCommand::Pool { .. }) => "SHARED_POOL",
        Command::RepositorySetup(RepositorySetupCommand::Pack { .. }) => "BLOB_PACK",
        Command::RepositorySetup(RepositorySetupCommand::Verify { .. }) => "VERIFY",
        Command::RepositorySetup(RepositorySetupCommand::Doctor { .. }) => "DOCTOR",
        Command::Local(LocalCommand::Add { .. }) => "INDEX_ADD",
        Command::Local(LocalCommand::Rm { .. }) => "INDEX_REMOVE",
        Command::Local(LocalCommand::Unstage { .. }) => "INDEX_UNSTAGE",
        Command::Local(LocalCommand::Commit { .. }) => "COMMIT",
        Command::Local(LocalCommand::Log { .. }) => "LOG",
        Command::Exchange(ExchangeCommand::MergeBase { .. }) => "MERGE_BASE",
        Command::Exchange(ExchangeCommand::Merge(_)) => "MERGE",
        Command::Exchange(ExchangeCommand::CherryPick(_)) => "CHERRY_PICK",
        Command::Exchange(ExchangeCommand::Rebase(_)) => "REBASE",
        Command::Exchange(ExchangeCommand::ReplayStack(_)) => "REPLAY_STACK",
        Command::Exchange(ExchangeCommand::CherryPickPlan { .. }) => "CHERRY_PICK_PLAN",
        Command::Exchange(ExchangeCommand::Op { .. }) => "OPERATION",
        Command::Exchange(ExchangeCommand::Git { .. }) => "GIT_EXCHANGE",
        Command::Exchange(ExchangeCommand::Bundle { .. }) => "BUNDLE",
        Command::Exchange(ExchangeCommand::Patch { .. }) => "PATCH",
        Command::Exchange(ExchangeCommand::Remote { .. }) => "LOCAL_REMOTE",
        Command::Product(ProductCommand::Project { .. }) => "PROJECT",
        Command::Product(ProductCommand::Query { .. }) => "HISTORY_QUERY",
        Command::Product(ProductCommand::TraceChange(_)) => "HISTORY_QUERY",
        Command::Product(ProductCommand::BackportStatus(_)) => "BACKPORT_STATUS",
        #[cfg(feature = "signing")]
        Command::Product(ProductCommand::Signature { .. }) => "SIGNATURE",
        Command::Product(ProductCommand::Pipeline { .. }) => "PIPELINE",
        #[cfg(feature = "backend")]
        Command::Product(ProductCommand::Backend { .. }) => "BACKEND",
        Command::Product(ProductCommand::Dev { .. }) => "DEV",
        Command::Product(ProductCommand::Deploy { .. }) => "DEPLOY",
        Command::Product(ProductCommand::Change { .. }) => "CHANGE",
        Command::Local(LocalCommand::Materialize { .. }) => "MATERIALIZE",
        Command::Local(LocalCommand::LinkRecord(_)) => "LINK_RECORD",
        Command::Exchange(ExchangeCommand::Reflog { .. }) => "REFLOG",
        Command::Local(LocalCommand::Blame { .. }) => "BLAME",
        Command::Local(LocalCommand::Show { .. }) => "SHOW",
        Command::Local(LocalCommand::Tag(_)) => "TAG",
        Command::Local(LocalCommand::Diff { .. }) => "DIFF",
        Command::Local(LocalCommand::DiffJson { .. }) => "DIFF_JSON",
        Command::Local(LocalCommand::MergeJsonPlan { .. }) => "MERGE_JSON_PLAN",
        Command::Local(LocalCommand::MergeTomlPlan { .. }) => "MERGE_TOML_PLAN",
        Command::Local(LocalCommand::Branch { .. }) => "BRANCH",
        Command::Local(LocalCommand::BranchRename { .. }) => "BRANCH_RENAME",
        Command::Local(LocalCommand::Switch(_)) => "SWITCH",
        Command::Local(LocalCommand::Restore { .. }) => "RESTORE",
        Command::Local(LocalCommand::Status { .. }) => "STATUS",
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

fn init(cli: &Cli, pool: Option<&std::path::Path>) -> io::Result<()> {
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
    let repo = match pool {
        Some(path) => {
            Repository::initialize_shared(&at, &ravel::shared_pool::SharedPool::open(path)?)?
        }
        None => Repository::initialize(&at)?,
    };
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

fn completions(cli: &Cli, shell: Shell) -> io::Result<()> {
    if cli.json {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "completion writes raw shell code; omit --json",
        ));
    }
    let mut command = Cli::command().bin_name("ravel");
    command.build();
    let mut stdout = io::stdout().lock();
    shell.try_generate(&command, &mut stdout)?;
    stdout.flush()
}

fn build_info(cli: &Cli) -> io::Result<()> {
    const REVISION: Option<&str> = option_env!("RAVEL_PACKAGE_REVISION");
    let features: Vec<_> = [
        (cfg!(feature = "backend"), "backend"),
        (cfg!(feature = "s3"), "s3"),
        (cfg!(feature = "signing"), "signing"),
        (cfg!(all(windows, feature = "windows-host")), "windows-host"),
        (
            cfg!(all(
                target_os = "linux",
                target_arch = "x86_64",
                feature = "linux-static-policy"
            )),
            "linux-static-policy",
        ),
    ]
    .into_iter()
    .filter_map(|(enabled, name)| enabled.then_some(name))
    .collect();
    let version = env!("CARGO_PKG_VERSION");
    let mut out = io::stdout().lock();
    if cli.json {
        return writeln!(
            out,
            "{}",
            json!({
                "schema":1, "version":version, "revision": REVISION,
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
                "features":features, "sqlite":rusqlite::version(),
            })
        );
    }
    writeln!(
        out,
        "Ravel {version} ({} {})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )?;
    if let Some(revision) = REVISION {
        writeln!(out, "Package source: {revision}")?;
    }
    writeln!(out, "SQLite: {}", rusqlite::version())?;
    if !features.is_empty() {
        writeln!(out, "Optional features: {}", features.join(", "))?;
    }
    Ok(())
}

fn runtime_doctor(
    cli: &Cli,
    root: &std::path::Path,
    project: bool,
    artifact_deep: Option<bool>,
) -> io::Result<()> {
    let report = ravel::runtime_doctor::RuntimeDiagnosis::inspect_with_artifacts(
        root,
        project,
        artifact_deep,
    )?;
    let mut out = io::stdout().lock();
    if cli.json {
        return writeln!(
            out,
            "{}",
            json!({"schema":1,"runtime":report,"live_probe":false})
        );
    }
    if !report.initialized {
        return writeln!(
            out,
            "No local runtime has been initialized. Nothing was started."
        );
    }
    if report.runs.is_empty() && report.deployments.is_empty() {
        return writeln!(
            out,
            "No Runs or deployments are recorded. Nothing was started."
        );
    }
    if !report.runs.is_empty() {
        writeln!(
            out,
            "Recorded Runs{}: {:?}",
            if report.run_sample_truncated {
                " (bounded sample)"
            } else {
                ""
            },
            report.runs
        )?;
    }
    for row in report.deployments {
        writeln!(
            out,
            "{} on loopback port {}: {} ({:?})",
            row.name,
            row.port,
            row.recorded_status.label(),
            row.profile
        )?;
        if let Some(action) = row.recorded_status.next_step() {
            writeln!(out, "  {action}")?;
        }
        if let Some(problem) = row.problem {
            writeln!(out, "  Recorded problem: {}", problem.escape_debug())?;
        }
    }
    if let Some(census) = report.artifacts {
        writeln!(
            out,
            "Artifact store: {} manifests, {} distinct payloads, {} unavailable, {} damaged.",
            census.manifests,
            census.distinct_payloads,
            census.unavailable_payloads,
            census.damaged_payloads
        )?;
        let serving = &census.roles["serving"];
        writeln!(
            out,
            "Recorded serving generations use {} distinct artifact bytes.",
            serving.payload_bytes
        )?;
    }
    writeln!(out, "This is recorded state, not a live health probe.")
}

fn record_link(cli: &Cli, args: &LinkRecordArgs) -> io::Result<()> {
    let proof =
        repository_at(cli)?.record_inactive_link(ravel::native_link::LinkRecordRequest {
            branch: &args.branch,
            expect_native: args.expect_native,
            expect_link: if args.expect_absent {
                None
            } else {
                args.expect_link
            },
            path: &args.path,
            target: &args.target,
            author: identity(args.author_name.as_deref(), args.author_email.as_deref())?,
            message: args.message.as_bytes().to_vec(),
            object_budget: args.object_budget,
        })?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"link_record":proof}))
    } else {
        writeln!(
            out,
            "Recorded {} -> {} on {} at {}.",
            proof.path, proof.target, proof.branch, proof.commit
        )
    }
}

fn verify_revision(
    cli: &Cli,
    revision: &ravel::selector::Revision,
    expected: Option<ravel::object::ObjectId>,
    deep: bool,
    tree_only: bool,
    object_budget: Option<usize>,
) -> io::Result<()> {
    use ravel::verify::RevisionVerificationScope;
    let scope = if tree_only {
        RevisionVerificationScope::Tree
    } else {
        RevisionVerificationScope::Ancestry
    };
    let report = repository_at(cli)?.verify_revision_with_object_budget(
        revision,
        expected,
        deep,
        scope,
        object_budget,
    )?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"revision_verification":report})
        )
    } else {
        writeln!(
            out,
            "Verified exact {} at {}: {} trees and {} Blobs ({}).",
            scope.name(),
            report.commit,
            report.objects.trees,
            report.objects.blobs,
            if deep { "contents" } else { "envelopes only" }
        )
    }
}

fn verify(cli: &Cli, deep: bool, storage: bool, object_budget: Option<usize>) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let report = repo.verify_with_object_budget(deep, object_budget)?;
    let storage = storage
        .then(|| repo.pool().observe_bound_storage())
        .transpose()?;
    let mut out = io::stdout().lock();
    if cli.json {
        #[derive(Serialize)]
        struct Report {
            schema: u8,
            verification: ravel::verify::Verification,
            #[serde(skip_serializing_if = "Option::is_none")]
            storage: Option<ravel::pool::BoundStorageObservation>,
        }
        serde_json::to_writer(
            &mut out,
            &Report {
                schema: 1,
                verification: report,
                storage,
            },
        )
        .map_err(io::Error::other)?;
        return writeln!(out);
    }
    let mode = if deep {
        "content"
    } else {
        "metadata and Blob envelopes"
    };
    writeln!(
        out,
        "Verified {mode}: {} commits, {} trees, {} blobs, {} tags on {}",
        report.objects.commits,
        report.objects.trees,
        report.objects.blobs,
        report.objects.tags,
        report.active_branch
    )?;
    if let Some(observed) = storage {
        writeln!(out, "Bound pool observation, not a reclamation plan:")?;
        writeln!(
            out,
            "  Loose: {} files, {} bytes; {} other entries",
            observed.loose.ordinary_files, observed.loose.file_bytes, observed.loose.other_entries
        )?;
        if let Some(bytes) = observed.loose.allocated_bytes {
            writeln!(out, "  Loose file allocation: {bytes} bytes")?;
        }
        if let Some(packs) = observed.blob_packs {
            writeln!(
                out,
                "  Committed Blob packs: {} files, {} bytes and {} catalog bytes",
                packs.committed_files, packs.committed_pack_file_bytes, packs.catalog_file_bytes
            )?;
            if let Some(bytes) = packs.allocated_committed_and_catalog_bytes {
                writeln!(out, "  Blob pack and catalog allocation: {bytes} bytes")?;
            }
        }
        if let Some(group) = observed.grouped_metadata {
            writeln!(
                out,
                "  Grouped metadata: {} records, {} bytes",
                group.records, group.file_bytes
            )?;
            if let Some(bytes) = group.allocated_bytes {
                writeln!(out, "  Grouped metadata allocation: {bytes} bytes")?;
            }
        }
    }
    if let Some(operation) = report.pending_worktree {
        writeln!(
            out,
            "Worktree operation {operation} is pending; verify did not finish it."
        )?;
    }
    if let Some(operation) = report.pending_merge {
        writeln!(
            out,
            "Merge {operation} has a conflict draft; verify did not modify it."
        )?;
    }
    Ok(())
}

fn repository_at(cli: &Cli) -> io::Result<Repository> {
    let at = match &cli.at {
        Some(at) => at.clone(),
        None => std::env::current_dir()?,
    };
    let root = Roots::discover_repository(&at)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no enclosing Ravel repository"))?;
    Repository::open(&root)
}

fn add(
    cli: &Cli,
    paths: &[String],
    recursive: bool,
    include_deletions: bool,
    safe_links: bool,
    budget: ravel::index::RecursiveBudget,
) -> io::Result<()> {
    use ravel::index::{RecursiveAdd, RecursiveStagePolicy};
    let repository = repository_at(cli)?;
    let parse = || {
        paths
            .iter()
            .map(|path| path.parse().map_err(io::Error::other))
            .collect::<io::Result<Vec<_>>>()
    };
    let (entries, deletions) = if recursive {
        let scope = if paths.len() == 1 && paths[0] == "." {
            RecursiveAdd::Root
        } else {
            RecursiveAdd::Paths(parse()?)
        };
        let result = repository.stage_recursive_profile(
            scope,
            RecursiveStagePolicy {
                include_deletions,
                safe_links,
            },
            budget,
        )?;
        (result.entries, result.removed)
    } else if safe_links {
        (repository.stage_files_and_links(parse()?)?, Vec::new())
    } else {
        (repository.stage_files(parse()?)?, Vec::new())
    };
    let mut out = io::stdout().lock();
    if cli.json {
        let records: Vec<_> = entries
            .iter()
            .map(ravel::index::StagedReceipt::from)
            .collect();
        let mut response = json!({"schema":1,"staged":records});
        if include_deletions {
            response["removed"] = json!(deletions.iter().map(|p| p.as_str()).collect::<Vec<_>>());
        }
        serde_json::to_writer(&mut out, &response)?;
        writeln!(out)
    } else {
        for entry in entries {
            writeln!(out, "staged {}", entry.path.as_str())?;
        }
        for path in deletions {
            writeln!(out, "staged removal {}", path.as_str())?;
        }
        Ok(())
    }
}

fn identity(name: Option<&str>, email: Option<&str>) -> io::Result<ravel::format::Identity> {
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    Ok(ravel::format::Identity {
        name: author(name, "RAVEL_AUTHOR_NAME")?,
        email: author(email, "RAVEL_AUTHOR_EMAIL")?,
        seconds: i64::try_from(now.as_secs()).map_err(io::Error::other)?,
        offset_minutes: 0,
    })
}

fn commit(
    cli: &Cli,
    message: &str,
    name: Option<&str>,
    email: Option<&str>,
    object_budget: Option<usize>,
) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let branch = repo.current_branch()?;
    let who = identity(name, email)?;
    let id = repo.commit_staged_with_object_budget(
        &branch,
        who,
        message.as_bytes().to_vec(),
        object_budget,
    )?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"commit":id.to_string()}))
    } else {
        writeln!(out, "committed {id}")
    }
}

fn tag(cli: &Cli, args: &TagArgs) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let mut out = io::stdout().lock();
    if let (Some(name), Some(into)) = (&args.extract, &args.into) {
        let receipt = repo.extract_tag(name, into)?;
        return if cli.json {
            writeln!(out, "{}", json!({"schema": 1, "extracted_tag": receipt}))
        } else {
            writeln!(
                out,
                "extracted {} {} from {}",
                receipt.kind, receipt.object, receipt.name
            )
        };
    }
    let (tags, next_after) = if let Some(name) = &args.show {
        (vec![repo.tag(name)?], None)
    } else if let Some(name) = &args.name {
        let target = repo
            .inspect_revision(
                args.target
                    .as_ref()
                    .unwrap_or(&ravel::selector::Revision::Current),
            )?
            .id;
        let annotated = args
            .message
            .as_ref()
            .map(|msg| -> io::Result<_> {
                Ok((
                    identity(args.author_name.as_deref(), args.author_email.as_deref())?,
                    msg.as_bytes().to_vec(),
                ))
            })
            .transpose()?;
        (
            vec![repo.create_tag_with_object_budget(
                name,
                target,
                annotated,
                args.object_budget,
            )?],
            None,
        )
    } else if let Some(limit) = args.limit {
        let page = repo.tag_page(args.after.as_ref(), limit)?;
        (page.tags, page.next_after)
    } else {
        (repo.tags()?, None)
    };
    if cli.json {
        let rows: Vec<_> = tags.iter().map(tag_json).collect();
        let mut result = json!({"schema":1,"tags":rows});
        if args.limit.is_some() {
            result["next_after"] = json!(next_after.as_ref().map(ravel::tags::TagName::as_str));
        }
        writeln!(out, "{result}")
    } else {
        for tag in tags {
            let category = if tag.annotation.is_some() {
                "annotated"
            } else {
                "lightweight"
            };
            writeln!(out, "{} -> {} ({category})", tag.name.as_str(), tag.target)?;
            if args.show.is_some() {
                writeln!(out, "Object: {}", tag.id)?;
                if let Some(annotation) = &tag.annotation {
                    writeln!(
                        out,
                        "Tagger: {} <{}>\n",
                        String::from_utf8_lossy(&annotation.tagger.name).escape_debug(),
                        String::from_utf8_lossy(&annotation.tagger.email).escape_debug(),
                    )?;
                    for line in String::from_utf8_lossy(&annotation.message).lines() {
                        writeln!(out, "{}", ravel::io::terminal_text(line))?;
                    }
                }
            }
        }
        if let (Some(limit), Some(next)) = (args.limit, next_after) {
            writeln!(
                out,
                "Next page: tag --limit {limit} --after={}",
                next.as_str()
            )?;
        }
        Ok(())
    }
}

fn identity_json(value: &ravel::format::Identity) -> serde_json::Value {
    json!({"name":String::from_utf8_lossy(&value.name),"email":String::from_utf8_lossy(&value.email),
        "seconds":value.seconds,"offset_minutes":value.offset_minutes})
}

struct GitTagSourceId<'a>(&'a [u8]);

impl std::fmt::Display for GitTagSourceId<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

fn tag_json(value: &ravel::tags::TagRef) -> serde_json::Value {
    let annotation = value.annotation.as_ref().map(|tag| {
        let mut value = json!({
            "message":String::from_utf8_lossy(&tag.message),
            "tagger":identity_json(&tag.tagger),
        });
        if let Some(signature) = &tag.git_signature {
            value["git_signature"] = json!({
                "source_object": GitTagSourceId(&signature.source_id).to_string(),
                "trust": "not_evaluated",
            });
        }
        value
    });
    let mut output = json!({"name":value.name.as_str(),"object":value.id.to_string(),"target":value.target.to_string(),"annotation":annotation});
    let target_kind = match value.target_kind {
        ravel::format::Kind::Blob => Some("blob"),
        ravel::format::Kind::Tree => Some("tree"),
        ravel::format::Kind::Tag => Some("tag"),
        ravel::format::Kind::Commit => None,
    };
    if let Some(kind) = target_kind {
        output["target_kind"] = json!(kind);
    }
    output
}

fn blame(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    from: &ravel::selector::Revision,
    limit: usize,
    follow_renames: bool,
) -> io::Result<()> {
    let report = repository_at(cli)?.blame_with_renames(from, path, limit, follow_renames)?;
    let mut out = io::stdout().lock();
    if cli.json {
        #[derive(serde::Serialize)]
        struct Output {
            schema: u8,
            blame: ravel::blame::Blame,
        }
        serde_json::to_writer(
            &mut out,
            &Output {
                schema: 1,
                blame: report,
            },
        )
        .map_err(io::Error::other)?;
        return writeln!(out);
    }
    for line in report.lines {
        let commit = line
            .origin
            .as_ref()
            .and_then(|origin| origin.commit.get(..12))
            .unwrap_or("????????????");
        let source = line
            .origin
            .as_ref()
            .map(|origin| origin.line.to_string())
            .unwrap_or_else(|| "?".into());
        if let Some(path) = line
            .origin
            .as_ref()
            .and_then(|origin| origin.path_index)
            .and_then(|index| report.origin_paths.get(index))
        {
            write!(out, "{commit} {path}:{source} {:>5} | ", line.line)?;
        } else {
            write!(out, "{commit} {source:>5} {:>5} | ", line.line)?;
        }
        print_blame_text(&mut out, &line.text)?;
    }
    if let Some(boundary) = report.boundary {
        writeln!(out, "Unresolved lines (?): {boundary}.")?;
    }
    Ok(())
}

fn print_blame_text(out: &mut impl Write, text: &str) -> io::Result<()> {
    let line = text.strip_suffix('\n').unwrap_or(text);
    writeln!(out, "{}", ravel::io::terminal_text(line))
}

fn show(cli: &Cli, revision: &ravel::selector::Revision, stat: bool) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let found = repo.inspect_revision(revision)?;
    let commit = found.commit;
    let rows = if stat {
        Some(repo.diff_commit(commit.parents.first().copied(), found.id, false)?)
    } else {
        None
    };
    let mut out = io::stdout().lock();
    if cli.json {
        let mut row = json!({"schema":1,"id":found.id.to_string(),
            "root":commit.root.to_string(),"parents":commit.parents.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "author":identity_json(&commit.author),"committer":identity_json(&commit.committer),
            "message":commit.display_message(),"tag":found.tag.as_ref().map(tag_json),"paths":rows});
        if let Some(label) = commit.source_message_encoding() {
            row["source_encoding"] = json!(label);
            row["message_bytes"] = json!(commit.message);
        }
        let merge_tags = commit.source_merge_tags().map_err(io::Error::other)?;
        if !merge_tags.is_empty() {
            row["git_merge_tags"] = json!(merge_tags.into_iter().map(|tag| json!({
                "name": String::from_utf8_lossy(&tag.name),
                "name_bytes": tag.name, "git_target": tag.git_target,
                "native_parent": tag.native_parent.to_string(), "parent_number": tag.parent_number,
            })).collect::<Vec<_>>());
        }
        writeln!(out, "{row}")
    } else {
        if let Some(tag) = found.tag {
            writeln!(out, "tag {} -> {}", tag.name.as_str(), tag.target)?;
            if let Some(annotation) = tag.annotation {
                for line in String::from_utf8_lossy(&annotation.message).lines() {
                    writeln!(out, "  {}", ravel::io::terminal_text(line))?;
                }
            }
        }
        writeln!(
            out,
            "commit {}
tree {}",
            found.id, commit.root
        )?;
        for parent in &commit.parents {
            writeln!(out, "parent {parent}")?;
        }
        writeln!(
            out,
            "author {} <{}>",
            String::from_utf8_lossy(&commit.author.name).escape_debug(),
            String::from_utf8_lossy(&commit.author.email).escape_debug()
        )?;
        if let Some(label) = commit.source_message_encoding() {
            writeln!(out, "source encoding {label}")?;
        }
        for line in commit.display_message().lines() {
            writeln!(out, "  {}", ravel::io::terminal_text(line))?;
        }
        if let Some(rows) = rows {
            for row in rows {
                if let Some(prior) = row.prior_path {
                    writeln!(
                        out,
                        "  {:?} {} -> {}",
                        row.kind,
                        prior.escape_debug(),
                        row.path.escape_debug()
                    )?;
                } else {
                    let stats = row
                        .text
                        .as_ref()
                        .and_then(|text| text.inserted.zip(text.deleted));
                    if let Some((add, drop)) = stats {
                        writeln!(
                            out,
                            "  {:?} {} +{add} -{drop}",
                            row.kind,
                            row.path.escape_debug()
                        )?;
                    } else {
                        writeln!(out, "  {:?} {}", row.kind, row.path.escape_debug())?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn materialize(
    cli: &Cli,
    revision: &ravel::selector::Revision,
    into: &std::path::Path,
    paths: &[ravel::path::RepoPath],
    safe_links: bool,
    literal_links: bool,
    exact_case: bool,
) -> io::Result<()> {
    let repo = repository_at(cli)?;
    if exact_case {
        if safe_links || literal_links {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--exact-case is an ordinary file export and cannot be combined with link modes",
            ));
        }
        let report = repo.materialize_exact_case(revision, into, paths)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"exact_case_export":report}))
        } else {
            writeln!(
                out,
                "Exported {} ordinary files with exact name spelling from {}.",
                report.files, report.commit,
            )
        };
    }
    if literal_links {
        let report = repo.materialize_with_literal_links(revision, into, paths)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1, "literal_link_export":report}))
        } else {
            writeln!(
                out,
                "Materialized {} files ({} link targets as literal files) from {}.",
                report.tree.files, report.literal_links, report.tree.commit
            )
        };
    }
    if safe_links {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let report = repo.materialize_with_safe_links(revision, into, paths)?;
            let mut out = io::stdout().lock();
            return if cli.json {
                writeln!(out, "{}", json!({"schema":1, "linked_export":report}))
            } else {
                writeln!(
                    out,
                    "Materialized {} files and {} bounded links from {}.",
                    report.tree.files, report.links, report.tree.commit
                )
            };
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "safe linked exports require Linux, macOS, or native Windows link support",
        ));
    }
    if !paths.is_empty() {
        let report = repo.materialize_paths(revision, into, paths)?;
        let mut out = io::stdout().lock();
        let names: Vec<_> = paths.iter().map(|path| path.as_str()).collect();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"sparse_export":{"source_commit":report.commit,
                "selected":names,"files":report.files,"directories":report.directories}})
            )
        } else {
            writeln!(
                out,
                "Exported {} files from selected paths in {}.",
                report.files, report.commit
            )
        };
    }
    let report = repo.materialize(revision, into)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"materialized":report}))
    } else {
        writeln!(
            out,
            "Materialized {} files and {} directories from {}.",
            report.files, report.directories, report.commit
        )
    }
}

fn print_git_migration_progress(progress: ravel::git_exchange::GitMigrationProgress) {
    let mut stderr = std::io::stderr().lock();
    if serde_json::to_writer(&mut stderr, &progress).is_ok() {
        let _ = writeln!(stderr);
    }
}

fn borrowed_selection<'a>(
    commit: Option<&'a str>,
    manifest: Option<&'a std::path::Path>,
) -> io::Result<ravel::git_exchange::BorrowedGitSelection<'a>> {
    use ravel::git_exchange::BorrowedGitSelection;
    match (commit, manifest) {
        (Some(commit), None) => Ok(BorrowedGitSelection::Commit(commit)),
        (None, Some(manifest)) => Ok(BorrowedGitSelection::RefSet(manifest)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shared Git recovery requires exactly one of --from-commit or --ref-set",
        )),
    }
}

fn git_exchange(cli: &Cli, command: &GitCommand) -> io::Result<()> {
    use ravel::git_exchange;
    let mut out = io::stdout().lock();
    match command {
        GitCommand::ImportBorrowed(GitImportBorrowedArgs {
            source,
            from_commit,
            ref_set,
            ref_budget,
            donor,
            into,
            checkout,
            checkout_safe_links,
            primary_copy_budget,
            decoded_byte_budget,
            large_blob_budget,
        }) => {
            let donors: Vec<_> = donor.iter().map(PathBuf::as_path).collect();
            let selection = borrowed_selection(from_commit.as_deref(), ref_set.as_deref())?;
            let result = git_exchange::import_borrowed_selection(
                source,
                &donors,
                into,
                selection,
                *primary_copy_budget,
                *decoded_byte_budget,
                git_exchange::GitImportOptions {
                    checkout: *checkout,
                    checkout_safe_links: *checkout_safe_links,
                    preserve_signed: true,
                    preserve_gitlinks: true,
                    preserve_object_tags: ref_set.is_some(),
                    ref_budget: ref_budget.map(|n| n as usize),
                    preserve_encoding: true,
                    large_blob_budget: *large_blob_budget,
                    compact_blobs: true,
                    ..Default::default()
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"borrowed_git_import":result}))
            } else {
                writeln!(
                    out,
                    "Imported {} with approved local donors; {} primary bytes copied.",
                    result.exact_git_commit, result.primary_bytes
                )
            }
        }
        GitCommand::ImportBundle(args) => {
            let bases: Vec<_> = args.base_bundles.iter().map(PathBuf::as_path).collect();
            let options = git_exchange::GitImportOptions {
                checkout: args.checkout,
                checkout_safe_links: args.checkout_safe_links,
                preserve_signed: true,
                preserve_encoding: true,
                preserve_gitlinks: true,
                preserve_object_tags: args.ref_set.is_some(),
                object_budget: args.object_budget,
                ref_budget: args.ref_budget,
                large_blob_budget: args.large_blob_budget,
                compact_blobs: true,
                ..Default::default()
            };
            if let Some(manifest) = &args.ref_set {
                let proof = git_exchange::import_local_bundle_ref_set(
                    &args.source,
                    &bases,
                    manifest,
                    &args.into,
                    args.bundle_byte_budget,
                    options,
                )?;
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"git_bundle_import":proof}))
                } else {
                    writeln!(
                        out,
                        "Imported {} Git bundle branches and {} tags (active {}; {} stored bytes, {} pack records).",
                        proof.branches,
                        proof.tags,
                        proof.active_branch,
                        proof.bundle_bytes,
                        proof.packed_objects
                    )
                }
            } else {
                let (Some(branch), Some(expected)) = (&args.branch, &args.expect_git) else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "choose --branch plus --expect-git or --ref-set",
                    ));
                };
                let proof = git_exchange::import_local_bundle_chain(
                    &args.source,
                    &bases,
                    branch,
                    expected,
                    &args.into,
                    args.bundle_byte_budget,
                    options,
                )?;
                if cli.json {
                    writeln!(out, "{}", json!({"schema":1,"git_bundle_import":proof}))
                } else {
                    writeln!(
                        out,
                        "Imported Git bundle branch {} at {} ({} stored bytes, {} pack records).",
                        proof.selected_branch,
                        proof.exact_git_commit,
                        proof.bundle_bytes,
                        proof.packed_objects
                    )
                }
            }
        }
        GitCommand::Import(GitImportArgs {
            source,
            into,
            branch,
            checkout,
            checkout_safe_links,
            preserve_signed,
            strict_metadata,
            linked_common,
            complete_donor,
            reftable,
            large_blob_budget,
            preserve_gitlinks,
            preserve_object_tags,
            preserve_encoding,
            preserve_device_names,
            compact_blobs,
            group_metadata,
            loose,
            local_partial,
            missing_from,
            from_commit,
            ref_set,
            ref_budget,
            object_budget,
            progress,
        }) => {
            let preserve_metadata =
                cfg!(any(target_os = "linux", target_os = "macos", windows)) && !*strict_metadata;
            let options = git_exchange::GitImportOptions {
                checkout: *checkout,
                checkout_safe_links: *checkout_safe_links,
                preserve_signed: preserve_metadata || *preserve_signed,
                preserve_gitlinks: preserve_metadata || *preserve_gitlinks,
                preserve_object_tags: *preserve_object_tags,
                preserve_encoding: preserve_metadata || *preserve_encoding,
                preserve_device_names: *preserve_device_names,
                compact_blobs: *compact_blobs,
                group_metadata: *group_metadata,
                adaptive_storage: cfg!(any(target_os = "linux", target_os = "macos", windows))
                    && !*loose
                    && !*compact_blobs
                    && !*group_metadata,
                large_blob_budget: *large_blob_budget,
                stream_direct_blobs: cfg!(any(target_os = "linux", target_os = "macos", windows)),
                ref_budget: ref_budget.map(|n| n as usize),
                object_budget: *object_budget,
                progress_observer: progress.then_some(print_git_migration_progress),
            };
            let report = if *local_partial {
                let donors = missing_from
                    .iter()
                    .map(PathBuf::as_path)
                    .collect::<Vec<_>>();
                if let Some(manifest) = ref_set {
                    git_exchange::import_pinned_ref_set_with_donors(
                        source, into, manifest, options, &donors,
                    )?
                } else {
                    git_exchange::import_local_partial_with_donors(
                        source,
                        into,
                        branch.as_ref(),
                        options,
                        *reftable,
                        &donors,
                    )?
                }
            } else if let Some(manifest) = ref_set {
                git_exchange::import_pinned_ref_set(source, into, manifest, options)?
            } else if *reftable && linked_common.is_some() {
                let common = linked_common.as_ref().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "missing approved common Git repository",
                    )
                })?;
                git_exchange::import_reftable_linked_worktree(
                    source,
                    common,
                    into,
                    branch.as_ref(),
                    from_commit.as_deref(),
                    options,
                )?
            } else if let Some(pin) = from_commit {
                if *reftable {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--from-commit with --reftable requires an explicitly linked common repository",
                    ));
                }
                if let Some(common) = linked_common {
                    git_exchange::import_detached_linked_worktree(
                        source, common, into, pin, options,
                    )?
                } else {
                    git_exchange::import_exact_commit(source, into, pin, options)?
                }
            } else if *reftable {
                git_exchange::import_reftable(source, into, branch.as_ref(), options)?
            } else if let Some(common) = linked_common {
                git_exchange::import_linked_worktree(
                    source,
                    common,
                    into,
                    branch.as_ref(),
                    options,
                )?
            } else if let Some(donor) = complete_donor {
                git_exchange::import_shallow_from_donor(
                    source,
                    donor,
                    into,
                    branch.as_ref(),
                    options,
                )?
            } else if preserve_metadata
                || options.stream_direct_blobs
                || options.adaptive_storage
                || *preserve_object_tags
                || *checkout_safe_links
                || *preserve_encoding
                || *preserve_device_names
                || *compact_blobs
                || *group_metadata
                || ref_budget.is_some()
                || object_budget.is_some()
                || *progress
                || (*checkout && *preserve_gitlinks)
            {
                git_exchange::import_preserving_metadata(source, into, branch.as_ref(), options)?
            } else if *preserve_gitlinks {
                git_exchange::import_preserving_gitlinks(
                    source,
                    into,
                    branch.as_ref(),
                    *preserve_signed,
                    *large_blob_budget,
                )?
            } else if let Some(bytes) = large_blob_budget {
                git_exchange::import_with_large_blob_budget(
                    source,
                    into,
                    branch.as_ref(),
                    *checkout,
                    *preserve_signed,
                    *bytes,
                )?
            } else if *preserve_signed {
                git_exchange::import_preserving_signatures(
                    source,
                    into,
                    branch.as_ref(),
                    *checkout,
                )?
            } else if *checkout {
                git_exchange::import_checkout(source, into, branch.as_ref())?
            } else {
                match branch {
                    Some(branch) => git_exchange::import_branch(source, into, branch)?,
                    None => git_exchange::import(source, into)?,
                }
            };
            if *progress {
                print_git_migration_progress(git_exchange::GitMigrationProgress {
                    phase: git_exchange::GitMigrationPhase::Published,
                    mapped_objects: report.mapped_objects,
                });
            }
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"import":report}))
            } else {
                writeln!(
                    out,
                    "Imported {} objects, {} branches and {} tags (HEAD {}). {}",
                    report.mapped_objects,
                    report.branches,
                    report.tags,
                    report.head,
                    if report.worktree_materialized {
                        "The active branch was checked out."
                    } else {
                        "Working files were not checked out."
                    }
                )?;
                if report.preserved_case_aliases != 0 {
                    writeln!(
                        out,
                        "Retained {} case-equivalent names in Git history. A tree with both spellings cannot be checked out.",
                        report.preserved_case_aliases,
                    )?;
                }
                Ok(())
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        GitCommand::Materialize {
            revision,
            into,
            bindings,
            paths,
            lfs_bindings,
            lfs_byte_budget,
            donor_budget,
            large_blob_budget,
            safe_links,
            literal_links,
        } => {
            let result = repository_at(cli)?.materialize_gitlinks_with_lfs(
                revision,
                bindings,
                into,
                paths,
                ravel::materialize::GitlinkExportOptions {
                    donor_budget: *donor_budget,
                    large_blob_budget: *large_blob_budget,
                    safe_links: *safe_links,
                    literal_links: *literal_links,
                },
                ravel::materialize::GitlinkLfsOptions {
                    bindings: lfs_bindings,
                    byte_budget: lfs_byte_budget.unwrap_or(512 << 20),
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1, "materialized":result}))
            } else {
                writeln!(
                    out,
                    "{}: materialized {} files with {} explicitly bound Gitlinks and {} literal link targets.",
                    result.tree.commit,
                    result.tree.files,
                    result.bindings.len(),
                    result.literal_links.unwrap_or_default()
                )
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        GitCommand::MaterializeLfs {
            revision,
            store,
            paths,
            into,
            byte_budget,
        } => {
            let receipt =
                repository_at(cli)?.materialize_lfs(revision, paths, store, into, *byte_budget)?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"materialized_lfs":receipt}))
            } else {
                writeln!(
                    out,
                    "{}: restored {} LFS files ({} bytes).",
                    receipt.tree.commit, receipt.tree.files, receipt.payload_bytes
                )
            }
        }
        GitCommand::CaptureRefSet {
            source,
            head,
            branches,
            tags,
            reftable,
        } => {
            let manifest = git_exchange::capture_ref_set_with_reftable(
                source, head, branches, tags, *reftable,
            )?;
            writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?
            )
        }
        GitCommand::RepinLink {
            path,
            branch,
            expect_native,
            expect_link,
            donor,
            git_commit,
            message,
            author_name,
            author_email,
        } => {
            let receipt = git_exchange::repin_gitlink(
                &repository_at(cli)?,
                git_exchange::GitlinkUpdateRequest {
                    path,
                    branch,
                    expect_native: *expect_native,
                    expect_link,
                    donor,
                    git_commit,
                    author: identity(author_name.as_deref(), author_email.as_deref())?,
                    message: message.as_bytes().to_vec(),
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"gitlink_update":receipt}))
            } else {
                writeln!(
                    out,
                    "{}: {} -> {} in {}",
                    receipt.path, receipt.previous_git, receipt.next_git, receipt.native_commit
                )
            }
        }
        GitCommand::EditGitlinks(args) => {
            let receipt = git_exchange::apply_gitlink_batch(
                &repository_at(cli)?,
                git_exchange::GitlinkBatchRequest {
                    plan: &args.plan,
                    branch: &args.branch,
                    expect_native: args.expect_native,
                    author: identity(args.author_name.as_deref(), args.author_email.as_deref())?,
                    message: args.message.as_bytes().to_vec(),
                    object_budget: args.object_budget,
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"gitlink_batch":receipt}))
            } else {
                writeln!(
                    out,
                    "{}: {} exact Gitlink edits{} in {}",
                    receipt.branch,
                    receipt.edits.len(),
                    if receipt.gitmodules.is_some() {
                        " and a .gitmodules change"
                    } else {
                        ""
                    },
                    receipt.native_commit
                )
            }
        }
        GitCommand::Gitlinks(GitlinkInspectArgs {
            revision,
            with_config,
        }) => {
            let repo = repository_at(cli)?;
            let (commit, pins) = git_exchange::gitlink_pins(&repo, revision)?;
            let configuration = if *with_config {
                // The pin report provides the native Commit identity as text.
                let id = commit.parse().map_err(io::Error::other)?;
                Some(git_exchange::gitmodules_blob(&repo, id)?)
            } else {
                None
            };
            if cli.json && *with_config {
                writeln!(
                    out,
                    "{}",
                    json!({
                        "schema":1, "commit":commit, "gitlinks":pins, "gitmodules_blob":configuration.flatten().map(|id| id.to_string()),
                    })
                )
            } else if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"commit":commit,"gitlinks":pins})
                )
            } else {
                match configuration {
                    Some(Some(blob)) => writeln!(out, ".gitmodules: {blob}")?,
                    Some(None) => writeln!(out, ".gitmodules: absent")?,
                    None => (),
                }
                for pin in pins {
                    writeln!(
                        out,
                        "{}  {}  {}",
                        pin.path.as_str(),
                        pin.algorithm,
                        pin.commit
                    )?;
                }
                Ok(())
            }
        }
        GitCommand::Inspect {
            source,
            branch,
            summarize_blockers,
        } => {
            let report = if *summarize_blockers {
                git_exchange::inspect_source_blockers(source, branch.as_ref())?
            } else {
                git_exchange::inspect_migration_metadata(source, branch.as_ref())?
            };
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"inspection":report}))
            } else if let Some(census) = report.blockers {
                writeln!(
                    out,
                    "{} metadata census: {} checked objects. Not a verified round trip.",
                    if census.complete {
                        "Complete"
                    } else {
                        "Partial"
                    },
                    report.checked_objects
                )?;
                for (category, row) in census.categories {
                    writeln!(
                        out,
                        "{}: {} (first: {})",
                        category, row.affected_objects, row.first_object
                    )?;
                }
                Ok(())
            } else if let Some(blocker) = report.blocker {
                writeln!(out, "Unsupported {}: {}", blocker.kind, blocker.reason)
            } else if report.result == git_exchange::GitInspectionResult::InspectionBudgetReached {
                writeln!(
                    out,
                    "Metadata inspection reached its limit after {} objects.",
                    report.checked_objects
                )
            } else {
                if report.large_blob_headers.count != 0 {
                    writeln!(
                        out,
                        "Found {} large Blob headers ({} declared bytes, {} packed deltas); their bodies and storage chains are not verified.",
                        report.large_blob_headers.count,
                        report.large_blob_headers.declared_bytes,
                        report.large_blob_headers.packed_deltas,
                    )?;
                }
                writeln!(
                    out,
                    "Git metadata checks passed for {} objects; run git check for a verified round trip.",
                    report.checked_objects
                )
            }
        }
        GitCommand::Check {
            source,
            branch,
            scratch,
            from_commit,
            borrowed_donor,
            primary_copy_budget,
            linked_common,
            ref_set,
            reftable,
            local_partial,
            missing_from,
            preserve_signed,
            strict_metadata,
            preserve_gitlinks,
            preserve_object_tags,
            preserve_encoding,
            preserve_device_names,
            packed,
            decoded_byte_budget,
            object_budget,
            ref_budget,
            large_blob_budget,
        } => {
            let donors: Vec<_> = missing_from.iter().map(PathBuf::as_path).collect();
            let borrowed: Vec<_> = borrowed_donor.iter().map(PathBuf::as_path).collect();
            let input = if !borrowed.is_empty() {
                git_exchange::GitCheckInput::Borrowed {
                    selection: borrowed_selection(from_commit.as_deref(), ref_set.as_deref())?,
                    donors: &borrowed,
                    primary_copy_budget: primary_copy_budget.unwrap_or(512 << 20),
                }
            } else if let Some(manifest) = ref_set {
                git_exchange::GitCheckInput::Pinned {
                    manifest,
                    donors: &donors,
                }
            } else if *local_partial {
                git_exchange::GitCheckInput::Offline {
                    reftable: *reftable,
                    donors: &donors,
                }
            } else {
                if !donors.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Git check --missing-from requires --local-partial or --ref-set",
                    ));
                }
                match (linked_common.as_deref(), from_commit.as_deref(), reftable) {
                    (Some(common), commit, true) => {
                        git_exchange::GitCheckInput::LinkedReftable { common, commit }
                    }
                    (Some(common), commit, false) => {
                        git_exchange::GitCheckInput::Linked { common, commit }
                    }
                    (None, Some(_), true) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Git check --reftable --from-commit requires --linked-common",
                        ));
                    }
                    (None, Some(commit), false) => git_exchange::GitCheckInput::Commit(commit),
                    (None, None, true) => git_exchange::GitCheckInput::Reftable,
                    _ => git_exchange::GitCheckInput::Files,
                }
            };
            let preserve_metadata =
                cfg!(any(target_os = "linux", target_os = "macos", windows)) && !*strict_metadata;
            let report = git_exchange::check_input(
                source,
                branch.as_ref(),
                scratch.as_deref(),
                git_exchange::GitCheckOptions {
                    preserve_signed: preserve_metadata || *preserve_signed,
                    preserve_gitlinks: preserve_metadata || *preserve_gitlinks,
                    preserve_object_tags: *preserve_object_tags,
                    preserve_encoding: preserve_metadata || *preserve_encoding,
                    preserve_device_names: *preserve_device_names,
                    packed: *packed,
                    decoded_byte_budget: *decoded_byte_budget,
                    object_budget: *object_budget,
                    ref_budget: ref_budget.map(|value| value as usize),
                    large_blob_budget: *large_blob_budget,
                    stream_direct_blobs: cfg!(any(
                        target_os = "linux",
                        target_os = "macos",
                        windows
                    )),
                },
                input,
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"check":report}))
            } else {
                writeln!(
                    out,
                    "Verified Git round trip: {} branches and {} tags (HEAD {}). No repository retained.",
                    report.selection.branches, report.selection.tags, report.selection.head
                )
            }
        }
        GitCommand::Compare {
            source,
            branch,
            against,
            scratch,
        } => {
            let report = git_exchange::compare_branch(
                &repository_at(cli)?,
                against,
                source,
                branch,
                scratch.as_deref(),
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"compare":report}))
            } else {
                writeln!(
                    out,
                    "Git {} {} vs native {}: {} ({} native-only, {} Git-only).",
                    report.git_branch,
                    report.git_tip,
                    report.native_tip,
                    report.relation.description(),
                    report.native_only,
                    report.git_only
                )?;
                if !report.merge_bases.is_empty() {
                    writeln!(out, "Native merge bases: {}", report.merge_bases.join(", "))?;
                }
                Ok(())
            }
        }
        GitCommand::Export(GitExportArgs {
            into,
            from,
            branch,
            algorithm,
            durable,
            packed,
            loose,
            reftable,
            preserve_device_names,
            large_blob_budget,
            ref_budget,
            object_budget,
            progress,
        }) => {
            let repo = repository_at(cli)?;
            let options = git_exchange::GitExportOptions {
                durable: *durable,
                packed: *packed,
                adaptive_storage: cfg!(any(target_os = "linux", target_os = "macos", windows))
                    && !*packed
                    && !*loose,
                algorithm: *algorithm,
                stream_native_blobs: cfg!(any(target_os = "linux", target_os = "macos", windows)),
                preserve_device_names: *preserve_device_names,
                ref_budget: ref_budget.map(|n| n as usize),
                object_budget: *object_budget,
                progress_observer: progress.then_some(print_git_migration_progress),
            };
            let report = if *reftable {
                let default = "main".parse().map_err(io::Error::other)?;
                let selection = from
                    .as_ref()
                    .map(|revision| (revision, branch.as_ref().unwrap_or(&default)));
                git_exchange::export_reftable(&repo, selection, into, options, *large_blob_budget)?
            } else if let Some(bytes) = large_blob_budget {
                let default = "main".parse().map_err(io::Error::other)?;
                let selection = from
                    .as_ref()
                    .map(|revision| (revision, branch.as_ref().unwrap_or(&default)));
                git_exchange::export_with_large_blob_budget(
                    &repo, selection, into, options, *bytes,
                )?
            } else if let Some(revision) = from {
                let default = "main".parse().map_err(io::Error::other)?;
                git_exchange::export_revision_with_options(
                    &repo,
                    revision,
                    branch.as_ref().unwrap_or(&default),
                    into,
                    options,
                )?
            } else {
                git_exchange::export_with_options(&repo, into, options)?
            };
            if *progress {
                print_git_migration_progress(git_exchange::GitMigrationProgress {
                    phase: git_exchange::GitMigrationPhase::Published,
                    mapped_objects: report.objects,
                });
            }
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"export":report}))
            } else {
                writeln!(
                    out,
                    "Exported {} objects, {} branches and {} tags (HEAD {}).",
                    report.objects, report.branches, report.tags, report.head
                )
            }
        }
        GitCommand::BridgeFetch(GitBridgeFetchArgs {
            source,
            branch,
            expect_git,
            into,
            expect_local,
            preserve_signed,
            preserve_gitlinks,
            plan,
            reuse_boundary,
            large_blob_budget,
            decoded_byte_budget,
            packed,
            object_budget,
            missing_from,
            borrowed_primary_budget,
            linked_common,
            reftable,
        }) => {
            let repo = repository_at(cli)?;
            let request = git_exchange::GitBridgeRequest {
                source,
                upstream: branch,
                expected_git: expect_git,
                tracking: into,
                expected_local: *expect_local,
                preserve_signed: *preserve_signed,
                preview: *plan,
            };
            let donors = missing_from
                .iter()
                .map(PathBuf::as_path)
                .collect::<Vec<_>>();
            let result = git_exchange::fetch_bridge_with_options(
                &repo,
                &request,
                git_exchange::GitBridgeFetchOptions {
                    reuse_boundary: *reuse_boundary,
                    large_blob_budget: *large_blob_budget,
                    decoded_byte_budget: *decoded_byte_budget,
                    preserve_gitlinks: *preserve_gitlinks,
                    packed: *packed,
                    object_budget: *object_budget,
                    donor_paths: &donors,
                    borrowed_primary_budget: *borrowed_primary_budget,
                    linked_common: linked_common.as_deref(),
                    reftable: *reftable,
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"bridge":result}))
            } else {
                writeln!(
                    out,
                    "{} {} at {} ({})",
                    result.action,
                    result.tracking,
                    result.native_tip,
                    if *plan {
                        "preview only"
                    } else if result.published {
                        "published"
                    } else {
                        "already current"
                    }
                )
            }
        }
        GitCommand::BridgePush(GitBridgePushArgs {
            target,
            branch,
            review_ref,
            from,
            expect_native,
            expect_git,
            expect_absent: _,
            plan,
            packed,
            object_budget,
            preserve_device_names,
            large_blob_budget,
            reftable,
        }) => {
            let result = git_exchange::push_bridge_with_options(
                &repository_at(cli)?,
                &git_exchange::GitBridgePushRequest {
                    target,
                    branch: branch
                        .as_ref()
                        .or(review_ref.as_ref())
                        .expect("Git destination group checked"),
                    from,
                    expected_native: *expect_native,
                    expected_git: expect_git.as_deref(),
                    preview: *plan,
                },
                git_exchange::GitBridgePushOptions {
                    large_blob_budget: *large_blob_budget,
                    packed: *packed,
                    object_budget: *object_budget,
                    preserve_device_names: *preserve_device_names,
                    reftable: *reftable,
                    review: review_ref.is_some(),
                },
            )?;
            if cli.json {
                writeln!(out, "{}", json!({"schema":1,"bridge":result}))
            } else {
                writeln!(
                    out,
                    "{} {} at {} ({})",
                    result.action,
                    result.review_ref.as_deref().unwrap_or(&result.branch),
                    result.git_tip,
                    if *plan {
                        "preview only"
                    } else if result.published {
                        "published"
                    } else {
                        "already current"
                    }
                )
            }
        }
        GitCommand::MapNative { id } => {
            let repository = repository_at(cli)?;
            let native = match id {
                Some(id) => *id,
                None => {
                    repository
                        .inspect_revision(&ravel::selector::Revision::Current)?
                        .id
                }
            };
            let mappings = git_exchange::recorded_git_ids(&repository, native)?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"native":native.to_string(),"git_mappings":mappings})
                )
            } else if mappings.is_empty() {
                writeln!(out, "No recorded Git IDs for {native}.")
            } else {
                for row in mappings {
                    writeln!(out, "{native} -> {}:{}", row.algorithm, row.git)?;
                }
                Ok(())
            }
        }
        GitCommand::Map { id } => {
            let result =
                git_exchange::mapped_object(&repository_at(cli)?, id)?.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "no imported mapping for this Git ID",
                    )
                })?;
            if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"git":id,"native":result.0.to_string(),"kind":result.1 as u8})
                )
            } else {
                writeln!(out, "{} -> {}", id, result.0)
            }
        }
    }
}

fn operation(cli: &Cli, command: &OpCommand) -> io::Result<()> {
    let repo = repository_at(cli)?;
    match command {
        OpCommand::Log { limit } => print_operations(cli, &repo.operations(*limit)?),
        OpCommand::Show { id } => {
            let found = repo.operation(*id)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "operation does not exist")
            })?;
            let replay = repo.replay_provenance(*id)?;
            let choices = repo.replay_choices(*id)?;
            let rebase = repo.rebase_provenance(*id)?;
            if cli.json {
                let mut value = operation_json(&found);
                if let Some(replay) = replay {
                    let mut proof = cli_replay::replay_json(replay);
                    if !choices.is_empty() {
                        proof["resolutions"] = cli_replay::choices_json(&choices);
                    }
                    value["replay"] = proof;
                }
                if let Some(rebase) = rebase {
                    value["rebase"] = serde_json::to_value(rebase)?;
                }
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    json!({"schema":1,"operation":value})
                )
            } else {
                print_operations(cli, &[found])?;
                if let Some(replay) = replay {
                    writeln!(io::stdout().lock(), "Replayed source {}", replay.commit)?;
                }
                for (path, choice) in choices {
                    writeln!(
                        io::stdout().lock(),
                        "  Resolved {} using {choice:?}",
                        path.as_str()
                    )?;
                }
                if let Some(receipt) = rebase {
                    writeln!(
                        io::stdout().lock(),
                        "Rebased {} commits from {} onto {}.",
                        receipt.steps.len(),
                        receipt.source,
                        receipt.onto
                    )?;
                }
                Ok(())
            }
        }
        _ => reverse_operation(cli, &repo, command),
    }
}

fn reflog(cli: &Cli, branch: Option<&ravel::refs::BranchName>, limit: usize) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let current;
    let selected = match branch {
        Some(branch) => branch,
        None => {
            current = repo.current_branch()?;
            &current
        }
    };
    print_operations(cli, &repo.reflog(selected, limit)?)
}

fn operation_json(value: &ravel::operations::Operation) -> serde_json::Value {
    json!({"id":value.id,"kind":value.kind,"subject":value.subject,"from_branch":value.from_branch,
        "before":value.before.map(|id|id.to_string()),"after":value.after.to_string(),
        "related":value.related,"recorded_seconds":value.recorded_seconds})
}

fn print_operations(cli: &Cli, values: &[ravel::operations::Operation]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        let values: Vec<_> = values.iter().map(operation_json).collect();
        return writeln!(out, "{}", json!({"schema":1,"operations":values}));
    }
    for event in values {
        write!(out, "{} {:?} {}", event.id, event.kind, event.subject)?;
        if let Some(before) = event.before {
            write!(out, " {before} ->")?;
        }
        writeln!(out, " {}", event.after)?;
    }
    Ok(())
}

#[cfg(any(unix, windows))]
fn reverse_operation(cli: &Cli, repo: &Repository, command: &OpCommand) -> io::Result<()> {
    if matches!(command, OpCommand::Abort) {
        let pending = repo
            .pending_switch()?
            .filter(|op| op.plan.reversal_kind().is_some())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no pending reversal"))?;
        if !repo.cancel_prepared_switch(pending.operation)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "applying reversal cannot be aborted; use op resume",
            ));
        }
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"operation":pending.operation,"action":"cancelled"})
            )
        } else {
            writeln!(out, "cancelled operation {}", pending.operation)
        };
    }
    let (id, commit) = match command {
        OpCommand::Undo {
            id,
            author_name,
            author_email,
        }
        | OpCommand::Redo {
            id,
            author_name,
            author_email,
        } => {
            let reply = repo.prepare_reversal(
                *id,
                matches!(command, OpCommand::Redo { .. }),
                identity(author_name.as_deref(), author_email.as_deref())?,
            )?;
            (reply.operation, reply.commit)
        }
        OpCommand::Resume => {
            let pending = repo
                .pending_switch()?
                .filter(|op| op.plan.reversal_kind().is_some())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no pending reversal"))?;
            (pending.operation, pending.plan.new_tip)
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a reversal command",
            ));
        }
    };
    repo.apply_pending_switch(id).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("operation {id}: {err}; retry with op resume"),
        )
    })?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"operation":id,"commit":commit.to_string()})
        )
    } else {
        writeln!(out, "operation {id}: committed {commit}")
    }
}

#[cfg(not(any(unix, windows)))]
fn reverse_operation(_: &Cli, _: &Repository, _: &OpCommand) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "operation reversal is not supported on this platform",
    ))
}

fn cherry_pick_plan(
    cli: &Cli,
    source: &ravel::selector::Revision,
    mainline: Option<usize>,
) -> io::Result<()> {
    let result = repository_at(cli)?.plan_cherry_pick(source, mainline)?;
    let plan = result.plan;
    let mut out = io::stdout().lock();
    if cli.json {
        let conflicts: Vec<_> = plan.conflicts.iter().map(merge_conflict_json).collect();
        let changed: Vec<_> = result.changed.iter().map(|p| p.as_str()).collect();
        writeln!(
            out,
            "{}",
            json!({
                "schema":1,"base":plan.base.map(|id|id.to_string()),
                "ours":plan.ours.map(|id|id.to_string()),"source":plan.theirs.to_string(),
                "changed":changed,"conflicts":conflicts,"exact_renames":plan.exact_renames,"applied":false
            })
        )
    } else {
        writeln!(
            out,
            "Replay of {}: {} changed paths, {} conflicts. No changes applied.",
            plan.theirs,
            result.changed.len(),
            plan.conflicts.len()
        )
    }
}

fn merge(cli: &Cli, args: &MergeArgs) -> io::Result<()> {
    let repo = repository_at(cli)?;
    if args.preview {
        let target = args.target.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "preview needs a revision")
        })?;
        let plan = repo.plan_merge(target)?;
        let conflicts: Vec<_> = plan.conflicts.iter().map(merge_conflict_json).collect();
        let virtual_base = plan.virtual_base.as_ref().map(|merged| {
            json!({"bases":merged.bases.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                "ambiguous_paths":merged.ambiguous.iter().map(|p| p.as_str()).collect::<Vec<_>>()})
        });
        let mut out = io::stdout().lock();
        if cli.json {
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"kind":plan.kind,"base":plan.base.map(|id|id.to_string()),
                "ours":plan.ours.map(|id|id.to_string()),"theirs":plan.theirs.to_string(),
                "virtual_base":virtual_base,
                "synthesized_paths":plan.synthesized.len(),"conflicts":conflicts,"exact_renames":plan.exact_renames})
            );
        }
        writeln!(
            out,
            "{:?}: {} synthesized path(s), {} conflict(s)",
            plan.kind,
            plan.synthesized.len(),
            plan.conflicts.len()
        )?;
        if let Some(merged) = &plan.virtual_base {
            writeln!(
                out,
                "  virtual base from {} merge bases; {} path(s) where the bases disagree",
                merged.bases.len(),
                merged.ambiguous.len()
            )?;
        }
        for rename in plan.exact_renames {
            writeln!(
                out,
                "  {} exact move: {} -> {}",
                rename.side,
                rename.from.as_str().escape_debug(),
                rename.to.as_str().escape_debug()
            )?;
        }
        for conflict in plan.conflicts {
            writeln!(
                out,
                "  {:?} {}",
                conflict.kind,
                conflict.path.as_str().escape_debug()
            )?;
        }
        return Ok(());
    }
    #[cfg(any(unix, windows))]
    return merge_worktree(cli, args, &repo);
    #[cfg(not(any(unix, windows)))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "only merge preview is supported on this platform",
    ))
}

fn merge_conflict_json(c: &ravel::merge::Conflict) -> serde_json::Value {
    let node = |entry: Option<(ravel::format::Mode, ravel::object::ObjectId)>| {
        entry.map(|(mode, id)| json!({"mode":mode as u8,"id":id.to_string()}))
    };
    json!({"path":c.path.as_str(),"kind":c.kind,"base":node(c.base),"ours":node(c.ours),"theirs":node(c.theirs)})
}

#[cfg(any(unix, windows))]
fn merge_worktree(cli: &Cli, args: &MergeArgs, repo: &Repository) -> io::Result<()> {
    use ravel::{merge::StartedMerge, merge_state::Choice};
    if !args.resolve_json.is_empty() {
        let rule = json_array_rule(
            args.keyed_array.array_pointer.as_deref(),
            args.keyed_array.array_key.as_deref(),
        )?;
        let operation = repo.choose_json_merge_paths_keyed(&args.resolve_json, rule.as_ref())?;
        return merge_action(cli, operation, "recorded structural JSON resolution for");
    }
    if !args.resolve_toml.is_empty() {
        let operation = repo.choose_toml_merge_paths(&args.resolve_toml)?;
        return merge_action(
            cli,
            operation,
            "recorded structural TOML value resolution for",
        );
    }
    let draft = repo.pending_merge()?;
    let intent = repo.pending_switch()?.filter(|p| {
        p.plan.advances_branch()
            && p.plan.reversal_kind().is_none()
            && p.plan.replay_source().is_none()
    });
    if args.message.is_some() && args.target.is_none() && !args.proceed {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--message is for a target or --continue",
        ));
    }
    if args.pending {
        let mut out = io::stdout().lock();
        if let Some(draft) = draft {
            if cli.json {
                let choices: Vec<_> = draft.conflicts.iter().map(|row| {
                    let mut value = json!({"conflict":merge_conflict_json(&row.conflict),"choice":row.choice});
                    if let Some((mode, blob)) = row.custom {
                        value["custom"] = json!({"mode":mode as u8,"blob":blob.to_string()});
                    }
                    value
                }).collect();
                return writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"phase":"conflicted","operation":draft.operation,"choices":choices})
                );
            }
            writeln!(
                out,
                "merge {} has {} conflict(s)",
                draft.operation,
                draft.conflicts.len()
            )?;
            for row in draft.conflicts {
                if let Some((mode, id)) = row.custom {
                    writeln!(
                        out,
                        "  {}  custom {:?} {}",
                        row.conflict.path.as_str().escape_debug(),
                        mode,
                        id
                    )?;
                    continue;
                }
                writeln!(
                    out,
                    "  {}  {:?}  {:?}",
                    row.conflict.path.as_str().escape_debug(),
                    row.conflict.kind,
                    row.choice
                )?;
            }
            return Ok(());
        }
        if let Some(intent) = intent {
            let phase = if intent.applying {
                "applying"
            } else {
                "prepared"
            };
            return if cli.json {
                writeln!(
                    out,
                    "{}",
                    json!({"schema":1,"phase":phase,"operation":intent.operation,"commit":intent.plan.new_tip.to_string()})
                )
            } else {
                writeln!(out, "merge {} {phase}", intent.operation)
            };
        }
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"phase":null}))
        } else {
            writeln!(out, "no pending merge")
        };
    }
    if let Some(path) = &args.render {
        use std::io::IsTerminal as _;
        let (bytes, blocks) = repo.render_merge_conflict(path)?;
        let mut out = io::stdout().lock();
        if cli.json {
            let text = String::from_utf8(bytes).map_err(io::Error::other)?;
            return writeln!(
                out,
                "{}",
                json!({
                    "schema":1, "path":path.as_str(), "conflict_blocks":blocks, "text":text
                })
            );
        }
        if out.is_terminal()
            && std::str::from_utf8(&bytes).is_ok_and(|text| {
                text.chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "conflict text contains terminal controls; redirect exact bytes to a file or use --json",
            ));
        }
        return out.write_all(&bytes);
    }
    if let Some(path) = &args.resolve_pipeline {
        use ravel::selector::Revision;
        let draft = draft
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        if !draft.conflicts.iter().any(|row| &row.conflict.path == path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "path is not in the merge draft",
            ));
        }
        let plan = repo.plan_pipeline_merge(
            &Revision::Commit(draft.base),
            &Revision::Commit(draft.ours),
            &Revision::Commit(draft.theirs),
            path,
        )?;
        let Some(text) = plan.toml else {
            let first = plan
                .conflicts
                .first()
                .ok_or_else(|| io::Error::other("pipeline plan lost its conflict"))?;
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "{}: {}; no resolution was recorded",
                    first.subject,
                    first.detail.as_deref().unwrap_or(first.reason)
                ),
            ));
        };
        let executable = plan.mode == ravel::format::Mode::Executable as u8;
        #[cfg(windows)]
        if executable {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows merge cannot install executable-mode conflict files",
            ));
        }
        repo.choose_merge_file(draft.operation, path, text.as_bytes(), executable)?;
        return merge_action(
            cli,
            draft.operation,
            "recorded typed pipeline resolution for",
        );
    }
    if let Some(path) = &args.resolve_file {
        #[cfg(windows)]
        if args.executable {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows merge cannot install executable-mode conflict files",
            ));
        }
        let draft = draft
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        let data = if let Some(source) = &args.using {
            ravel::io::read_regular_file_bounded(source, 8 << 20)?
        } else {
            repo.read_working_merge_resolution(path)?
        };
        if !args.allow_markers && ravel::merge::has_conflict_markers(&data) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "resolution still contains conflict markers; edit them out or pass --allow-markers",
            ));
        }
        repo.choose_merge_file(draft.operation, path, &data, args.executable)?;
        return merge_action(cli, draft.operation, "recorded file resolution for");
    }
    let pick = args
        .ours
        .as_ref()
        .map(|p| (p, Choice::Ours))
        .or_else(|| args.theirs.as_ref().map(|p| (p, Choice::Theirs)))
        .or_else(|| args.base.as_ref().map(|p| (p, Choice::Base)));
    if let Some((path, choice)) = pick {
        let draft = draft
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        repo.choose_merge_resolution(draft.operation, path, choice)?;
        return merge_action(cli, draft.operation, "recorded resolution for");
    }
    if args.abort {
        let abort = if let Some(draft) = draft {
            repo.abort_merge_draft(draft.operation)?
                .then_some(draft.operation)
        } else if let Some(intent) = intent {
            repo.cancel_prepared_switch(intent.operation)?
                .then_some(intent.operation)
        } else {
            None
        };
        let operation = abort.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "no abortable merge; an applying merge must be continued",
            )
        })?;
        return merge_action(cli, operation, "cancelled");
    }
    if args.proceed {
        if let Some(draft) = draft {
            let metadata = merge_identity(args)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "merge --continue needs --message and author identity",
                )
            })?;
            let prepared = repo.prepare_resolved_merge(draft.operation, metadata)?;
            return apply_merge(cli, repo, prepared);
        }
        if let Some(intent) = intent {
            let tip = intent.plan.new_tip;
            apply_merge_files(repo, intent.operation)?;
            return merge_result(cli, "resumed", tip, Some(intent.operation));
        }
        return Err(io::Error::new(io::ErrorKind::NotFound, "no pending merge"));
    }
    if draft.is_some() || intent.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "merge already pending; use merge --pending",
        ));
    }
    let target = args
        .target
        .as_ref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing merge revision"))?;
    match repo.start_merge(target, merge_identity(args)?)? {
        StartedMerge::Ready(prepared) => apply_merge(cli, repo, prepared),
        StartedMerge::Conflicted(draft) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "merge {} stopped at {} conflict(s); use merge --pending before choosing resolutions",
                draft.operation,
                draft.conflicts.len()
            ),
        )),
    }
}

#[cfg(any(unix, windows))]
fn merge_action(cli: &Cli, operation: uuid::Uuid, action: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"operation":operation,"action":action})
        )
    } else {
        writeln!(out, "{action} merge {operation}")
    }
}

#[cfg(any(unix, windows))]
fn merge_identity(args: &MergeArgs) -> io::Result<Option<(ravel::format::Identity, Vec<u8>)>> {
    args.message
        .as_ref()
        .map(|m| {
            Ok((
                identity(args.author_name.as_deref(), args.author_email.as_deref())?,
                m.as_bytes().to_vec(),
            ))
        })
        .transpose()
}

#[cfg(any(unix, windows))]
fn apply_merge(
    cli: &Cli,
    repo: &Repository,
    prepared: ravel::merge::PreparedMerge,
) -> io::Result<()> {
    let kind = match prepared.kind {
        ravel::merge::MergeKind::UpToDate => "up to date",
        ravel::merge::MergeKind::FastForward => "fast-forward",
        ravel::merge::MergeKind::ThreeWay => "merged",
    };
    if let Some(operation) = prepared.operation {
        apply_merge_files(repo, operation)?;
    }
    merge_result(cli, kind, prepared.resulting_commit, prepared.operation)
}

#[cfg(any(unix, windows))]
fn apply_merge_files(repo: &Repository, operation: uuid::Uuid) -> io::Result<()> {
    repo.apply_pending_switch(operation).map_err(|err|io::Error::new(err.kind(),format!(
        "merge {operation}: {err}; inspect with merge --pending or retry with merge --continue")))
}

#[cfg(any(unix, windows))]
fn merge_result(
    cli: &Cli,
    kind: &str,
    commit: ravel::object::ObjectId,
    operation: Option<uuid::Uuid>,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"result":kind,"commit":commit.to_string(),"operation":operation})
        )
    } else {
        writeln!(out, "{kind}: {commit}")
    }
}

fn merge_base(
    cli: &Cli,
    left: &ravel::selector::Revision,
    right: &ravel::selector::Revision,
) -> io::Result<()> {
    let bases = repository_at(cli)?.merge_bases(left, right)?;
    let mut out = io::stdout().lock();
    if cli.json {
        let bases: Vec<_> = bases.iter().map(ToString::to_string).collect();
        writeln!(out, "{}", json!({"schema":1,"bases":bases}))
    } else {
        for id in bases {
            writeln!(out, "{id}")?;
        }
        Ok(())
    }
}

fn log(
    cli: &Cli,
    query: ravel::graph::HistoryQuery<'_>,
    scan_budget: Option<usize>,
) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let (history, page) = if let Some(scan_budget) = scan_budget {
        let page = repo.history_page(query, scan_budget)?;
        (
            page.rows,
            Some((page.anchor, page.examined, page.next_anchor)),
        )
    } else {
        (repo.history(query)?, None)
    };
    let mut out = io::stdout().lock();
    if cli.json {
        let records: Vec<_> = history.iter().map(|(id, c)| {
            let mut row = json!({"id":id.to_string(),"parents": c.parents.iter().map(ToString::to_string).collect::<Vec<_>>(),
                   "message_bytes":c.message,"seconds":c.author.seconds});
            if let Some(label) = c.source_message_encoding() {
                row["source_encoding"] = json!(label);
            }
            row
        }).collect();
        let mut response = json!({"schema":1,"commits":records});
        if let Some((anchor, examined, next)) = page {
            response["page"] = json!({"anchor":anchor.map(|id| id.to_string()),
                "examined":examined,"next_anchor":next.map(|id| id.to_string())});
        }
        writeln!(out, "{response}")
    } else {
        for (id, entry) in history {
            let text = entry.display_message();
            let first = text.lines().next().unwrap_or_default();
            writeln!(out, "{id}  {}", ravel::io::terminal_text(first))?;
        }
        if let Some((_, _, Some(next))) = page {
            writeln!(out, "Continue with --from {next} and the same path filter.")?;
        }
        Ok(())
    }
}

fn merge_json_plan(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    base: &ravel::selector::Revision,
    ours: &ravel::selector::Revision,
    theirs: &ravel::selector::Revision,
    keyed_array: &JsonArrayArgs,
) -> io::Result<()> {
    let rule = json_array_rule(
        keyed_array.array_pointer.as_deref(),
        keyed_array.array_key.as_deref(),
    )?;
    let plan =
        repository_at(cli)?.plan_json_merge_keyed(base, ours, theirs, path, rule.as_ref())?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"plan":plan, "applied":false}))
    } else if let Some(value) = plan.merged {
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&value).map_err(io::Error::other)?
        )
    } else {
        for entry in plan.conflicts {
            writeln!(
                out,
                "{} {}",
                entry.reason,
                serde_json::to_string(&entry.pointer).map_err(io::Error::other)?
            )?;
        }
        Ok(())
    }
}

fn merge_toml_plan(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    base: &ravel::selector::Revision,
    ours: &ravel::selector::Revision,
    theirs: &ravel::selector::Revision,
) -> io::Result<()> {
    use std::io::IsTerminal as _;
    let plan = repository_at(cli)?.plan_toml_merge(base, ours, theirs, path)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"plan":plan, "applied":false}))
    } else if let Some(bytes) = plan.merged {
        if out.is_terminal()
            && bytes
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "merged TOML contains terminal controls; redirect the exact bytes or use --json",
            ));
        }
        out.write_all(bytes.as_bytes())
    } else if let Some(reason) = plan.layout_conflict {
        writeln!(out, "TOML layout conflict: {reason}")
    } else {
        for key in plan.conflicts {
            writeln!(
                out,
                "TOML value conflict at {}",
                serde_json::to_string(&key).map_err(io::Error::other)?
            )?;
        }
        Ok(())
    }
}

fn diff_json(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    from: &ravel::selector::Revision,
    to: &ravel::selector::Revision,
) -> io::Result<()> {
    let report = repository_at(cli)?.diff_json(from, to, path)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"diff":report}))
    } else {
        if report.old_mode != report.new_mode {
            writeln!(out, "Mode {} -> {}", report.old_mode, report.new_mode)?;
        }
        if report.changes.is_empty() {
            writeln!(out, "No JSON value changes.")?;
        }
        for change in report.changes {
            writeln!(
                out,
                "{} {}",
                change.operation,
                serde_json::to_string(&change.pointer).map_err(io::Error::other)?
            )?;
        }
        Ok(())
    }
}

fn diff(
    cli: &Cli,
    staged: bool,
    bounds: Option<(&ravel::selector::Revision, &ravel::selector::Revision)>,
    stat: bool,
    name_only: bool,
    paths: &[ravel::path::RepoPath],
    path_manifest: Option<(&std::path::Path, u64)>,
) -> io::Result<()> {
    use ravel::diff::{Comparison, DiffRow};
    let repo = repository_at(cli)?;
    if name_only {
        let (from, to) = bounds.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "name-only diff requires two committed revisions",
            )
        })?;
        let paths = if let Some((source, bytes)) = path_manifest {
            repo.changed_revision_paths_manifest(from, to, open_literal_manifest(source)?, bytes)?
        } else if paths.is_empty() {
            repo.changed_revision_paths(from, to)?
        } else {
            repo.changed_revision_paths_under(from, to, paths)?
        };
        let mut out = io::stdout().lock();
        if cli.json {
            let paths: Vec<_> = paths.iter().map(|path| path.as_str()).collect();
            return writeln!(
                out,
                "{}",
                json!({"schema":1,"paths":paths,"payload_verified":false})
            );
        }
        for path in paths {
            writeln!(out, "{}", path.as_str().escape_debug())?;
        }
        return Ok(());
    }
    let comparison = match bounds {
        Some((from, to)) => Comparison::Revisions(from, to),
        None if staged => Comparison::Staged,
        None => Comparison::Working,
    };
    let rows = if paths.is_empty() {
        repo.diff(comparison, !stat)?
    } else {
        repo.diff_under(comparison, !stat, paths)?
    };
    let mut out = io::stdout().lock();
    if cli.json {
        #[derive(Serialize)]
        struct Output<'a> {
            schema: u8,
            paths: &'a [DiffRow],
        }
        serde_json::to_writer(
            &mut out,
            &Output {
                schema: 1,
                paths: &rows,
            },
        )
        .map_err(io::Error::other)?;
        return writeln!(out);
    }
    print_diff_rows(&mut out, rows)
}

pub(crate) fn print_diff_rows(
    out: &mut impl Write,
    rows: impl IntoIterator<Item = ravel::diff::DiffRow>,
) -> io::Result<()> {
    use ravel::{
        diff::DiffKind,
        text_diff::{EditKind, TextKind},
    };
    for row in rows {
        let label = match row.kind {
            DiffKind::Add => "A",
            DiffKind::Delete => "D",
            DiffKind::Modify => "M",
            DiffKind::Rename => "R",
            DiffKind::Incompatible => "T",
        };
        if let Some(links) = row.gitlink {
            let version = |pin: Option<ravel::diff::GitlinkVersion>| {
                pin.map_or_else(
                    || String::from("(none)"),
                    |pin| format!("{}:{}", pin.algorithm, pin.commit),
                )
            };
            if let Some(prior) = row.prior_path {
                write!(
                    out,
                    "{label} {} -> {}",
                    prior.escape_debug(),
                    row.path.escape_debug()
                )?;
            } else {
                write!(out, "{label} {}", row.path.escape_debug())?;
            }
            writeln!(
                out,
                "  (Gitlink {} -> {})",
                version(links.before),
                version(links.after)
            )?;
            continue;
        }
        if let Some(prior) = row.prior_path {
            writeln!(
                out,
                "{label} {} -> {}",
                prior.escape_debug(),
                row.path.escape_debug()
            )?;
        } else if let Some(text) = row.text.as_ref() {
            match text.kind {
                TextKind::Text => writeln!(
                    out,
                    "{label} {}  +{} -{}{}",
                    row.path.escape_debug(),
                    text.inserted.unwrap_or(0),
                    text.deleted.unwrap_or(0),
                    if text.edits_omitted {
                        " (lines omitted)"
                    } else {
                        ""
                    }
                )?,
                TextKind::Binary => writeln!(out, "{label} {}  (binary)", row.path.escape_debug())?,
                TextKind::Omitted => writeln!(
                    out,
                    "{label} {}  (text comparison exceeds budget)",
                    row.path.escape_debug()
                )?,
            }
            for edit in &text.edits {
                let sign = match edit.kind {
                    EditKind::Add => '+',
                    EditKind::Remove => '-',
                };
                let bytes = edit.text.strip_suffix('\n').unwrap_or(&edit.text);
                let eol = if bytes.len() == edit.text.len() {
                    " [no final newline]"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "{sign}{} {}{eol}",
                    edit.line,
                    ravel::io::terminal_text(bytes)
                )?;
            }
        } else {
            writeln!(
                out,
                "{label} {}  (incompatible worktree entry)",
                row.path.escape_debug()
            )?;
        }
        if row.old_mode.is_some() && row.new_mode.is_some() && row.old_mode != row.new_mode {
            writeln!(
                out,
                "  mode {} -> {}",
                row.old_mode.unwrap_or(0),
                row.new_mode.unwrap_or(0)
            )?;
        }
    }
    Ok(())
}

fn open_literal_manifest(path: &std::path::Path) -> io::Result<Box<dyn io::BufRead>> {
    if path == std::path::Path::new("-") {
        Ok(Box::new(io::stdin().lock()))
    } else {
        Ok(Box::new(io::BufReader::new(std::fs::File::open(path)?)))
    }
}

fn status(
    cli: &Cli,
    tracked_only: bool,
    show_ignored: bool,
    paths: &[ravel::path::RepoPath],
    paths_from: Option<&std::path::Path>,
    paths_byte_budget: Option<u64>,
) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let status = if let Some(source) = paths_from {
        repo.status_path_manifest(
            open_literal_manifest(source)?,
            paths_byte_budget.unwrap_or(1 << 20),
            !tracked_only,
            show_ignored,
        )?
    } else if !paths.is_empty() {
        if tracked_only {
            repo.tracked_status_under(paths)?
        } else {
            repo.workspace_status_under(paths, show_ignored)?
        }
    } else if show_ignored {
        repo.workspace_status_including_ignored()?
    } else if !tracked_only && !cli.json {
        repo.workspace_status_grouped()?
    } else {
        repo.workspace_status(!tracked_only)?
    };
    let merge = repo.pending_merge()?.map(|draft| {
        let unresolved = draft
            .conflicts
            .iter()
            .filter(|choice| choice.choice.is_none() && choice.custom.is_none())
            .count();
        (draft.operation, draft.conflicts.len(), unresolved)
    });
    let mut out = io::stdout().lock();
    if cli.json {
        let mut response = json!({"schema":1, "paths":status});
        if let Some((operation, conflicts, unresolved)) = merge {
            response["merge"] = json!({
                "operation":operation, "conflicts":conflicts, "unresolved":unresolved
            });
        }
        return writeln!(out, "{response}");
    }
    if let Some((operation, conflicts, unresolved)) = merge {
        writeln!(
            out,
            "merge {operation} in progress: {unresolved} of {conflicts} conflict(s) unresolved; see merge --pending"
        )?;
    }
    if status.is_empty() {
        if merge.is_some() {
            return Ok(());
        }
        let summary = if paths_from.is_some() || !paths.is_empty() {
            if tracked_only {
                "no tracked changes in selected paths"
            } else if show_ignored {
                "no changes or ignored entries in selected paths"
            } else {
                "no changes in selected paths"
            }
        } else if tracked_only {
            "no tracked changes"
        } else {
            "working tree clean"
        };
        writeln!(out, "{summary}")
    } else {
        for row in status {
            use ravel::status::Change;
            let code = |value: Option<Change>| value.map_or(' ', Change::code);
            let (staged, working) = match (row.staged, row.working) {
                (None, Some(Change::Untracked)) => ('?', '?'),
                (None, Some(Change::Ignored)) => ('!', '!'),
                (staged, working) => (code(staged), code(working)),
            };
            // Paths retain explicit quoting of controls and whitespace; the
            // first two columns are staged and working state respectively.
            writeln!(out, "{staged}{working} {}", row.path.escape_debug())?;
        }
        Ok(())
    }
}

fn rm(cli: &Cli, cached: bool, paths: Vec<ravel::path::RepoPath>) -> io::Result<()> {
    let repo = repository_at(cli)?;
    if !cached {
        #[cfg(any(unix, windows))]
        {
            let (operation, paths) = repo.remove_clean_worktree_files(paths)?;
            return worktree_rm_result(cli, operation, &paths);
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = paths;
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "writable removal is not qualified on this system; use --cached",
            ));
        }
    }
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

fn worktree_rm_result(
    cli: &Cli,
    operation: uuid::Uuid,
    paths: &[ravel::path::RepoPath],
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"operation":operation,"worktree":true,
            "removed":paths.iter().map(ravel::path::RepoPath::as_str).collect::<Vec<_>>()})
        )
    } else {
        for path in paths {
            writeln!(out, "removed and staged {}", path.as_str())?;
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

fn parse_branch_source(value: &str) -> io::Result<ravel::selector::Revision> {
    // Historically a bare value here was always a branch, even if all
    // 64 characters are hex. Commit selectors are explicit in this command.
    match value.parse::<ravel::refs::BranchName>() {
        Ok(name) => Ok(ravel::selector::Revision::Branch(name)),
        Err(_) => value.parse(),
    }
}

fn branch(
    cli: &Cli,
    name: Option<&ravel::refs::BranchName>,
    from: Option<&ravel::selector::Revision>,
    object_budget: Option<usize>,
    limit: Option<u16>,
    after: Option<&ravel::refs::BranchName>,
) -> io::Result<()> {
    use ravel::refs::RefUpdate;
    let repo = repository_at(cli)?;
    let mut out = io::stdout().lock();
    if let Some(name) = name {
        use ravel::selector::Revision;
        let default = repo.current_branch()?;
        let branch_tip = |source| {
            repo.read_branch(source)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "source branch has no commits")
            })
        };
        let id = match from {
            None | Some(Revision::Current) => branch_tip(&default)?,
            Some(Revision::Branch(source)) => branch_tip(source)?,
            Some(revision) => repo.inspect_revision(revision)?.id,
        };
        if repo.compare_and_set_branch_with_object_budget(name, None, id, object_budget)?
            != RefUpdate::Applied
        {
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
        let (current, unborn, rows, current_tip, next_after) = if let Some(limit) = limit {
            let page = repo.branch_page(after, limit)?;
            (
                page.current,
                page.current_tip.is_none(),
                page.branches,
                page.current_tip,
                page.next_after,
            )
        } else {
            let current = repo.current_branch()?;
            let branches = repo.branches()?;
            let unborn = !branches.iter().any(|(name, _)| name == &current);
            (current, unborn, branches, None, None)
        };
        if cli.json {
            let rows: Vec<_> = rows
                .iter()
                .map(|(name, id)| json!({"name":name.as_str(),"tip":id.to_string()}))
                .collect();
            let mut report = json!({"schema":1,"current":current.as_str(),"branches":rows});
            if limit.is_some() {
                report["next_after"] =
                    json!(next_after.as_ref().map(ravel::refs::BranchName::as_str));
                report["current_tip"] = json!(current_tip.map(|id| id.to_string()));
            }
            writeln!(out, "{report}")
        } else {
            if unborn {
                writeln!(out, "* {} (unborn)", current.as_str())?;
            }
            for (name, id) in rows {
                writeln!(
                    out,
                    "{} {} {id}",
                    if name == current { '*' } else { ' ' },
                    name.as_str()
                )?;
            }
            if let (Some(limit), Some(next)) = (limit, next_after) {
                writeln!(
                    out,
                    "Next page: branch --limit {limit} --after={}",
                    next.as_str()
                )?;
            }
            Ok(())
        }
    }
}

fn rename_branch(
    cli: &Cli,
    old: &ravel::refs::BranchName,
    new: &ravel::refs::BranchName,
    expect: ravel::object::ObjectId,
) -> io::Result<()> {
    let result = repository_at(cli)?.rename_branch(old, new, expect)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"before":old.as_str(),"after":new.as_str(),
            "tip":result.commit.to_string(),"operation":result.operation,
            "active_renamed":result.active_renamed,"default_renamed":result.default_renamed})
        )
    } else {
        writeln!(
            out,
            "Renamed {} to {} at {}.",
            old.as_str(),
            new.as_str(),
            result.commit
        )
    }
}

fn restore(
    cli: &Cli,
    path: &ravel::path::RepoPath,
    from: Option<&ravel::refs::BranchName>,
    revision: Option<&ravel::selector::Revision>,
    from_index: bool,
) -> io::Result<()> {
    use ravel::restore::RestoreFileSource;
    let repo = repository_at(cli)?;
    let id = if from_index {
        repo.restore_missing_from(RestoreFileSource::Index, path)?
    } else if let Some(revision) = revision {
        repo.restore_missing_from(RestoreFileSource::Revision(revision), path)?
    } else if let Some(branch) = from {
        repo.restore_missing(branch, path)?
    } else {
        repo.restore_missing(&repo.current_branch()?, path)?
    };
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

fn switch(cli: &Cli, args: &SwitchArgs) -> io::Result<()> {
    let repo = repository_at(cli)?;
    let pending = repo.pending_switch()?;
    if args.pending {
        let value = pending.as_ref().map(|op| {
            let mut report = json!({
                "operation":op.operation,
                "phase":if op.applying { "applying" } else { "prepared" },
                "source":op.plan.origin.as_str(),
                "destination":op.plan.destination.as_str(),
                "paths":op.plan.changes.len(),
            });
            if op.plan.stages_worktree_removal() {
                report["kind"] = json!("staged_worktree_removal");
            }
            report
        });
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"pending":value}))
        } else if let Some(op) = pending {
            let phase = if op.applying { "applying" } else { "prepared" };
            if op.plan.stages_worktree_removal() {
                return writeln!(
                    out,
                    "{} {phase}: staged worktree removal ({} path(s))",
                    op.operation,
                    op.plan.changes.len()
                );
            }
            writeln!(
                out,
                "{} {phase}: {} -> {} ({} path(s))",
                op.operation,
                op.plan.origin.as_str(),
                op.plan.destination.as_str(),
                op.plan.changes.len()
            )
        } else {
            writeln!(out, "no pending switch")
        };
    }
    if let Some(operation) = args.cleanup {
        return clean_switch(cli, &repo, operation);
    }
    if args.resume || args.abort_prepared {
        let Some(pending) = pending else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no pending switch"));
        };
        if pending.plan.reversal_kind().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "this is an operation reversal; use op resume",
            ));
        }
        if pending.plan.advances_branch() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "this is a merge; use merge --continue or merge --abort",
            ));
        }
        if args.abort_prepared {
            if !repo.cancel_prepared_switch(pending.operation)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "cannot abort once file application begins; use switch --resume",
                ));
            }
            return switch_action(cli, pending.operation, "cancelled");
        }
        apply_switch(&repo, pending.operation)?;
        if pending.plan.stages_worktree_removal() {
            let paths: Vec<_> = pending
                .plan
                .changes
                .iter()
                .map(|(path, _)| path.clone())
                .collect();
            return worktree_rm_result(cli, pending.operation, &paths);
        }

        return switch_result(
            cli,
            &pending.plan.destination,
            true,
            Some(pending.operation),
        );
    }
    if let Some(pending) = pending {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "switch {} is pending; use switch --pending or switch --resume",
                pending.operation
            ),
        ));
    }
    let name = args
        .branch
        .as_ref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing branch"))?;
    match repo.switch_identical(name) {
        Ok(changed) => switch_result(cli, name, changed, None),
        #[cfg(any(unix, windows))]
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
            let operation = repo.record_switch_intent(name)?;
            apply_switch(&repo, operation)?;
            switch_result(cli, name, true, Some(operation))
        }
        Err(err) => Err(err),
    }
}

#[cfg(any(unix, windows))]
fn apply_switch(repo: &Repository, operation: uuid::Uuid) -> io::Result<()> {
    repo.apply_pending_switch(operation).map_err(|err| io::Error::new(
        err.kind(),
        format!("switch {operation}: {err}; inspect with switch --pending or retry with switch --resume"),
    ))
}

#[cfg(not(any(unix, windows)))]
fn apply_switch(_: &Repository, _: uuid::Uuid) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "divergent switches are not supported on this platform",
    ))
}

#[cfg(any(unix, windows))]
fn clean_switch(cli: &Cli, repo: &Repository, operation: uuid::Uuid) -> io::Result<()> {
    repo.cleanup_completed_switch(operation)?;
    switch_action(cli, operation, "cleaned up")
}

#[cfg(not(any(unix, windows)))]
fn clean_switch(_: &Cli, _: &Repository, _: uuid::Uuid) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "switch cleanup is not supported on this platform",
    ))
}

fn switch_action(cli: &Cli, operation: uuid::Uuid, action: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"operation":operation,"action":action})
        )
    } else {
        writeln!(out, "{action} switch {operation}")
    }
}

fn switch_result(
    cli: &Cli,
    branch: &ravel::refs::BranchName,
    changed: bool,
    operation: Option<uuid::Uuid>,
) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"branch":branch.as_str(),"changed":changed,"operation":operation})
        )
    } else if changed {
        writeln!(out, "switched to {}", branch.as_str())
    } else {
        writeln!(out, "already on {}", branch.as_str())
    }
}

fn query_history(cli: &Cli, expression: &str, limit: usize) -> io::Result<()> {
    let result = repository_at(cli)?.query_history(expression, limit)?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{}", serde_json::json!({"schema":1,"query":result}))
    } else {
        for row in &result.commits {
            writeln!(out, "{}  {}", row.id, row.subject.escape_debug())?;
        }
        if result.commits.len() < result.total {
            writeln!(
                out,
                "Showing {} of {} matching commits",
                result.commits.len(),
                result.total
            )?;
        }
        Ok(())
    }
}
