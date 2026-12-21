//! Local-only Git exchange through Gitoxide. The default adapter does not
//! execute Git. Explicit oversized Blob imports stream raw content through a
//! trusted local Git executable; no hooks, filters, checkout or network fetch.
use crate::{
    format::{
        Commit, GIT_WITNESS_LIMIT, GitCommitHeader, GitCommitWitness, GitTagSignature, Identity,
        Kind, MetadataObject, Mode, Tag, TreeEntry, decode_git_merge_tag, git_tag_signature_offset,
    },
    object::ObjectId,
    operations::{Event, OperationKind, record},
    path::RepoPath,
    refs::BranchName,
    repository::{Repository, database, sql_error},
    selector::Revision,
    tags::TagName,
};
use gix::{
    ObjectId as GitId,
    objs::{self, Kind as GitKind, WriteTo, tree::EntryKind},
};
use rusqlite::{TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod borrowed;
mod bridge;
mod bridge_push;
pub use borrowed::{
    BorrowedGitImport, BorrowedGitSelection, import_borrowed_commit, import_borrowed_from_donors,
    import_borrowed_selection,
};
mod direct_pin;
pub use direct_pin::{GitImportOptions, import_exact_commit};
pub type GitPinImport = GitImportOptions;
mod inspect;
mod ref_set;
pub use ref_set::{RefSet, capture_ref_set, capture_ref_set_with_reftable, import_pinned_ref_set};
mod local_bundle;
pub use local_bundle::{
    GitBundleBase, GitBundleImport, GitBundleRefSetImport, import_local_bundle,
    import_local_bundle_chain, import_local_bundle_ref_set,
};
mod large_stream;
mod pack_delta;
mod packed_export;
mod ref_output;
pub use bridge::{
    GitBridgeBoundary, GitBridgeFetch, GitBridgeFetchOptions, GitBridgeRequest, fetch_bridge,
    fetch_bridge_with_boundary, fetch_bridge_with_options,
};
pub use bridge_push::{
    GitBridgePush, GitBridgePushOptions, GitBridgePushRequest, push_bridge,
    push_bridge_with_large_blob_budget, push_bridge_with_options,
};
pub use inspect::{
    GitBlockerCensus, GitBlockerCount, GitInspection, GitInspectionResult, GitSourceBlocker,
    InspectedGitRef, LargeBlobHeaders, inspect_migration_metadata, inspect_source,
    inspect_source_blockers,
};

const MAX_OBJECT_BYTES: u64 = 64 << 20;
const DEFAULT_STREAMED_GIT_BLOBS: u64 = 512 << 20;
const MAX_OBJECTS: usize = 1_000_000;
const MAX_REFS: usize = 10_000;

fn ref_budget(value: Option<usize>) -> io::Result<usize> {
    let limit = value.unwrap_or(MAX_REFS);
    if (1..=MAX_OBJECTS).contains(&limit) {
        Ok(limit)
    } else {
        Err(invalid("Git ref budget must be within 1..=1,000,000"))
    }
}
const EXPORT_INCOMPLETE: &str = "RAVEL-EXPORT-INCOMPLETE";

#[derive(Clone, Copy)]
struct ImportLimits {
    refs: usize,
    objects: usize,
    total_bytes: Option<u64>,
    large_blob_budget: Option<u64>,
    stream_direct_blobs: bool,
    preserve_signed: bool,
    checkout_safe_links: bool,
    preserve_gitlinks: bool,
    preserve_object_tags: bool,
    preserve_encoding: bool,
    preserve_device_names: bool,
    preserve_case_aliases: bool,
    compact_blobs: bool,
    reuse_verified_blobs: bool,
    group_metadata: bool,
    adaptive_storage: bool,
    progress: Option<fn(GitMigrationProgress)>,
}
const NORMAL_IMPORT: ImportLimits = ImportLimits {
    refs: MAX_REFS,
    objects: MAX_OBJECTS,
    total_bytes: None,
    large_blob_budget: None,
    stream_direct_blobs: false,
    preserve_signed: false,
    checkout_safe_links: false,
    preserve_gitlinks: false,
    preserve_object_tags: false,
    preserve_encoding: false,
    preserve_device_names: false,
    preserve_case_aliases: false,
    compact_blobs: false,
    reuse_verified_blobs: false,
    group_metadata: false,
    adaptive_storage: false,
    progress: None,
};
const DISPOSABLE_CHECK: ImportLimits = ImportLimits {
    refs: MAX_REFS,
    objects: 65_536,
    total_bytes: Some(512 << 20),
    large_blob_budget: None,
    stream_direct_blobs: false,
    preserve_signed: false,
    checkout_safe_links: false,
    preserve_gitlinks: false,
    preserve_object_tags: false,
    preserve_encoding: false,
    preserve_device_names: false,
    preserve_case_aliases: false,
    compact_blobs: false,
    reuse_verified_blobs: false,
    group_metadata: false,
    adaptive_storage: false,
    progress: None,
};

/// Observable milestones for local Git exchange. No progress is an admission
/// or publication receipt; CLI publication is reported only after success.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitMigrationPhase {
    Translating,
    SealingStorage,
    VerifyingNativeGraph,
    MaterializingCheckout,
    Published,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct GitMigrationProgress {
    pub phase: GitMigrationPhase,
    pub mapped_objects: usize,
}

impl ImportLimits {
    fn observe(self, phase: GitMigrationPhase, mapped_objects: usize) {
        if let Some(report) = self.progress {
            report(GitMigrationProgress {
                phase,
                mapped_objects,
            });
        }
    }
}

/// Supported local Git repository object-name formats. Native IDs are independent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GitAlgorithm {
    #[default]
    Sha1,
    Sha256,
}
impl GitAlgorithm {
    pub(crate) fn from_hash(kind: gix::hash::Kind) -> io::Result<Self> {
        match kind {
            gix::hash::Kind::Sha1 => Ok(Self::Sha1),
            gix::hash::Kind::Sha256 => Ok(Self::Sha256),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported Git object format",
            )),
        }
    }

    fn hash(self) -> gix::hash::Kind {
        match self {
            Self::Sha1 => gix::hash::Kind::Sha1,
            Self::Sha256 => gix::hash::Kind::Sha256,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    fn map_table(self) -> &'static str {
        match self {
            Self::Sha1 => "git_map_v1",
            Self::Sha256 => "git_map_sha256_v1",
        }
    }
}

impl std::str::FromStr for GitAlgorithm {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "sha1" => Ok(Self::Sha1),
            "sha256" => Ok(Self::Sha256),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Git format must be sha1 or sha256",
            )),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GitImport {
    pub algorithm: &'static str,
    pub head: String,
    pub branches: usize,
    pub tags: usize,
    pub mapped_objects: usize,
    pub ignored_refs: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub excluded_local_refs: usize,
    pub worktree_materialized: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub preserved_signed_commits: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub preserved_signed_tags: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub preserved_encoded_commits: usize,
    pub preserved_merge_tags: usize,
    pub preserved_device_names: usize,
    /// Additional case-equivalent entries across distinct imported Trees.
    #[serde(skip_serializing_if = "is_zero")]
    pub preserved_case_aliases: usize,
    pub compact_packs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grouped_metadata: Option<crate::pool::GroupedMetadataStorage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_groups: Option<usize>,
    #[serde(skip_serializing_if = "is_zero")]
    pub locally_recovered_objects: usize,
}

#[derive(Debug, Serialize)]
pub struct GitCheck {
    pub selection: GitImport,
    pub exact_ref_roundtrip: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact_input_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borrowed_primary_copy_bytes: Option<u64>,
    pub verified_native_objects: crate::verify::VerifiedObjects,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHistoryRelation {
    Equal,
    NativeAhead,
    GitAhead,
    Diverged,
    Unrelated,
}

impl GitHistoryRelation {
    pub fn description(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::NativeAhead => "native is ahead",
            Self::GitAhead => "Git is ahead",
            Self::Diverged => "diverged",
            Self::Unrelated => "no shared history",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GitComparison {
    pub relation: GitHistoryRelation,
    pub git_branch: String,
    pub git_tip: String,
    pub translated_git_tip: String,
    pub native_tip: String,
    pub native_only: usize,
    pub git_only: usize,
    pub merge_bases: Vec<String>,
}

fn is_zero(total: &usize) -> bool {
    *total == 0
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SourceRefs {
    algorithm: GitAlgorithm,
    head: BranchName,
    branch: BTreeMap<String, GitId>,
    tag: BTreeMap<String, GitId>,
    ignored: usize,
}

#[derive(Clone, Copy)]
struct Imported {
    id: ObjectId,
    kind: Kind,
}

pub fn import(source: &Path, into: &Path) -> io::Result<GitImport> {
    Ok(import_selection(source, into, None, NORMAL_IMPORT)?.0)
}

pub fn import_branch(source: &Path, into: &Path, branch: &BranchName) -> io::Result<GitImport> {
    Ok(import_selection(source, into, Some(branch), NORMAL_IMPORT)?.0)
}

/// Import exactly the selected Git refs and build their active native worktree
/// in the same private destination before publishing it.
pub fn import_checkout(
    source: &Path,
    into: &Path,
    branch: Option<&BranchName>,
) -> io::Result<GitImport> {
    crate::bundle::restore_new(
        into,
        |target| Ok(import_selection_with(source, target, branch, NORMAL_IMPORT, true, || {})?.0),
        || {},
    )
}

/// Explicit same-format Git archive compatibility. Opaque signature
/// bytes are not trusted or evaluated by Ravel.
pub fn import_preserving_signatures(
    source: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    checkout: bool,
) -> io::Result<GitImport> {
    let limits = ImportLimits {
        preserve_signed: true,
        ..NORMAL_IMPORT
    };
    if checkout {
        crate::bundle::restore_new(
            into,
            |target| Ok(import_selection_with(source, target, branch, limits, true, || {})?.0),
            || {},
        )
    } else {
        Ok(import_selection(source, into, branch, limits)?.0)
    }
}

/// Admit explicit Git metadata extensions without relaxing unselected ones.
pub fn import_preserving_metadata(
    source: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let limits = options.limits()?;
    let git = open_local(source)?;
    crate::bundle::restore_new(
        into,
        |target| {
            Ok(import_preopened(
                git,
                target,
                branch,
                ImportSettings {
                    limits,
                    checkout: options.checkout,
                    precreated: true,
                    partial_bodies: None,
                },
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}

pub use import_preserving_metadata as import_preserving_object_tags;

/// Stream oversized Git Blobs using the trusted local Git executable.
/// Keep the destination private until every exact object and ref verifies.
pub fn import_with_large_blob_budget(
    source: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    checkout: bool,
    preserve_signed: bool,
    bytes: u64,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let limits = ImportLimits {
        large_blob_budget: Some(bytes),
        preserve_signed,
        ..NORMAL_IMPORT
    };
    let git = open_local(source)?;
    crate::bundle::restore_new(
        into,
        |target| {
            Ok(import_preopened(
                git,
                target,
                branch,
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                    partial_bodies: None,
                },
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}

mod gitlink_batch;
pub use gitlink_batch::{
    GitlinkBatch, GitlinkBatchRequest, GitlinkBatchRow, GitmodulesReceipt, apply_gitlink_batch,
    gitmodules_blob,
};
mod gitlinks;
pub use gitlinks::{
    GitlinkPin, GitlinkUpdate, GitlinkUpdateRequest, gitlink_pins, import_preserving_gitlinks,
    repin_gitlink,
};
pub(crate) use gitlinks::{
    decode_gitlink_bytes, read_gitlink, read_pool_gitlink, translate_bound_tree,
    verify_gitlink_blob,
};
mod linked;
mod partial;
mod reftable;
mod shallow;
pub use linked::{
    import_detached_linked_worktree, import_linked_worktree, import_reftable_linked_worktree,
};
pub use partial::{
    GitPartialOptions, import_local_partial, import_local_partial_with_donors,
    import_pinned_ref_set_with_donors,
};
pub use reftable::import_reftable;
pub use shallow::import_shallow_from_donor;

fn select_refs(
    mut refs: SourceRefs,
    selected: Option<&BranchName>,
) -> io::Result<(SourceRefs, usize)> {
    let Some(selected) = selected else {
        return Ok((refs, 0));
    };
    let tip = refs.branch.get(selected.as_str()).copied().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "selected local Git branch does not exist",
        )
    })?;
    let excluded = refs.branch.len() + refs.tag.len() - 1;
    refs.head = selected.clone();
    refs.branch = BTreeMap::from([(selected.as_str().to_owned(), tip)]);
    refs.tag.clear();
    Ok((refs, excluded))
}

fn import_selection(
    source: &Path,
    into: &Path,
    selected: Option<&BranchName>,
    limits: ImportLimits,
) -> io::Result<(GitImport, SourceRefs)> {
    import_selection_with(source, into, selected, limits, false, || {})
}

fn import_selection_with(
    source: &Path,
    into: &Path,
    selected: Option<&BranchName>,
    limits: ImportLimits,
    checkout: bool,
    before_ready: impl FnOnce(),
) -> io::Result<(GitImport, SourceRefs)> {
    import_preopened(
        open_local(source)?,
        into,
        selected,
        ImportSettings {
            limits,
            checkout,
            precreated: checkout,
            partial_bodies: None,
        },
        || Ok(()),
        before_ready,
    )
}

#[derive(Clone, Copy)]
struct PartialBodies<'a> {
    donors: &'a [gix::Repository],
}

struct ImportSettings<'a> {
    limits: ImportLimits,
    checkout: bool,
    precreated: bool,
    partial_bodies: Option<PartialBodies<'a>>,
}

fn import_preopened(
    source: gix::Repository,
    into: &Path,
    selected: Option<&BranchName>,
    settings: ImportSettings<'_>,
    verify_context: impl FnOnce() -> io::Result<()>,
    before_ready: impl FnOnce(),
) -> io::Result<(GitImport, SourceRefs)> {
    let budget = settings.limits.refs;
    import_resolved(
        source,
        into,
        settings,
        |source| read_selected_source_refs_with_budget(source, selected, budget),
        verify_context,
        before_ready,
    )
}

fn import_resolved(
    mut source: gix::Repository,
    into: &Path,
    settings: ImportSettings<'_>,
    read_selection: impl Fn(&gix::Repository) -> io::Result<(SourceRefs, usize)>,
    verify_context: impl FnOnce() -> io::Result<()>,
    before_ready: impl FnOnce(),
) -> io::Result<(GitImport, SourceRefs)> {
    let ImportSettings {
        mut limits,
        checkout,
        precreated,
        partial_bodies,
    } = settings;
    // Fresh exact migrations retain immutable spelling. In-place
    // bridge intake and direct bound donor projections keep their
    // prior stricter reader policy.
    limits.preserve_case_aliases = true;
    source.object_cache_size(8 << 20);
    let (refs, excluded) = read_selection(&source)?;
    limits.observe(GitMigrationPhase::Translating, 0);
    // Git translation may leave isolated verified objects on failure, but
    // the destination itself never becomes ready before its exact ref set.
    if !precreated {
        fs::create_dir(into).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", into.display()))
        })?;
    }
    let mut mapped_objects = 0;
    let mut preserved_signed_commits = 0;
    let mut preserved_signed_tags = 0;
    let mut preserved_encoded_commits = 0;
    let mut preserved_merge_tags = 0;
    let mut preserved_device_names = 0;
    let mut preserved_case_aliases = 0;
    let mut compact_packs = 0;
    let mut grouped_metadata = None;
    let mut metadata_groups = None;
    let mut locally_recovered_objects = 0;
    Repository::initialize_git_import(into, |local| {
        let mut ingest = limits
            .compact_blobs
            .then(|| crate::blob_pack::CompactIngest::new(local.pool()))
            .transpose()?;
        let mut metadata_ingest = limits
            .group_metadata
            .then(|| crate::pool::MetadataIngest::new(local.pool()))
            .transpose()?;
        let map = local.pool().populate_provisional(|pool| {
            let mut reader = ImportReader {
                git: &source,
                pool,
                blob_ingest: &mut ingest,
                metadata_ingest: &mut metadata_ingest,
                adaptive_pool: limits.adaptive_storage.then_some(local.pool()),
                partial_bodies,
                locally_recovered_objects: 0,
                map: HashMap::new(),
                limits,
                bytes: 0,
                large_bytes_left: limits.large_blob_budget.or_else(|| {
                    limits
                        .stream_direct_blobs
                        .then_some(DEFAULT_STREAMED_GIT_BLOBS)
                }),
                preserved_signed_commits: 0,
                preserved_signed_tags: 0,
                preserved_encoded_commits: 0,
                preserved_merge_tags: 0,
                preserved_device_names: 0,
                preserved_case_aliases: 0,
            };
            for &commit in refs.branch.values() {
                reader.translate(commit, GitKind::Commit)?;
            }
            for (name, &tag) in &refs.tag {
                let kind = reader.object_source(tag)?.1.kind();
                if !matches!(kind, GitKind::Commit | GitKind::Tag) {
                    return Err(invalid("tag target is not a commit or annotation"));
                }
                let native = reader.translate(tag, kind)?;
                if kind == GitKind::Tag {
                    match local.pool().get_metadata(native.id, Kind::Tag)? {
                        MetadataObject::Tag(value) if value.name == name.as_bytes() => (),
                        _ => return Err(invalid("tag ref name differs from its annotation")),
                    }
                }
            }
            preserved_signed_commits = reader.preserved_signed_commits;
            preserved_signed_tags = reader.preserved_signed_tags;
            preserved_encoded_commits = reader.preserved_encoded_commits;
            preserved_merge_tags = reader.preserved_merge_tags;
            preserved_device_names = reader.preserved_device_names;
            preserved_case_aliases = reader.preserved_case_aliases;
            locally_recovered_objects = reader.locally_recovered_objects;
            Ok(reader.map)
        })?;
        limits.observe(GitMigrationPhase::SealingStorage, map.len());
        if let Some(ingest) = ingest {
            local.require_pending_git_import()?;
            compact_packs = ingest.install(local.pool())?;
            crate::bundle::restore_cut("git-compact-before-fence");
        }
        let metadata_layout = if let Some(ingest) = metadata_ingest {
            local.require_pending_git_import()?;
            let layout = ingest.install(local.pool())?;
            crate::bundle::restore_cut("git-grouped-before-fence");
            layout
        } else {
            None
        };
        if let Some(layout) = &metadata_layout {
            grouped_metadata = Some(layout.summary());
            metadata_groups = Some(layout.group_count()).filter(|&n| n > 1);
        }
        if compact_packs != 0 || metadata_layout.is_some() {
            crate::bundle::fence_reader_with_layout(local, metadata_layout.as_ref())?;
        }
        if read_selection(&source)?.0 != refs {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Git refs changed during import; no refs were installed",
            ));
        }
        limits.observe(GitMigrationPhase::VerifyingNativeGraph, map.len());
        publish_fresh_import(local, &refs, &map, limits.objects)?;
        if checkout {
            limits.observe(GitMigrationPhase::MaterializingCheckout, map.len());
            let head = map[&refs.branch[refs.head.as_str()]].id;
            local.materialize_pending_import(head, limits.checkout_safe_links)?;
        }
        mapped_objects = map.len();
        verify_context()?;
        before_ready();
        Ok(())
    })?;
    let report = GitImport {
        algorithm: refs.algorithm.name(),
        head: refs.head.as_str().to_owned(),
        branches: refs.branch.len(),
        tags: refs.tag.len(),
        mapped_objects,
        ignored_refs: refs.ignored,
        excluded_local_refs: excluded,
        worktree_materialized: checkout,
        preserved_signed_commits,
        preserved_signed_tags,
        preserved_encoded_commits,
        preserved_merge_tags,
        preserved_device_names,
        preserved_case_aliases,
        compact_packs,
        grouped_metadata,
        metadata_groups,
        locally_recovered_objects,
    };
    Ok((report, refs))
}

#[derive(Default)]
pub struct GitCheckOptions {
    pub preserve_signed: bool,
    pub preserve_gitlinks: bool,
    pub preserve_object_tags: bool,
    pub preserve_encoding: bool,
    pub preserve_device_names: bool,
    pub packed: bool,
    pub decoded_byte_budget: Option<u64>,
    pub object_budget: Option<usize>,
    pub ref_budget: Option<usize>,
    pub large_blob_budget: Option<u64>,
    /// Stream oversized Blobs from loose objects and supported self-contained packs.
    pub stream_direct_blobs: bool,
}

/// A bound local input for a disposable round trip. Explicit donors may
/// fill missing objects, never change the selected branch and tag roots.
#[derive(Default)]
pub enum GitCheckInput<'a> {
    #[default]
    Files,
    Reftable,
    Commit(&'a str),
    Borrowed {
        selection: BorrowedGitSelection<'a>,
        donors: &'a [&'a Path],
        primary_copy_budget: u64,
    },
    Linked {
        common: &'a Path,
        commit: Option<&'a str>,
    },
    LinkedReftable {
        common: &'a Path,
        commit: Option<&'a str>,
    },
    Offline {
        reftable: bool,
        donors: &'a [&'a Path],
    },
    Pinned {
        manifest: &'a Path,
        donors: &'a [&'a Path],
    },
}

/// Run a disposable exact migration test with explicit typed and byte
/// admission. A packed check never needs to spill every Blob as loose data.
pub fn check_with_options(
    source: &Path,
    branch: Option<&BranchName>,
    scratch: Option<&Path>,
    options: GitCheckOptions,
) -> io::Result<GitCheck> {
    check_input(source, branch, scratch, options, GitCheckInput::Files)
}

pub fn check_input(
    source: &Path,
    branch: Option<&BranchName>,
    scratch: Option<&Path>,
    options: GitCheckOptions,
    input: GitCheckInput<'_>,
) -> io::Result<GitCheck> {
    if options.packed || options.large_blob_budget.is_some() {
        large_stream::supported_platform()?;
    }
    if options.decoded_byte_budget == Some(0) {
        return Err(invalid("decoded Git check byte budget must be positive"));
    }
    let limits = ImportLimits {
        refs: ref_budget(options.ref_budget)?,
        objects: crate::verify::graph_budget(
            options.object_budget.or(Some(DISPOSABLE_CHECK.objects)),
        )?,
        total_bytes: options.decoded_byte_budget.or(DISPOSABLE_CHECK.total_bytes),
        large_blob_budget: options.large_blob_budget,
        stream_direct_blobs: options.stream_direct_blobs,
        preserve_signed: options.preserve_signed,
        preserve_gitlinks: options.preserve_gitlinks,
        preserve_object_tags: options.preserve_object_tags,
        preserve_encoding: options.preserve_encoding,
        preserve_device_names: options.preserve_device_names,
        compact_blobs: options.packed,
        group_metadata: options.packed,
        ..DISPOSABLE_CHECK
    };
    if branch.is_some()
        && matches!(
            input,
            GitCheckInput::Pinned { .. }
                | GitCheckInput::Commit(_)
                | GitCheckInput::Borrowed { .. }
                | GitCheckInput::Linked {
                    commit: Some(_),
                    ..
                }
                | GitCheckInput::LinkedReftable {
                    commit: Some(_),
                    ..
                }
        )
    {
        return Err(invalid(
            "Git check cannot combine a branch selection with a pinned ref set or exact detached Commit",
        ));
    }
    let exact_input_commit = match &input {
        GitCheckInput::Commit(commit)
        | GitCheckInput::Borrowed {
            selection: BorrowedGitSelection::Commit(commit),
            ..
        }
        | GitCheckInput::Linked {
            commit: Some(commit),
            ..
        }
        | GitCheckInput::LinkedReftable {
            commit: Some(commit),
            ..
        } => Some(
            GitId::from_hex(commit.as_bytes())
                .map_err(git_err)?
                .to_string(),
        ),
        _ => None,
    };
    let mut copied = None;
    let mut proof = check_limited_via(scratch, limits, |into| match input {
        GitCheckInput::Files => import_selection(source, into, branch, limits),
        GitCheckInput::Commit(commit) => direct_pin::import_pinned_with_limits(
            open_local(source)?,
            into,
            GitId::from_hex(commit.as_bytes()).map_err(git_err)?,
            limits,
            false,
            || Ok(()),
        ),
        GitCheckInput::Borrowed {
            selection,
            donors,
            primary_copy_budget,
        } => {
            let (imported, selected) = borrowed::import_borrowed_with_limits(
                source,
                donors,
                into,
                selection,
                primary_copy_budget,
                limits,
                false,
            )?;
            copied = Some(imported.primary_bytes);
            Ok((imported.translated, selected))
        }
        GitCheckInput::Linked {
            common,
            commit: Some(commit),
        } => linked::import_detached_with_limits(source, common, into, commit, limits, false),
        GitCheckInput::Linked {
            common,
            commit: None,
        } => linked::import_linked_with_limits(source, common, into, branch, limits, false),
        GitCheckInput::LinkedReftable { common, commit } => {
            linked::import_reftable_linked_with_limits(
                source, common, into, branch, commit, limits, false,
            )
        }
        GitCheckInput::Reftable => reftable::import_reftable_with(
            source,
            open_local(source)?,
            into,
            branch,
            ImportSettings {
                limits,
                checkout: false,
                precreated: true,
                partial_bodies: None,
            },
            || Ok(()),
        ),
        GitCheckInput::Offline { reftable, donors } => partial::import_local_partial_roots(
            source,
            into,
            partial::PartialRoots::Advertised { branch, reftable },
            limits,
            false,
            donors,
        ),
        GitCheckInput::Pinned { manifest, donors } => partial::import_local_partial_roots(
            source,
            into,
            partial::PartialRoots::Pinned(manifest),
            limits,
            false,
            donors,
        ),
    })?;
    proof.exact_input_commit = exact_input_commit;
    proof.borrowed_primary_copy_bytes = copied;
    Ok(proof)
}

/// Perform real import, native verification and reverse export without retaining a destination.
pub fn check_roundtrip(
    source: &Path,
    branch: Option<&BranchName>,
    scratch: Option<&Path>,
) -> io::Result<GitCheck> {
    check_limited(source, branch, scratch, DISPOSABLE_CHECK)
}

pub fn check_preserving_signatures(
    source: &Path,
    branch: Option<&BranchName>,
    scratch: Option<&Path>,
) -> io::Result<GitCheck> {
    check_limited(
        source,
        branch,
        scratch,
        ImportLimits {
            preserve_signed: true,
            ..DISPOSABLE_CHECK
        },
    )
}

/// Compare immutable ancestry only. A selected Git migration is translated
/// under disposable limits; it never writes the native pool or either ref.
pub fn compare_branch(
    native: &Repository,
    against: &Revision,
    source: &Path,
    branch: &BranchName,
    scratch: Option<&Path>,
) -> io::Result<GitComparison> {
    let native_tip = native.inspect_revision(against)?.id;
    let temp = match scratch {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let restored = temp.path().join("native");
    let (_, refs) = import_selection(source, &restored, Some(branch), DISPOSABLE_CHECK)?;
    let imported = Repository::open(&restored)?;
    let translated = imported
        .read_branch(branch)?
        .ok_or_else(|| invalid("comparison Git branch was not translated"))?;
    let git_tip = refs
        .branch
        .get(branch.as_str())
        .ok_or_else(|| invalid("comparison Git branch was not selected"))?;
    let comparison =
        crate::graph::compare_independent_histories(native, native_tip, &imported, translated)?;
    let relation = match (comparison.left_only, comparison.right_only) {
        (0, 0) => GitHistoryRelation::Equal,
        (_, 0) => GitHistoryRelation::NativeAhead,
        (0, _) => GitHistoryRelation::GitAhead,
        _ if comparison.bases.is_empty() => GitHistoryRelation::Unrelated,
        _ => GitHistoryRelation::Diverged,
    };
    let result = GitComparison {
        relation,
        git_branch: branch.as_str().to_owned(),
        git_tip: git_tip.to_string(),
        translated_git_tip: translated.to_string(),
        native_tip: native_tip.to_string(),
        native_only: comparison.left_only,
        git_only: comparison.right_only,
        merge_bases: comparison
            .bases
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
    };
    drop(imported);
    temp.close()?;
    Ok(result)
}

fn check_limited(
    source: &Path,
    branch: Option<&BranchName>,
    scratch: Option<&Path>,
    limits: ImportLimits,
) -> io::Result<GitCheck> {
    check_limited_via(scratch, limits, |into| {
        import_selection(source, into, branch, limits)
    })
}

fn check_limited_via(
    scratch: Option<&Path>,
    limits: ImportLimits,
    import: impl FnOnce(&Path) -> io::Result<(GitImport, SourceRefs)>,
) -> io::Result<GitCheck> {
    let temp = match scratch {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let restored = temp.path().join("native");
    let (selection, refs) = import(&restored)?;
    let repo = Repository::open(&restored)?;
    let verified_native_objects = repo
        .verify_with_object_budget(true, Some(limits.objects))?
        .objects;
    let exported = temp.path().join("git");
    let options = GitExportOptions {
        algorithm: refs.algorithm,
        packed: limits.compact_blobs,
        stream_native_blobs: limits.stream_direct_blobs,
        preserve_device_names: limits.preserve_device_names,
        ref_budget: Some(limits.refs),
        object_budget: Some(limits.objects),
        ..GitExportOptions::default()
    };
    if let Some(bytes) = limits.large_blob_budget {
        export_with_large_blob_budget(&repo, None, &exported, options, bytes)?;
    } else {
        export_with_options(&repo, &exported, options)?;
    }
    // On Windows, open native pack readers prevent removal of scratch.
    drop(repo);
    let (observed, _) =
        read_selected_source_refs_with_budget(&open_local(&exported)?, None, limits.refs)?;
    if observed.algorithm != refs.algorithm
        || observed.head != refs.head
        || observed.branch != refs.branch
        || observed.tag != refs.tag
    {
        return Err(invalid(
            "Git check did not preserve the exact selected heads and tags",
        ));
    }
    temp.close()?;
    Ok(GitCheck {
        selection,
        verified_native_objects,
        exact_ref_roundtrip: true,
        exact_input_commit: None,
        borrowed_primary_copy_bytes: None,
    })
}

fn open_local(path: &Path) -> io::Result<gix::Repository> {
    open_local_for(path, false)
}

fn git_directory(path: &Path) -> io::Result<PathBuf> {
    let source = fs::symlink_metadata(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Git source {}: {error}", path.display()),
        )
    })?;
    if !source.is_dir() {
        return Err(invalid("Git source must be an ordinary local directory"));
    }
    let absolute = fs::canonicalize(path)?;
    let dot = absolute.join(".git");
    match fs::symlink_metadata(&dot) {
        Ok(m) if m.is_dir() => Ok(dot),
        Ok(_) => Err(invalid("linked worktrees and Git files are unsupported")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(absolute),
        Err(e) => Err(e),
    }
}

fn open_local_for(path: &Path, shallow_refs: bool) -> io::Result<gix::Repository> {
    let shallow_layout = if shallow_refs {
        shallow::Layout::Require
    } else {
        shallow::Layout::Deny
    };
    open_local_layout(path, shallow_layout, false)
}

fn open_local_layout(
    path: &Path,
    shallow_layout: shallow::Layout,
    partial: bool,
) -> io::Result<gix::Repository> {
    let gitdir = git_directory(path)?;
    for name in [
        EXPORT_INCOMPLETE,
        "commondir",
        "objects/info/alternates",
        "objects/info/http-alternates",
        "info/grafts",
    ] {
        match fs::symlink_metadata(gitdir.join(name)) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Git source uses unsupported {name}"),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    match fs::symlink_metadata(gitdir.join("shallow")) {
        Ok(meta) if shallow_layout != shallow::Layout::Deny && meta.is_file() => (),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Git source uses unsupported shallow layout",
            ));
        }
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && shallow_layout != shallow::Layout::Require => {}
        Err(error) => return Err(error),
    }
    for name in ["HEAD", "config", "packed-refs"] {
        match fs::symlink_metadata(gitdir.join(name)) {
            Ok(m) if m.is_file() => (),
            Ok(_) => return Err(invalid("Git administrative file is not ordinary")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    check_git_nodes(gitdir.join("objects"), partial)?;
    check_git_nodes(gitdir.join("refs"), false)?;
    let repo = gix::open_opts(
        gitdir,
        gix::open::Options::isolated()
            .open_path_as_is(true)
            .config_overrides(["core.useReplaceRefs=false"]),
    )
    .map_err(git_err)?;
    GitAlgorithm::from_hash(repo.object_hash())?;
    if repo
        .config_snapshot()
        .string("extensions.compatObjectFormat")
        .is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "mixed-format Git repositories are unsupported",
        ));
    }
    if (shallow_layout == shallow::Layout::Deny && repo.is_shallow())
        || (!partial
            && repo
                .config_snapshot()
                .string("extensions.partialClone")
                .is_some())
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "shallow and partial Git sources are unsupported",
        ));
    }
    Ok(repo)
}

fn check_git_nodes(root: PathBuf, allow_promisor: bool) -> io::Result<()> {
    match fs::symlink_metadata(&root) {
        Ok(m) if m.is_dir() => (),
        Ok(_) => return Err(invalid("Git data directory is not ordinary")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let mut pending = vec![(root, 0)];
    let mut count = 0;
    while let Some((directory, depth)) = pending.pop() {
        if depth > 256 {
            return Err(invalid("Git data directory exceeds depth bound"));
        }
        for child in fs::read_dir(directory)? {
            let child = child?;
            count += 1;
            if count > MAX_OBJECTS + MAX_REFS {
                return Err(invalid("Git data directory exceeds entry budget"));
            }
            let ty = child.file_type()?;
            if ty.is_dir() {
                pending.push((child.path(), depth + 1));
            } else if !ty.is_file() {
                return Err(invalid("Git data contains a symlink or special file"));
            } else if !allow_promisor
                && child
                    .path()
                    .extension()
                    .is_some_and(|value| value == "promisor")
            {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "promisor Git packs are unsupported",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn read_source_refs(repo: &gix::Repository) -> io::Result<SourceRefs> {
    read_source_refs_for(repo, None, MAX_REFS)
}

fn read_selected_source_refs(
    repo: &gix::Repository,
    selected: Option<&BranchName>,
) -> io::Result<(SourceRefs, usize)> {
    read_selected_source_refs_with_budget(repo, selected, MAX_REFS)
}

fn read_selected_source_refs_with_budget(
    repo: &gix::Repository,
    selected: Option<&BranchName>,
    budget: usize,
) -> io::Result<(SourceRefs, usize)> {
    select_refs(read_source_refs_for(repo, selected, budget)?, selected)
}

fn read_source_refs_for(
    repo: &gix::Repository,
    selected: Option<&BranchName>,
    budget: usize,
) -> io::Result<SourceRefs> {
    if reftable::uses_reftable(repo) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "read Git reftable refs with explicit git import --reftable",
        ));
    }
    let head = if let Some(branch) = selected {
        // A selected local branch is the authoritative root even if the
        // source is currently detached at a different Git Commit.
        branch.clone()
    } else {
        let head = repo
            .head_name()
            .map_err(git_err)?
            .ok_or_else(|| invalid("detached Git HEAD requires an explicit --branch"))?;
        utf8(head.as_bstr())?
            .strip_prefix("refs/heads/")
            .ok_or_else(|| invalid("Git HEAD must select a local branch"))?
            .parse()
            .map_err(io::Error::other)?
    };
    let mut result = SourceRefs {
        algorithm: GitAlgorithm::from_hash(repo.object_hash())?,
        head,
        branch: BTreeMap::new(),
        tag: BTreeMap::new(),
        ignored: 0,
    };
    let iter = repo.references().map_err(git_err)?;
    for reference in iter.all().map_err(git_err)? {
        let reference = reference.map_err(git_err)?;
        if result.branch.len() + result.tag.len() + result.ignored >= budget {
            return Err(invalid("Git ref count exceeds import budget"));
        }
        let name = utf8(reference.name().as_bstr())?;
        if let Some(name) = name.strip_prefix("refs/heads/") {
            name.parse::<BranchName>().map_err(io::Error::other)?;
            insert_ref(&mut result.branch, name, &reference)?;
        } else if let Some(name) = name.strip_prefix("refs/tags/") {
            name.parse::<TagName>().map_err(io::Error::other)?;
            insert_ref(&mut result.tag, name, &reference)?;
        } else if name.starts_with("refs/replace/") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Git history replacement refs are unsupported",
            ));
        } else {
            result.ignored += 1;
        }
    }
    if selected.is_none() && !result.branch.contains_key(result.head.as_str()) {
        return Err(invalid("unborn or absent Git HEAD branch is unsupported"));
    }
    Ok(result)
}

// Only Git object encoding may retain this one class of nonportable name.
fn git_history_component(component: &str, allow_devices: bool) -> io::Result<bool> {
    if component.parse::<RepoPath>().is_ok() {
        return Ok(false);
    }
    if crate::path::retained_git_device_component(component) {
        if allow_devices {
            return Ok(true);
        }
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "Git tree has Windows device component {component:?}; --preserve-device-names retains it only in history"
            ),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("Git tree has nonportable component {component:?}"),
    ))
}

fn insert_ref(
    map: &mut BTreeMap<String, GitId>,
    name: &str,
    reference: &gix::Reference<'_>,
) -> io::Result<()> {
    let id = reference
        .try_id()
        .ok_or_else(|| invalid("symbolic local branch or tag is unsupported"))?
        .detach();
    if map.insert(name.to_owned(), id).is_some() {
        return Err(invalid("duplicate Git reference"));
    }
    Ok(())
}

// The metadata codec's existing profitable cohort starts at 512 rows.
// Ordinary migration admits a loose prefix before it starts packing; small
// histories keep the old layout, and the graph is never traversed twice.
const ADAPTIVE_STORAGE_START: usize = 1024;

struct ImportReader<'a, 'pool> {
    git: &'a gix::Repository,
    pool: &'a mut crate::pool::RecordPopulation<'pool>,
    blob_ingest: &'a mut Option<crate::blob_pack::CompactIngest>,
    metadata_ingest: &'a mut Option<crate::pool::MetadataIngest>,
    adaptive_pool: Option<&'a crate::pool::LoosePool>,
    map: HashMap<GitId, Imported>,
    limits: ImportLimits,
    bytes: u64,
    large_bytes_left: Option<u64>,
    partial_bodies: Option<PartialBodies<'a>>,
    locally_recovered_objects: usize,
    preserved_signed_commits: usize,
    preserved_signed_tags: usize,
    preserved_encoded_commits: usize,
    preserved_merge_tags: usize,
    preserved_device_names: usize,
    preserved_case_aliases: usize,
}

fn offline_object_source<'a>(
    primary: &'a gix::Repository,
    partial: Option<PartialBodies<'a>>,
    id: GitId,
) -> io::Result<(&'a gix::Repository, gix::odb::find::Header, bool)> {
    let Some(partial) = partial else {
        return Ok((primary, primary.find_header(id).map_err(git_err)?, false));
    };
    if let Some(header) = primary.try_find_header(id).map_err(git_err)? {
        return Ok((primary, header, false));
    }
    for donor in partial.donors {
        if let Some(header) = donor.try_find_header(id).map_err(git_err)? {
            return Ok((donor, header, true));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "Git object {id} is absent from the selected local object stores; no promisor remote was queried"
        ),
    ))
}

impl<'a> ImportReader<'a, '_> {
    fn object_source(
        &self,
        id: GitId,
    ) -> io::Result<(&'a gix::Repository, gix::odb::find::Header, bool)> {
        offline_object_source(self.git, self.partial_bodies, id)
    }

    fn charge_decoded_input(&mut self, length: u64) -> io::Result<()> {
        if let Some(limit) = self.limits.total_bytes {
            self.bytes = self
                .bytes
                .checked_add(length)
                .filter(|bytes| *bytes <= limit)
                .ok_or_else(|| invalid("Git import exceeds its decoded input budget"))?;
        }
        Ok(())
    }

    fn translate(&mut self, start: GitId, kind: GitKind) -> io::Result<Imported> {
        let mut pending = vec![(start, kind, false)];
        let mut active = HashSet::new();
        while let Some((id, expected, finalizing)) = pending.pop() {
            if let Some(existing) = self.map.get(&id) {
                if existing.kind != native_kind(expected) {
                    return Err(invalid("Git object is referenced with inconsistent kinds"));
                }
                continue;
            }
            if (!finalizing && self.map.len() + active.len() >= self.limits.objects)
                || pending.len() > self.limits.objects
            {
                return Err(invalid("Git graph exceeds import work budget"));
            }
            let (git, header, from_donor) = Self::object_source(self, id)?;
            if expected == GitKind::Blob && header.size() > MAX_OBJECT_BYTES {
                if header.kind() != expected {
                    return Err(invalid("Git Blob header disagrees with its tree entry"));
                }
                let native_loose = self.limits.stream_direct_blobs
                    && matches!(header, gix::odb::find::Header::Loose { .. });
                let native_packed =
                    self.limits.stream_direct_blobs && header.num_deltas().is_some();
                if !native_loose && !native_packed && self.limits.large_blob_budget.is_none() {
                    if self.limits.stream_direct_blobs {
                        return Err(invalid(
                            "oversized deltified Git Blob needs an explicit --large-blob-budget for trusted local Git",
                        ));
                    }
                    return Err(invalid(
                        "Git object has the wrong kind or exceeds the decoded size bound",
                    ));
                }
                let remaining = self.large_bytes_left.as_mut().ok_or_else(|| {
                    invalid("Git large-Blob import has no streaming byte allowance")
                })?;
                *remaining = remaining.checked_sub(header.size()).ok_or_else(|| {
                    invalid("Git large-Blob import exceeds its allowance; set --large-blob-budget explicitly")
                })?;
                self.charge_decoded_input(header.size())?;
                let native = if native_loose {
                    large_stream::import_loose_blob(git, self.pool, id, header.size())?
                } else if native_packed {
                    match large_stream::import_direct_packed_blob(git, self.pool, id, header.size())
                    {
                        Err(error)
                            if error.kind() == io::ErrorKind::Unsupported
                                && self.limits.large_blob_budget.is_some() =>
                        {
                            large_stream::import_blob(git, self.pool, id, header.size())?
                        }
                        result => result?,
                    }
                } else {
                    large_stream::import_blob(git, self.pool, id, header.size())?
                };
                self.locally_recovered_objects += usize::from(from_donor);
                self.map.insert(
                    id,
                    Imported {
                        id: native,
                        kind: Kind::Blob,
                    },
                );
                self.observe_frontier();
                continue;
            }
            let raw = read_git_object_with_header(git, id, expected, header)?;
            self.locally_recovered_objects += usize::from(from_donor && !finalizing);
            if !finalizing {
                self.charge_decoded_input(raw.data.len() as u64)?;
            }
            if expected == GitKind::Blob {
                if self.blob_ingest.is_none() && self.map.len() >= ADAPTIVE_STORAGE_START {
                    if let Some(pool) = self.adaptive_pool {
                        *self.blob_ingest = Some(crate::blob_pack::CompactIngest::new(pool)?);
                    }
                }
                let native = if let Some(ingest) = self.blob_ingest.as_mut() {
                    if self.limits.reuse_verified_blobs {
                        let expected = crate::object::blob_id(&raw.data);
                        if self.pool.verified_existing_blob(expected)? {
                            expected
                        } else {
                            ingest.store(raw.data.as_slice())?
                        }
                    } else {
                        ingest.store(raw.data.as_slice())?
                    }
                } else {
                    self.pool
                        .store_imported_blob(raw.data.as_slice(), raw.data.len() as u64)?
                };
                self.map.insert(
                    id,
                    Imported {
                        id: native,
                        kind: Kind::Blob,
                    },
                );
                self.observe_frontier();
                continue;
            }
            if finalizing {
                let native = self.finalize(raw)?;
                self.map.insert(
                    id,
                    Imported {
                        id: native,
                        kind: native_kind(expected),
                    },
                );
                active.remove(&id);
                self.observe_frontier();
            } else {
                if !active.insert(id) {
                    return Err(invalid("Git graph contains a cycle"));
                }
                pending.push((id, expected, true));
                let children = git_children_profile(
                    raw,
                    None,
                    self.limits.preserve_signed,
                    self.limits.preserve_gitlinks,
                    self.limits.preserve_object_tags,
                    self.limits.preserve_encoding,
                )?;
                if pending.len() + children.len() > self.limits.objects {
                    return Err(invalid("Git dependency queue exceeds budget"));
                }
                pending.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|(id, kind)| (id, kind, false)),
                );
            }
        }
        self.map
            .get(&start)
            .copied()
            .ok_or_else(|| invalid("Git translation lost its root"))
    }

    fn observe_frontier(&self) {
        const BATCH: usize = 16_384;
        let count = self.map.len();
        if count % BATCH == 0 {
            self.limits.observe(GitMigrationPhase::Translating, count);
        }
    }

    fn mapped(&self, id: GitId, kind: Kind) -> io::Result<ObjectId> {
        self.map
            .get(&id)
            .filter(|value| value.kind == kind)
            .map(|value| value.id)
            .ok_or_else(|| invalid("missing translated Git dependency"))
    }

    fn finalize(&mut self, raw: gix::Object<'_>) -> io::Result<ObjectId> {
        let item = match raw.kind {
            GitKind::Commit => {
                let object = raw.try_into_commit().map_err(git_err)?;
                let decoded = object.decode().map_err(git_err)?;
                check_git_commit_headers(
                    object.id,
                    &decoded,
                    self.limits.preserve_signed,
                    self.limits.preserve_encoding,
                )?;
                let encoding = decoded.encoding.map(|label| label.to_vec());
                let author = from_signature(decoded.author().map_err(git_err)?)?;
                let committer = from_signature(decoded.committer().map_err(git_err)?)?;
                let tree = decoded.tree();
                let parents: Vec<_> = decoded.parents().collect();
                let git_witness = if decoded.extra_headers.is_empty() && encoding.is_none() {
                    None
                } else {
                    let mut signed = false;
                    let mut headers = Vec::new();
                    for (name, body) in &decoded.extra_headers {
                        let name: &[u8] = name.as_ref();
                        headers.push(match name {
                            b"gpgsig" | b"gpgsig-sha256" => {
                                signed = true;
                                GitCommitHeader::Signature {
                                    sha256: name == b"gpgsig-sha256",
                                    body: body.to_vec(),
                                }
                            }
                            b"mergetag" => {
                                let tag = decode_git_merge_tag(body, object.id.kind())
                                    .map_err(io::Error::other)?;
                                let parent_index = parents
                                    .iter()
                                    .position(|id| *id == tag.target())
                                    .filter(|_| parents.len() >= 2)
                                    .ok_or_else(|| {
                                        invalid("embedded Git merge tag does not point to a parent")
                                    })?;
                                self.preserved_merge_tags += 1;
                                GitCommitHeader::MergeTag {
                                    parent_index: parent_index
                                        .try_into()
                                        .map_err(io::Error::other)?,
                                    body: body.to_vec(),
                                }
                            }
                            _ => return Err(invalid("unsupported Git witness header")),
                        });
                    }
                    self.preserved_signed_commits += usize::from(signed);
                    self.preserved_encoded_commits += usize::from(encoding.is_some());
                    Some(Box::new(GitCommitWitness {
                        encoding,
                        source_id: object.id.as_bytes().to_vec(),
                        headers,
                    }))
                };
                let native = Commit {
                    root: self.mapped(tree, Kind::Tree)?,
                    parents: parents
                        .iter()
                        .map(|&id| self.mapped(id, Kind::Commit))
                        .collect::<io::Result<_>>()?,
                    author,
                    committer,
                    message: decoded.message.to_vec(),
                    git_witness,
                };
                exact(&object.data, &git_commit(&native, tree, parents)?)?;
                MetadataObject::Commit(native)
            }
            GitKind::Tree => {
                let object = raw.try_into_tree().map_err(git_err)?;
                let tree = object.decode().map_err(git_err)?;
                let mut native = Vec::with_capacity(tree.entries.len());
                let mut canonical = Vec::with_capacity(tree.entries.len());
                let mut folded = BTreeSet::new();
                for entry in tree.entries {
                    let mode = if self.limits.preserve_gitlinks
                        && entry.mode.kind() == EntryKind::Commit
                    {
                        Mode::Gitlink
                    } else {
                        from_git_mode(entry.mode.kind())?
                    };
                    let filename = utf8(entry.filename)?;
                    if filename.contains('/') {
                        return Err(invalid("Git tree has a non-component name"));
                    }
                    // Store case-distinct names losslessly as immutable
                    // history. The native Tree format still rejects raw
                    // duplicates. Worktree and pipeline boundaries separately
                    // require portable names that do not alias one another.
                    if !folded.insert(crate::path::portable_spelling(filename)) {
                        if !self.limits.preserve_case_aliases {
                            return Err(invalid("Git tree has a case-colliding name"));
                        }
                        self.preserved_case_aliases += 1;
                    }
                    self.preserved_device_names += usize::from(git_history_component(
                        filename,
                        self.limits.preserve_device_names,
                    )?);
                    let id = entry.oid.to_owned();
                    let child = if mode == Mode::Gitlink {
                        let digest = id.as_bytes();
                        if id.is_null() {
                            return Err(invalid("Git submodule pointer is null"));
                        }
                        self.pool.store_imported_blob(digest, digest.len() as u64)?
                    } else {
                        self.mapped(
                            id,
                            if mode == Mode::Directory {
                                Kind::Tree
                            } else {
                                Kind::Blob
                            },
                        )?
                    };
                    canonical.push(objs::tree::Entry {
                        mode: git_mode(mode).into(),
                        filename: entry.filename.to_owned(),
                        oid: id,
                    });
                    native.push(TreeEntry {
                        name: entry.filename.to_vec(),
                        mode,
                        child,
                    });
                }
                canonical.sort();
                exact(&object.data, &objs::Tree { entries: canonical })?;
                native.sort_by(|a, b| a.name.cmp(&b.name));
                MetadataObject::Tree(native)
            }
            GitKind::Tag => {
                let object = raw.try_into_tag().map_err(git_err)?;
                let tag = object.decode().map_err(git_err)?;
                let parts = signed_tag_payload(&object.data);
                check_git_tag_target(
                    object.id,
                    tag.target_kind,
                    parts.is_some() || tag.pgp_signature.is_some(),
                    self.limits.preserve_signed,
                    self.limits.preserve_object_tags,
                )?;
                let (message, git_signature) = if let Some((message, sig)) = parts {
                    self.preserved_signed_tags += 1;
                    (
                        message.to_vec(),
                        Some(Box::new(GitTagSignature {
                            source_id: object.id.as_bytes().to_vec(),
                            armor: sig.to_vec(),
                        })),
                    )
                } else {
                    (tag.message.to_vec(), None)
                };
                let git_target = GitId::from_hex(tag.target).map_err(git_err)?;
                let target_kind = native_kind(tag.target_kind);
                let native = Tag {
                    target_kind,
                    target: self.mapped(git_target, target_kind)?,
                    name: tag.name.to_vec(),
                    tagger: from_signature(
                        tag.tagger()
                            .map_err(git_err)?
                            .ok_or_else(|| invalid("Git annotated tag has no tagger"))?,
                    )?,
                    message,
                    git_signature,
                };
                exact(&object.data, &git_tag(&native, git_target))?;
                MetadataObject::Tag(native)
            }
            GitKind::Blob => return Err(invalid("unexpected Blob in metadata conversion")),
        };
        if self.metadata_ingest.is_none()
            && matches!(item.kind(), Kind::Tree | Kind::Commit)
            && self.map.len() >= ADAPTIVE_STORAGE_START
        {
            if let Some(pool) = self.adaptive_pool {
                *self.metadata_ingest = Some(crate::pool::MetadataIngest::new(pool)?);
            }
        }
        if let Some(ingest) = self.metadata_ingest.as_mut() {
            if let Some(id) = ingest.store(&item)? {
                return Ok(id);
            }
        }
        self.pool.store_imported_metadata(&item)
    }
}

fn git_commit_header_categories(decoded: &objs::CommitRef<'_>) -> BTreeSet<&'static str> {
    let mut categories = BTreeSet::new();
    if decoded.encoding.is_some() {
        categories.insert("encoding");
    }
    for (name, _) in &decoded.extra_headers {
        let bytes: &[u8] = name.as_ref();
        categories.insert(match bytes {
            b"gpgsig" | b"gpgsig-sha256" => "signature metadata",
            b"mergetag" => "embedded merge tag",
            _ => "other extra metadata",
        });
    }
    categories
}

fn check_git_commit_headers(
    id: GitId,
    decoded: &objs::CommitRef<'_>,
    preserve_signed: bool,
    preserve_encoding: bool,
) -> io::Result<()> {
    let mut categories = git_commit_header_categories(decoded);
    if preserve_signed {
        categories.remove("signature metadata");
        categories.remove("embedded merge tag");
    }
    if preserve_encoding {
        categories.remove("encoding");
    }
    if categories.is_empty() {
        if decoded.extra_headers.len() > u8::MAX as usize
            || decoded
                .extra_headers
                .iter()
                .try_fold(GIT_WITNESS_LIMIT, |remaining, (_, next)| {
                    remaining.checked_sub(next.len())
                })
                .is_none()
        {
            return Err(invalid(
                "Git commit witness exceeds its bounded header representation",
            ));
        }
        return Ok(());
    }
    let categories = categories.into_iter().collect::<Vec<_>>().join(", ");
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("Git commit {id} has headers not represented by native commits: {categories}"),
    ))
}

fn signed_tag_payload(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let header_end = raw.windows(2).position(|pair| pair == b"\n\n")?;
    let payload = &raw[header_end + 2..];
    payload.split_at_checked(git_tag_signature_offset(payload)?)
}

fn check_git_tag_target(
    id: GitId,
    target: GitKind,
    has_signature: bool,
    preserve_signed: bool,
    preserve_object_tags: bool,
) -> io::Result<()> {
    let reason = match (
        target != GitKind::Commit && !preserve_object_tags,
        has_signature && !preserve_signed,
    ) {
        (true, true) => "signature metadata and a non-commit target",
        (true, false) => "a non-commit target",
        (false, true) => "signature metadata",
        (false, false) => return Ok(()),
    };
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("Git tag object {id} has unsupported metadata: {reason}"),
    ))
}

// Both walks decode the same Git graph. Only the explicit read-only census
// may follow Git edges past a translation blocker; the importer remains strict.
fn git_children_profile(
    raw: gix::Object<'_>,
    census: Option<&mut GitBlockerCensus>,
    preserve_signed: bool,
    preserve_gitlinks: bool,
    preserve_object_tags: bool,
    preserve_encoding: bool,
) -> io::Result<Vec<(GitId, GitKind)>> {
    match raw.kind {
        GitKind::Commit => {
            let value = raw.try_into_commit().map_err(git_err)?;
            let commit = value.decode().map_err(git_err)?;
            if let Some(census) = census {
                for category in git_commit_header_categories(&commit) {
                    census.observe(category, value.id);
                }
            } else {
                check_git_commit_headers(value.id, &commit, preserve_signed, preserve_encoding)?;
            }
            let mut result = vec![(commit.tree(), GitKind::Tree)];
            result.extend(commit.parents().map(|id| (id, GitKind::Commit)));
            Ok(result)
        }
        GitKind::Tree => {
            let value = raw.try_into_tree().map_err(git_err)?;
            let tree = value.decode().map_err(git_err)?;
            let mut result = Vec::with_capacity(tree.entries.len());
            let mut has_gitlink = false;
            for entry in tree.entries {
                let kind = entry.mode.kind();
                if kind == EntryKind::Commit && (census.is_some() || preserve_gitlinks) {
                    // Gitlinks refer to external repositories, not objects
                    // required in the locally observed closure.
                    has_gitlink = true;
                    continue;
                }
                let mode = from_git_mode(kind)?;
                result.push((
                    entry.oid.to_owned(),
                    if mode == Mode::Directory {
                        GitKind::Tree
                    } else {
                        GitKind::Blob
                    },
                ));
            }
            if let Some(census) = census.filter(|_| has_gitlink) {
                census.observe("submodule entries", value.id);
            }
            Ok(result)
        }
        GitKind::Tag => {
            let value = raw.try_into_tag().map_err(git_err)?;
            let tag = value.decode().map_err(git_err)?;
            let has_signature =
                signed_tag_payload(&value.data).is_some() || tag.pgp_signature.is_some();
            if let Some(census) = census {
                if has_signature {
                    census.observe("tag signature metadata", value.id);
                }
                if tag.target_kind != GitKind::Commit {
                    census.observe("tag non-commit targets", value.id);
                }
            } else {
                check_git_tag_target(
                    value.id,
                    tag.target_kind,
                    has_signature,
                    preserve_signed,
                    preserve_object_tags,
                )?;
            }
            Ok(vec![(
                GitId::from_hex(tag.target).map_err(git_err)?,
                tag.target_kind,
            )])
        }
        GitKind::Blob => Ok(Vec::new()),
    }
}

fn read_git_object(
    git: &gix::Repository,
    id: GitId,
    expected: GitKind,
) -> io::Result<gix::Object<'_>> {
    let header = git.find_header(id).map_err(git_err)?;
    read_git_object_with_header(git, id, expected, header)
}

fn read_git_object_with_header(
    git: &gix::Repository,
    id: GitId,
    expected: GitKind,
    header: gix::odb::find::Header,
) -> io::Result<gix::Object<'_>> {
    if header.kind() != expected || header.size() > MAX_OBJECT_BYTES {
        return Err(invalid(
            "Git object has the wrong kind or exceeds the decoded size bound",
        ));
    }
    let object = git.find_object(id).map_err(git_err)?;
    if object.kind != expected
        || object.data.len() as u64 != header.size()
        || objs::compute_hash(git.object_hash(), expected, &object.data).map_err(git_err)? != id
    {
        return Err(invalid(
            "Git object bytes or identity do not match their header",
        ));
    }
    Ok(object)
}

// The still-unready initialization holds the exclusive worktree lock here.
fn publish_fresh_import(
    repo: &Repository,
    refs: &SourceRefs,
    map: &HashMap<GitId, Imported>,
    object_budget: usize,
) -> io::Result<()> {
    let mut roots = Vec::with_capacity(refs.branch.len() + refs.tag.len());
    for id in refs.branch.values().chain(refs.tag.values()) {
        let imported = map
            .get(id)
            .ok_or_else(|| invalid("missing imported root"))?;
        roots.push((imported.kind, imported.id));
    }
    crate::verify::walk_with_object_budget(repo, roots, object_budget, true)?;
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    crate::journal::ensure_idle(&tx)?;
    let (_, staged) = crate::index::snapshot(&tx)?;
    if !staged.is_empty()
        || !crate::index::removals(&tx)?.is_empty()
        || tx
            .query_row("SELECT EXISTS(SELECT 1 FROM refs)", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(sql_error)?
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "destination changed before import publication",
        ));
    }
    crate::operations::ensure_schema(&tx)?;
    write_git_mappings(&tx, refs.algorithm, map)?;
    for (namespace, kind, references) in [
        ("branch", OperationKind::Branch, &refs.branch),
        ("tag", OperationKind::Tag, &refs.tag),
    ] {
        for (name, source) in references {
            let value = map[source];
            tx.execute(
                "INSERT INTO refs(namespace,name,object_id) VALUES(?1,?2,?3)",
                params![namespace, name, &value.id.0[..]],
            )
            .map_err(sql_error)?;
            record(
                &tx,
                Uuid::new_v4(),
                Event {
                    kind,
                    subject: name,
                    from_branch: None,
                    before: None,
                    after: value.id,
                    related: None,
                },
            )?;
        }
    }
    tx.execute(
        "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
        [refs.head.as_str()],
    )
    .map_err(sql_error)?;
    tx.execute(
        "UPDATE repository SET default_branch=?1 WHERE singleton=1",
        [refs.head.as_str()],
    )
    .map_err(sql_error)?;
    tx.commit().map_err(sql_error)
}

fn write_git_mappings(
    tx: &rusqlite::Connection,
    algorithm: GitAlgorithm,
    map: &HashMap<GitId, Imported>,
) -> io::Result<()> {
    let table = algorithm.map_table();
    let name = algorithm.name();
    let width = match algorithm {
        GitAlgorithm::Sha1 => 20,
        GitAlgorithm::Sha256 => 32,
    };
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {table}(
            algorithm TEXT NOT NULL CHECK(algorithm='{name}'),
            git_id BLOB NOT NULL CHECK(length(git_id)={width}),
            native_id BLOB NOT NULL CHECK(length(native_id)=32),
            kind INTEGER NOT NULL CHECK(kind BETWEEN 1 AND 4),
            PRIMARY KEY(algorithm,git_id)
        ) WITHOUT ROWID, STRICT;"
    ))
    .map_err(sql_error)?;
    let mut insert = tx
        .prepare_cached(&format!(
            "INSERT INTO {table}(algorithm,git_id,native_id,kind) VALUES(?1,?2,?3,?4)
         ON CONFLICT(algorithm,git_id) DO NOTHING",
        ))
        .map_err(sql_error)?;
    let mut read = tx
        .prepare_cached(&format!(
            "SELECT native_id,kind FROM {table} WHERE algorithm=?1 AND git_id=?2",
        ))
        .map_err(sql_error)?;
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_unstable_by_key(|(id, _)| **id);
    for (git, value) in entries {
        if insert
            .execute(params![
                name,
                git.as_slice(),
                &value.id.0[..],
                value.kind as u8
            ])
            .map_err(sql_error)?
            == 0
        {
            let old: (Vec<u8>, u8) = read
                .query_row(params![name, git.as_slice()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(sql_error)?;
            if old.0.as_slice() != &value.id.0[..] || old.1 != value.kind as u8 {
                return Err(invalid(
                    "existing Git map differs from the exact imported object",
                ));
            }
        }
    }
    Ok(())
}

fn exact(raw: &[u8], value: &impl WriteTo) -> io::Result<()> {
    let mut encoded = Vec::with_capacity(raw.len());
    value.write_to(&mut encoded).map_err(git_err)?;
    if raw != encoded {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Git object's encoding cannot be represented byte-exactly",
        ));
    }
    Ok(())
}

fn from_signature(value: gix::actor::SignatureRef<'_>) -> io::Result<Identity> {
    let time = value.time().map_err(git_err)?;
    if time.offset % 60 != 0 {
        return Err(invalid("Git actor offset must be a whole minute"));
    }
    Ok(Identity {
        name: value.name.to_vec(),
        email: value.email.to_vec(),
        seconds: time.seconds,
        offset_minutes: i16::try_from(time.offset / 60).map_err(git_err)?,
    })
}

fn git_signature(value: &Identity) -> gix::actor::Signature {
    gix::actor::Signature {
        name: value.name.clone().into(),
        email: value.email.clone().into(),
        time: gix::date::Time {
            seconds: value.seconds,
            offset: i32::from(value.offset_minutes) * 60,
        },
    }
}

fn git_commit(value: &Commit, tree: GitId, parents: Vec<GitId>) -> io::Result<objs::Commit> {
    let mut extra_headers = Vec::new();
    for header in value.git_witness.iter().flat_map(|w| &w.headers) {
        if let GitCommitHeader::MergeTag { body, parent_index } = header {
            let tag = decode_git_merge_tag(body, tree.kind()).map_err(io::Error::other)?;
            if parents.get(*parent_index as usize).copied() != Some(tag.target()) {
                return Err(invalid(
                    "native parent no longer matches the preserved Git merge tag",
                ));
            }
        }
        extra_headers.push((header.wire_name().into(), header.body().to_vec().into()));
    }
    Ok(objs::Commit {
        tree,
        parents: parents.into_iter().collect(),
        author: git_signature(&value.author),
        committer: git_signature(&value.committer),
        encoding: value
            .git_witness
            .as_ref()
            .and_then(|w| w.encoding.clone())
            .map(Into::into),
        message: value.message.clone().into(),
        extra_headers,
    })
}

fn git_tag(value: &Tag, target: GitId) -> objs::Tag {
    let mut message = value.message.clone();
    if let Some(signature) = &value.git_signature {
        // Keep exactly the payload boundary Git signed. The gix PGP-specific
        // serializer adds a newline and doesn't recognize every armor type.
        message.extend(&signature.armor);
    }
    objs::Tag {
        target,
        target_kind: match value.target_kind {
            Kind::Blob => GitKind::Blob,
            Kind::Tree => GitKind::Tree,
            Kind::Commit => GitKind::Commit,
            Kind::Tag => GitKind::Tag,
        },
        name: value.name.clone().into(),
        tagger: Some(git_signature(&value.tagger)),
        message: message.into(),
        pgp_signature: None,
    }
}

fn from_git_mode(mode: EntryKind) -> io::Result<Mode> {
    match mode {
        EntryKind::Blob => Ok(Mode::File),
        EntryKind::BlobExecutable => Ok(Mode::Executable),
        EntryKind::Tree => Ok(Mode::Directory),
        EntryKind::Link => Ok(Mode::Symlink),
        EntryKind::Commit => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Git submodule entries are unsupported",
        )),
    }
}

fn git_mode(mode: Mode) -> EntryKind {
    match mode {
        Mode::File => EntryKind::Blob,
        Mode::Executable => EntryKind::BlobExecutable,
        Mode::Directory => EntryKind::Tree,
        Mode::Symlink => EntryKind::Link,
        Mode::Gitlink => EntryKind::Commit,
    }
}

fn native_kind(kind: GitKind) -> Kind {
    match kind {
        GitKind::Blob => Kind::Blob,
        GitKind::Tree => Kind::Tree,
        GitKind::Commit => Kind::Commit,
        GitKind::Tag => Kind::Tag,
    }
}

fn utf8(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes)
        .map_err(|_| invalid("Git ref or pathname is not representable as a portable Ravel path"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn git_err(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("Gitoxide: {error}"))
}

#[derive(Debug, Serialize)]
pub struct GitExport {
    pub algorithm: &'static str,
    pub head: String,
    pub branches: usize,
    pub tags: usize,
    pub objects: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_storage: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_storage: Option<&'static str>,
}

#[derive(Clone)]
struct NativeRef {
    name: String,
    id: ObjectId,
    kind: Kind,
}

#[derive(Clone, Copy, Default)]
pub struct GitExportOptions {
    /// Also flush exported Git payload files and directory entries before publication.
    pub durable: bool,
    /// Preserve Windows device basenames in bare tree objects, never worktree paths.
    pub preserve_device_names: bool,
    /// Publish one streaming, no-delta Git pack instead of loose objects.
    pub packed: bool,
    /// Pack a large closure based on the existing verified object census.
    pub adaptive_storage: bool,
    /// Stream oversized native Blobs under the ordinary aggregate allowance.
    pub stream_native_blobs: bool,
    /// Matching Git object format; default remains SHA-1 for compatibility.
    pub algorithm: GitAlgorithm,
    /// Caller-approved number of native refs in the export.
    pub ref_budget: Option<usize>,
    /// Caller-approved typed graph size and maximum pending frontier.
    pub object_budget: Option<usize>,
    /// Optionally observe exact export verification and staging milestones.
    pub progress_observer: Option<fn(GitMigrationProgress)>,
}

pub fn export(source: &Repository, into: &Path) -> io::Result<GitExport> {
    export_with_options(source, into, GitExportOptions::default())
}

pub fn export_with_options(
    source: &Repository,
    into: &Path,
    options: GitExportOptions,
) -> io::Result<GitExport> {
    let (head, refs) = read_native_refs_with_budget(source, ref_budget(options.ref_budget)?)?;
    export_refs_with(source, into, &head, refs, None, options, || {})
}

/// Export one exact Commit and its ancestors under a single new branch.
pub fn export_revision(
    source: &Repository,
    revision: &Revision,
    branch: &BranchName,
    into: &Path,
) -> io::Result<GitExport> {
    export_revision_with_options(source, revision, branch, into, GitExportOptions::default())
}

pub fn export_revision_with_options(
    source: &Repository,
    revision: &Revision,
    branch: &BranchName,
    into: &Path,
    options: GitExportOptions,
) -> io::Result<GitExport> {
    let pinned = source.inspect_revision(revision)?.id;
    export_refs_with(
        source,
        into,
        branch,
        vec![NativeRef {
            name: format!("refs/heads/{}", branch.as_str()),
            id: pinned,
            kind: Kind::Commit,
        }],
        Some(pinned),
        options,
        || {},
    )
}

fn export_refs_with(
    source: &Repository,
    into: &Path,
    head: &BranchName,
    refs: Vec<NativeRef>,
    source_revision: Option<ObjectId>,
    options: GitExportOptions,
    before_publish: impl FnOnce(),
) -> io::Result<GitExport> {
    export_refs_budgeted(
        source,
        into,
        head,
        refs,
        source_revision,
        ExportProfile {
            options,
            large_blob_budget: None,
            reftable: false,
        },
        before_publish,
    )
}

pub fn export_with_large_blob_budget(
    source: &Repository,
    selection: Option<(&Revision, &BranchName)>,
    into: &Path,
    options: GitExportOptions,
    bytes: u64,
) -> io::Result<GitExport> {
    large_stream::supported_platform()?;
    export_selection_with_profile(
        source,
        selection,
        into,
        ExportProfile {
            options,
            large_blob_budget: Some(bytes),
            reftable: false,
        },
    )
}

/// Publish an exact bare local Git reftable without modifying the native source.
pub fn export_reftable(
    source: &Repository,
    selection: Option<(&Revision, &BranchName)>,
    into: &Path,
    options: GitExportOptions,
    large_blob_budget: Option<u64>,
) -> io::Result<GitExport> {
    large_stream::supported_platform()?;
    export_selection_with_profile(
        source,
        selection,
        into,
        ExportProfile {
            options,
            large_blob_budget,
            reftable: true,
        },
    )
}

struct ExportProfile {
    options: GitExportOptions,
    large_blob_budget: Option<u64>,
    reftable: bool,
}

fn export_selection_with_profile(
    source: &Repository,
    selection: Option<(&Revision, &BranchName)>,
    into: &Path,
    profile: ExportProfile,
) -> io::Result<GitExport> {
    let (head, refs, pinned) = if let Some((revision, branch)) = selection {
        let pinned = source.inspect_revision(revision)?.id;
        (
            branch.clone(),
            vec![NativeRef {
                name: format!("refs/heads/{}", branch.as_str()),
                id: pinned,
                kind: Kind::Commit,
            }],
            Some(pinned),
        )
    } else {
        let (head, refs) =
            read_native_refs_with_budget(source, ref_budget(profile.options.ref_budget)?)?;
        (head, refs, None)
    };
    export_refs_budgeted(source, into, &head, refs, pinned, profile, || {})
}

fn export_refs_budgeted(
    source: &Repository,
    into: &Path,
    head: &BranchName,
    refs: Vec<NativeRef>,
    source_revision: Option<ObjectId>,
    profile: ExportProfile,
    before_publish: impl FnOnce(),
) -> io::Result<GitExport> {
    let ExportProfile {
        options,
        large_blob_budget,
        reftable,
    } = profile;
    if options.packed || options.adaptive_storage {
        large_stream::supported_platform()?;
    }
    let admitted_refs = ref_budget(options.ref_budget)?;
    if refs.len() > admitted_refs {
        return Err(invalid("native ref count exceeds Git export budget"));
    }
    let object_budget = crate::verify::graph_budget(options.object_budget)?;
    let observe = |phase, mapped_objects| {
        if let Some(report) = options.progress_observer {
            report(GitMigrationProgress {
                phase,
                mapped_objects,
            });
        }
    };
    let roots = refs.iter().map(|row| (row.kind, row.id)).collect();
    observe(GitMigrationPhase::VerifyingNativeGraph, 0);
    let census = if let Some(mut remaining) = large_blob_budget {
        crate::verify::walk_with_blob_check_and_budget(
            source,
            roots,
            object_budget,
            |_, _| Ok(()),
            |id| {
                let size = source.pool().blob_length(id)?;
                if size > MAX_OBJECT_BYTES {
                    remaining = remaining.checked_sub(size).ok_or_else(|| {
                        invalid("Git large-Blob export exceeds the approved byte budget")
                    })?;
                }
                source.pool().verify_blob(id)
            },
        )?
    } else {
        crate::verify::walk_with_object_budget(source, roots, object_budget, true)?
    };
    // The proof above is required for every export. Choose representation
    // from its exact logical closure, without recrawling or touching refs.
    let closure = census.blobs + census.trees + census.commits + census.tags;
    let use_pack =
        options.packed || (options.adaptive_storage && closure >= ADAPTIVE_STORAGE_START);
    if into.file_name().is_none() {
        return Err(invalid("Git export requires a new destination directory"));
    }
    let parent = into
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::symlink_metadata(into) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Git export destination already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }

    // A same-filesystem exclusive rename makes the finished archive visible
    // at once, without replacing even an empty competing directory.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let staging = tempfile::Builder::new()
        .prefix(".ravel-git-export-")
        .tempdir_in(parent)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let bare = staging.path().join("bare");
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let bare = into.to_path_buf();

    fs::create_dir(&bare)?;
    gix::create::into(
        &bare,
        gix::create::Kind::Bare,
        gix::create::Options {
            object_hash: Some(options.algorithm.hash()),
            ..gix::create::Options::default()
        },
    )
    .map_err(git_err)?;
    let git = gix::open_opts(
        &bare,
        gix::open::Options::isolated()
            .open_path_as_is(true)
            .config_overrides(["core.logAllRefUpdates=false"]),
    )
    .map_err(git_err)?;
    if git.object_hash() != options.algorithm.hash() {
        return Err(invalid(
            "fresh Git repository did not initialize in the selected object format",
        ));
    }
    let marker = bare.join(EXPORT_INCOMPLETE);
    crate::io::publish_new(
        &marker,
        b"Ravel Git export has not published all objects and refs.\n",
    )?;
    let packed = use_pack
        .then(|| packed_export::PackedExport::create(&bare, git.object_hash()))
        .transpose()?;
    observe(GitMigrationPhase::Translating, 0);
    let mut writer = ExportWriter {
        packed,
        preserve_device_names: options.preserve_device_names,
        git: &git,
        local: source,
        map: HashMap::new(),
        large_bytes_left: large_blob_budget.or_else(|| {
            options
                .stream_native_blobs
                .then_some(DEFAULT_STREAMED_GIT_BLOBS)
        }),
        object_budget,
        progress_observer: options.progress_observer,
    };
    // All edits stay inside an unpublished bare Git repository. Bound
    // simultaneous lock handles for large exports; attest every ref at EOF.
    let batch = (refs.len() + 1).min(256);
    let pack_refs = !reftable
        && (options.adaptive_storage || options.packed)
        && ref_output::admits_packed_refs(&refs);
    let mut packed_refs = pack_refs
        .then(|| ref_output::PackedRefOutput::create(&bare))
        .transpose()?;
    let mut edits = Vec::with_capacity(if pack_refs { 1 } else { batch });
    let (mut branches, mut tags) = (0, 0);
    for reference in &refs {
        let id = writer.translate(reference.id, reference.kind)?;
        if reference.name.starts_with("refs/heads/") {
            branches += 1;
        } else {
            tags += 1;
        }
        if let Some(output) = &mut packed_refs {
            output.write(&reference.name, id)?;
        } else {
            edits.push(git_edit(
                &reference.name,
                gix::refs::Target::Object(id),
                gix::refs::transaction::PreviousValue::MustNotExist,
            )?);
            if edits.len() == batch {
                git.edit_references_as(edits.drain(..), None)
                    .map_err(git_err)?;
            }
        }
    }
    if let Some(output) = packed_refs {
        output.finish()?;
    }
    let wanted_head = format!("refs/heads/{}", head.as_str());
    let wanted_head: gix::refs::FullName = wanted_head.as_str().try_into().map_err(git_err)?;
    edits.push(git_edit(
        "HEAD",
        gix::refs::Target::Symbolic(wanted_head),
        gix::refs::transaction::PreviousValue::MustExist,
    )?);
    git.edit_references_as(edits, None).map_err(git_err)?;
    let exported = if pack_refs {
        // Do not attest new names through a reference handle which opened
        // the empty repository. Read the exact staged file independently.
        let checked = gix::open_opts(&bare, gix::open::Options::isolated().open_path_as_is(true))
            .map_err(git_err)?;
        read_source_refs_for(&checked, None, admitted_refs)?
    } else {
        read_source_refs_for(&git, None, admitted_refs)?
    };
    if &exported.head != head || exported.branch.len() != branches || exported.tag.len() != tags {
        return Err(invalid("Git export did not publish the expected refs"));
    }
    for reference in &refs {
        let id = writer.map[&reference.id].0;
        let found = if let Some(name) = reference.name.strip_prefix("refs/heads/") {
            exported.branch.get(name)
        } else if let Some(name) = reference.name.strip_prefix("refs/tags/") {
            exported.tag.get(name)
        } else {
            None
        };
        if found != Some(&id) {
            return Err(invalid(
                "Git export ref readback did not match the translated object",
            ));
        }
    }
    let count = writer.map.len();
    observe(GitMigrationPhase::SealingStorage, count);
    if let Some(packed) = writer.packed.take() {
        packed.finish()?;
        // Do not use the handle that opened the empty object directory.
        let check = gix::open_opts(&bare, gix::open::Options::isolated().open_path_as_is(true))
            .map_err(git_err)?;
        use objs::Exists as _;
        for &(id, _) in writer.map.values() {
            if !check.objects.exists(id.as_ref()) {
                return Err(invalid("Git pack index omitted an exported object"));
            }
        }
    } else {
        // Ref readback alone does not prove that the loose objects exist.
        let objects = bare.join("objects");
        for (id, _) in writer.map.values() {
            let hex = id.to_string();
            let path = objects.join(&hex[..2]).join(&hex[2..]);
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(invalid("Git export loose object is not an ordinary file"));
            }
        }
    }
    drop(writer);
    drop(git);
    if reftable {
        reftable::migrate_fresh_export(&bare, &exported)?;
    }
    // Keep the fast default. Archival callers may flush all Git objects
    // and the final files or reftable layout before making them visible.
    if options.durable {
        sync_export_tree(&bare, refs.len(), object_budget)?;
    }
    before_publish();
    fs::remove_file(marker)?;
    #[cfg(unix)]
    fs::File::open(&bare)?.sync_all()?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    crate::io::move_directory_new(&bare, into)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    staging.close()?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = parent;
    Ok(GitExport {
        algorithm: options.algorithm.name(),
        head: head.as_str().to_owned(),
        branches,
        tags,
        objects: count,
        source_revision: source_revision.map(|id| id.to_string()),
        ref_storage: if reftable {
            Some("reftable")
        } else {
            pack_refs.then_some("packed-refs")
        },
        object_storage: use_pack.then_some("pack"),
    })
}

fn sync_export_tree(root: &Path, ref_count: usize, object_budget: usize) -> io::Result<()> {
    fn visit(dir: &Path, depth: usize, budget: &mut usize) -> io::Result<()> {
        if depth > 140 {
            return Err(invalid("Git export directory depth exceeds budget"));
        }
        for item in fs::read_dir(dir)? {
            let item = item?;
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| invalid("Git export directory entries exceed budget"))?;
            let kind = item.file_type()?;
            if kind.is_dir() {
                visit(&item.path(), depth + 1, budget)?;
            } else if kind.is_file() {
                // FlushFileBuffers requires a write-capable handle on Windows.
                #[cfg(windows)]
                fs::OpenOptions::new()
                    .write(true)
                    .open(item.path())?
                    .sync_all()?;
                #[cfg(not(windows))]
                fs::File::open(item.path())?.sync_all()?;
            } else {
                return Err(invalid(
                    "Git export contains an unexpected nonordinary entry",
                ));
            }
        }
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
    // At most 128 components per portable ref name, 256 object shards, and
    // only the known fresh Git administrative skeleton beyond those entries.
    let mut budget = object_budget.saturating_add(128 * ref_count + 1024);
    visit(root, 0, &mut budget)
}

pub fn mapped_object(repo: &Repository, oid: &str) -> io::Result<Option<(ObjectId, Kind)>> {
    use rusqlite::OptionalExtension;
    let id = GitId::from_hex(oid.as_bytes()).map_err(git_err)?;
    let algorithm = GitAlgorithm::from_hash(id.kind())?;
    let table = algorithm.map_table();
    let db = database(&repo.info().root.join(".ravel"), false)?;
    if !db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')",
            [table],
            |r| r.get::<_, bool>(0),
        )
        .map_err(sql_error)?
    {
        return Ok(None);
    }
    db.query_row(
        &format!("SELECT native_id,kind FROM {table} WHERE algorithm=?1 AND git_id=?2"),
        params![algorithm.name(), id.as_slice()],
        |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, u8>(1)?)),
    )
    .optional()
    .map_err(sql_error)?
    .map(|(id, kind)| {
        Ok((
            ObjectId(
                id.try_into()
                    .map_err(|_| invalid("invalid Git map object ID"))?,
            ),
            Kind::try_from(kind).map_err(io::Error::other)?,
        ))
    })
    .transpose()
}

/// An observed source object mapping, not a computed or guessed Git ID.
#[derive(Debug, Serialize)]
pub struct RecordedGitId {
    pub algorithm: &'static str,
    pub git: String,
    pub kind: u8,
}

/// Look up exact import/bridge records without producing Git objects or
/// requiring the original repository. Native-only commits have no records.
pub fn recorded_git_ids(repo: &Repository, native: ObjectId) -> io::Result<Vec<RecordedGitId>> {
    let mut db = crate::repository::database_read_only(&repo.info().root.join(".ravel"))?;
    let view = db.transaction().map_err(sql_error)?;
    let mut recorded = Vec::new();
    let mut common_kind = None;
    for algorithm in [GitAlgorithm::Sha1, GitAlgorithm::Sha256] {
        let table = algorithm.map_table();
        let exists = view
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')",
                [table],
                |r| r.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
        if !exists {
            continue;
        }
        let mut statement = view.prepare(
            &format!("SELECT git_id,kind FROM {table} WHERE algorithm=?1 AND native_id=?2 ORDER BY git_id")
        ).map_err(sql_error)?;
        let mut rows = statement
            .query(params![algorithm.name(), &native.0[..]])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let raw: Vec<u8> = row.get(0).map_err(sql_error)?;
            let id = GitId::try_from(raw.as_slice()).map_err(git_err)?;
            if id.is_null() || id.kind() != algorithm.hash() {
                return Err(invalid("recorded Git ID disagrees with its object format"));
            }
            let kind = Kind::try_from(row.get::<_, u8>(1).map_err(sql_error)?)
                .map_err(io::Error::other)?;
            if common_kind.is_some_and(|prior| prior != kind) {
                return Err(invalid(
                    "recorded Git IDs disagree on the native object kind",
                ));
            }
            common_kind = Some(kind);
            recorded.push(RecordedGitId {
                algorithm: algorithm.name(),
                git: id.to_string(),
                kind: kind as u8,
            });
        }
    }
    Ok(recorded)
}

fn git_edit(
    name: &str,
    target: gix::refs::Target,
    expected: gix::refs::transaction::PreviousValue,
) -> io::Result<gix::refs::transaction::RefEdit> {
    use gix::refs::transaction::{Change, LogChange, RefEdit};
    Ok(RefEdit {
        name: name.try_into().map_err(git_err)?,
        deref: false,
        change: Change::Update {
            log: LogChange::default(),
            expected,
            new: target,
        },
    })
}

#[cfg(test)]
fn read_native_refs(source: &Repository) -> io::Result<(BranchName, Vec<NativeRef>)> {
    read_native_refs_with_budget(source, MAX_REFS)
}

fn read_native_refs_with_budget(
    source: &Repository,
    budget: usize,
) -> io::Result<(BranchName, Vec<NativeRef>)> {
    let mut db = database(&source.info().root.join(".ravel"), false)?;
    let tx = db.transaction().map_err(sql_error)?;
    let head = crate::workspace::active_branch(&tx)?;
    if crate::refs::read_branch(&tx, &head)?.is_none() {
        return Err(invalid("cannot export an unborn active branch"));
    }
    let mut result = Vec::new();
    {
        let mut query = tx
            .prepare("SELECT namespace,name,object_id FROM refs ORDER BY namespace,name")
            .map_err(sql_error)?;
        let mut rows = query.query([]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if result.len() >= budget {
                return Err(invalid("native ref count exceeds Git export budget"));
            }
            let namespace = row.get::<_, String>(0).map_err(sql_error)?;
            let name = row.get::<_, String>(1).map_err(sql_error)?;
            let raw = row.get::<_, Vec<u8>>(2).map_err(sql_error)?;
            let id = ObjectId(
                raw.try_into()
                    .map_err(|_| invalid("malformed native ref"))?,
            );
            let (name, kind) = match namespace.as_str() {
                "branch" => {
                    name.parse::<BranchName>().map_err(io::Error::other)?;
                    (format!("refs/heads/{name}"), Kind::Commit)
                }
                "tag" => {
                    let tag = crate::tags::read_tag(
                        source,
                        &tx,
                        &name.parse().map_err(io::Error::other)?,
                    )?;
                    (
                        format!("refs/tags/{name}"),
                        if tag.annotation.is_some() {
                            Kind::Tag
                        } else {
                            Kind::Commit
                        },
                    )
                }
                _ => return Err(invalid("unsupported native ref namespace")),
            };
            result.push(NativeRef { name, id, kind });
        }
    }
    tx.commit().map_err(sql_error)?;
    Ok((head, result))
}

struct ExportWriter<'a> {
    packed: Option<packed_export::PackedExport>,
    preserve_device_names: bool,
    git: &'a gix::Repository,
    local: &'a Repository,
    map: HashMap<ObjectId, (GitId, Kind)>,
    large_bytes_left: Option<u64>,
    object_budget: usize,
    progress_observer: Option<fn(GitMigrationProgress)>,
}

impl ExportWriter<'_> {
    fn translate(&mut self, start: ObjectId, kind: Kind) -> io::Result<GitId> {
        let mut pending = vec![(start, kind, false)];
        let mut active = HashSet::new();
        while let Some((id, kind, finalizing)) = pending.pop() {
            if let Some(&(_, existing)) = self.map.get(&id) {
                if existing != kind {
                    return Err(invalid("native object is referenced with two kinds"));
                }
                continue;
            }
            if (!finalizing && self.map.len() + active.len() >= self.object_budget)
                || pending.len() > self.object_budget
            {
                return Err(invalid("native graph exceeds export work budget"));
            }
            if kind == Kind::Blob {
                let size = self.local.pool().blob_length(id)?;
                if size > MAX_OBJECT_BYTES {
                    let remaining = self
                        .large_bytes_left
                        .as_mut()
                        .ok_or_else(|| invalid("native Blob exceeds Git export size bound"))?;
                    *remaining = remaining.checked_sub(size).ok_or_else(|| {
                        invalid("Git large-Blob export exceeds the approved byte budget")
                    })?;
                }
                let exported = if let Some(packed) = self.packed.as_mut() {
                    packed.write_body(GitKind::Blob, size, |dst| {
                        self.local.pool().copy_blob_sized(id, size, dst)
                    })?
                } else if size > MAX_OBJECT_BYTES {
                    large_stream::export_blob(self.git, self.local, id, size)?
                } else {
                    let mut data = Vec::with_capacity(size as usize);
                    self.local.pool().copy_blob(id, &mut data)?;
                    self.git.write_blob(data).map_err(git_err)?.detach()
                };
                self.map.insert(id, (exported, kind));
                self.observe_frontier();
                continue;
            }
            let metadata = self.local.pool().get_metadata(id, kind)?;
            if finalizing {
                let oid = self.finalize(metadata)?;
                self.map.insert(id, (oid, kind));
                active.remove(&id);
                self.observe_frontier();
            } else {
                if !active.insert(id) {
                    return Err(invalid("native graph contains a cycle"));
                }
                pending.push((id, kind, true));
                let child = native_children(metadata)?;
                if pending.len() + child.len() > self.object_budget {
                    return Err(invalid("Git export dependency queue exceeds budget"));
                }
                pending.extend(child.into_iter().rev().map(|(id, kind)| (id, kind, false)));
            }
        }
        self.mapped(start, kind)
    }

    fn observe_frontier(&self) {
        let mapped_objects = self.map.len();
        if let Some(report) = self
            .progress_observer
            .filter(|_| mapped_objects % 16_384 == 0)
        {
            report(GitMigrationProgress {
                phase: GitMigrationPhase::Translating,
                mapped_objects,
            });
        }
    }

    fn mapped(&self, id: ObjectId, kind: Kind) -> io::Result<GitId> {
        self.map
            .get(&id)
            .filter(|&&(_, actual)| actual == kind)
            .map(|&(id, _)| id)
            .ok_or_else(|| invalid("missing translated native dependency"))
    }

    fn write_metadata(&mut self, object: impl WriteTo) -> io::Result<GitId> {
        match self.packed.as_mut() {
            Some(packed) => {
                let mut raw = Vec::new();
                object.write_to(&mut raw)?;
                packed.write_body(object.kind(), raw.len() as u64, |dst| dst.write_all(&raw))
            }
            None => Ok(self.git.write_object(object).map_err(git_err)?.detach()),
        }
    }

    fn finalize(&mut self, metadata: MetadataObject) -> io::Result<GitId> {
        match metadata {
            MetadataObject::Commit(commit) => {
                let tree = self.mapped(commit.root, Kind::Tree)?;
                let parents = commit
                    .parents
                    .iter()
                    .map(|&id| self.mapped(id, Kind::Commit))
                    .collect::<io::Result<_>>()?;
                if let Some(witness) = &commit.git_witness {
                    if tree.as_bytes().len() != witness.source_id.len() {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "preserved Git commit metadata requires export using its original Git object format",
                        ));
                    }
                }
                let written = self.write_metadata(git_commit(&commit, tree, parents)?)?;
                if commit
                    .git_witness
                    .as_ref()
                    .is_some_and(|witness| written.as_bytes() != witness.source_id)
                {
                    return Err(invalid(
                        "preserved Git metadata did not reconstruct its original commit",
                    ));
                }
                Ok(written)
            }
            MetadataObject::Tree(items) => {
                let mut entries = Vec::with_capacity(items.len());
                for item in items {
                    let name = utf8(&item.name)?;
                    if name.contains('/') {
                        return Err(invalid("native tree has a non-component name"));
                    }
                    git_history_component(name, self.preserve_device_names)?;
                    let oid = if item.mode == Mode::Gitlink {
                        let pin = gitlinks::read_gitlink(self.local, item.child)?;
                        if pin.kind() != self.git.object_hash() {
                            return Err(invalid(
                                "Git submodule pointers require export in their original Git object format",
                            ));
                        }
                        pin
                    } else {
                        self.mapped(
                            item.child,
                            if item.mode == Mode::Directory {
                                Kind::Tree
                            } else {
                                Kind::Blob
                            },
                        )?
                    };
                    entries.push(objs::tree::Entry {
                        mode: git_mode(item.mode).into(),
                        filename: item.name.into(),
                        oid,
                    });
                }
                entries.sort();
                self.write_metadata(objs::Tree { entries })
            }
            MetadataObject::Tag(tag) => {
                let target = self.mapped(tag.target, tag.target_kind)?;
                if tag
                    .git_signature
                    .as_ref()
                    .is_some_and(|sig| sig.source_id.len() != target.as_bytes().len())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "signed Git tag requires export using its original Git object format",
                    ));
                }
                let written = self.write_metadata(git_tag(&tag, target))?;
                if tag
                    .git_signature
                    .as_ref()
                    .is_some_and(|sig| written.as_bytes() != sig.source_id)
                {
                    return Err(invalid(
                        "preserved Git signature did not reconstruct its original tag",
                    ));
                }
                Ok(written)
            }
        }
    }
}

fn native_children(item: MetadataObject) -> io::Result<Vec<(ObjectId, Kind)>> {
    match item {
        MetadataObject::Commit(commit) => {
            let mut result = vec![(commit.root, Kind::Tree)];
            result.extend(commit.parents.into_iter().map(|id| (id, Kind::Commit)));
            Ok(result)
        }
        MetadataObject::Tree(items) => Ok(items
            .into_iter()
            .filter(|item| item.mode != Mode::Gitlink)
            .map(|item| {
                (
                    item.child,
                    if item.mode == Mode::Directory {
                        Kind::Tree
                    } else {
                        Kind::Blob
                    },
                )
            })
            .collect()),
        MetadataObject::Tag(tag) => Ok(vec![(tag.target, tag.target_kind)]),
    }
}

#[cfg(test)]
mod preflight_tests {
    use super::*;

    #[test]
    fn disposable_git_check_bounds_input_and_cleans_scratch_on_refusal() {
        let t = tempfile::tempdir().unwrap();
        let native = t.path().join("native");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        fs::write(native.join("file"), b"ordinary source").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let main = "main".parse().unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1_760_000_000,
                offset_minutes: 0,
            },
            b"fixture".to_vec(),
        )
        .unwrap();
        let git = t.path().join("source.git");
        export(&repo, &git).unwrap();
        let scratch = t.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let small = [
            (
                ImportLimits {
                    objects: 1,
                    ..NORMAL_IMPORT
                },
                "dependency queue exceeds budget",
            ),
            (
                ImportLimits {
                    objects: 2,
                    ..NORMAL_IMPORT
                },
                "dependency queue exceeds budget",
            ),
            (
                ImportLimits {
                    total_bytes: Some(1),
                    ..NORMAL_IMPORT
                },
                "decoded input budget",
            ),
        ];
        for (limits, reason) in small {
            let error = check_limited(&git, None, Some(&scratch), limits).unwrap_err();
            assert!(
                error.to_string().contains(reason),
                "expected {reason}: {error}"
            );
            assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        }
        // Finalizing an already admitted tree or commit does not charge another object.
        let exactly_three = check_limited(
            &git,
            None,
            Some(&scratch),
            ImportLimits {
                objects: 3,
                ..NORMAL_IMPORT
            },
        )
        .unwrap();
        assert_eq!(exactly_three.selection.mapped_objects, 3);
        assert!(exactly_three.exact_ref_roundtrip);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

        let checked = check_roundtrip(&git, None, Some(&scratch)).unwrap();
        assert!(checked.exact_ref_roundtrip);
        assert_eq!(checked.selection.head, "main");
        assert_eq!(checked.verified_native_objects.blobs, 1);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod unpublished_import_tests {
    use super::*;
    use std::process::Command;

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn grouped_git_import_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_GROUPED_GIT_IMPORT_SOURCE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_GROUPED_GIT_IMPORT_DESTINATION").unwrap();
        import_preserving_metadata(
            Path::new(&source),
            Path::new(&into),
            None,
            GitImportOptions {
                compact_blobs: true,
                group_metadata: true,
                ..Default::default()
            },
        )
        .unwrap();
        panic!("grouped Git import did not reach its process cut");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn direct_grouped_git_import_never_publishes_before_its_verified_floor() {
        let dir = tempfile::tempdir().unwrap();
        let native = dir.path().join("native");
        fs::create_dir(&native).unwrap();
        let source = Repository::initialize(&native).unwrap();
        let mut paths = Vec::new();
        for i in 0..515 {
            let directory = format!("part-{i:04}");
            let file = format!("{directory}/item-{i:04}");
            fs::create_dir(native.join(&directory)).unwrap();
            fs::write(native.join(&file), b"shared test content").unwrap();
            paths.push(file.parse().unwrap());
        }
        source.stage_files(paths).unwrap();
        let main = "main".parse().unwrap();
        let tip = source
            .commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 100,
                    offset_minutes: 0,
                },
                b"large exact group".to_vec(),
            )
            .unwrap();
        let git = dir.path().join("bare.git");
        export(&source, &git).unwrap();
        let dest = dir.path().join("grouped");
        for cut in ["git-grouped-before-fence", "before-directory"] {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "git_exchange::unpublished_import_tests::grouped_git_import_cut_child",
                ])
                .env("RAVEL_GROUPED_GIT_IMPORT_SOURCE", &git)
                .env("RAVEL_GROUPED_GIT_IMPORT_DESTINATION", &dest)
                .env("RAVEL_TEST_BUNDLE_CUT", cut)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(81));
            assert!(!dest.exists());
        }
        let report = import_preserving_metadata(
            &git,
            &dest,
            None,
            GitImportOptions {
                compact_blobs: true,
                group_metadata: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.grouped_metadata.unwrap().records >= 515);
        let restored = Repository::open(&dest).unwrap();
        assert_eq!(restored.read_branch(&main).unwrap(), Some(tip));
        restored.verify(true).unwrap();
    }

    #[test]
    fn import_ready_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_GIT_IMPORT_SOURCE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_GIT_IMPORT_DESTINATION").unwrap();
        import_selection_with(
            Path::new(&source),
            Path::new(&into),
            None,
            NORMAL_IMPORT,
            false,
            || {
                std::process::exit(79);
            },
        )
        .unwrap();
        panic!("Git import did not reach the pre-ready transaction boundary");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn populated_import_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_GIT_POPULATED_SOURCE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_GIT_POPULATED_DESTINATION").unwrap();
        if std::env::var("RAVEL_GIT_TEST_PACKED").as_deref() == Ok("1") {
            import_preserving_metadata(
                Path::new(&source),
                Path::new(&into),
                None,
                GitImportOptions {
                    checkout: true,
                    compact_blobs: true,
                    ..Default::default()
                },
            )
            .unwrap();
        } else {
            import_checkout(Path::new(&source), Path::new(&into), None).unwrap();
        }
        panic!("populated import did not reach its process cut");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn populated_import_does_not_publish_during_file_or_directory_cut() {
        let t = tempfile::tempdir().unwrap();
        let native = t.path().join("source");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        fs::create_dir(native.join("sub")).unwrap();
        fs::write(native.join("sub/file"), b"verified").unwrap();
        repo.stage_files(vec!["sub/file".parse().unwrap()]).unwrap();
        let main = "main".parse().unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"Import cut".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 100,
                offset_minutes: 0,
            },
            b"fixture".to_vec(),
        )
        .unwrap();
        let git = t.path().join("bare.git");
        export(&repo, &git).unwrap();
        let into = t.path().join("recovered");
        for (packed, env, value, code) in [
            ("0", "RAVEL_MATERIALIZE_TEST_CUT", "1", 91),
            ("0", "RAVEL_TEST_BUNDLE_CUT", "before-directory", 81),
            ("1", "RAVEL_TEST_BUNDLE_CUT", "git-compact-before-fence", 81),
            ("1", "RAVEL_TEST_BUNDLE_CUT", "before-directory", 81),
        ] {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "git_exchange::unpublished_import_tests::populated_import_cut_child",
                ])
                .env("RAVEL_GIT_POPULATED_SOURCE", &git)
                .env("RAVEL_GIT_POPULATED_DESTINATION", &into)
                .env("RAVEL_GIT_TEST_PACKED", packed)
                .env(env, value)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(code));
            assert!(!into.exists());
        }
        assert!(
            import_checkout(&git, &into, None)
                .unwrap()
                .worktree_materialized
        );
        let recovered = Repository::open(&into).unwrap();
        assert!(recovered.workspace_status(true).unwrap().is_empty());
        assert_eq!(fs::read(into.join("sub/file")).unwrap(), b"verified");
    }

    #[test]
    fn imported_refs_are_not_openable_or_promotable_across_a_readiness_cut() {
        let t = tempfile::tempdir().unwrap();
        let native = t.path().join("native");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        fs::write(native.join("src"), b"verified history\n").unwrap();
        repo.stage_files(vec!["src".parse().unwrap()]).unwrap();
        let main = "main".parse().unwrap();
        let tip = repo
            .commit_staged(
                &main,
                Identity {
                    name: b"Import Cut".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 100,
                    offset_minutes: 0,
                },
                b"exact import fixture".to_vec(),
            )
            .unwrap();
        let git = t.path().join("bare.git");
        export(&repo, &git).unwrap();
        let unready = t.path().join("interrupted");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_exchange::unpublished_import_tests::import_ready_cut_child",
            ])
            .env("RAVEL_GIT_IMPORT_SOURCE", &git)
            .env("RAVEL_GIT_IMPORT_DESTINATION", &unready)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(79));
        let db = database(&unready.join(".ravel"), false).unwrap();
        assert!(
            db.query_row("SELECT EXISTS(SELECT 1 FROM refs)", [], |row| row
                .get::<_, bool>(0))
                .unwrap()
        );
        assert!(Repository::open(&unready).is_err());
        assert!(Repository::initialize(&unready).is_err());
        assert!(!unready.join(".ravel/READY").exists());

        let retry = t.path().join("retry");
        let result = import(&git, &retry).unwrap();
        assert_eq!(result.branches, 1);
        let imported = Repository::open(&retry).unwrap();
        assert_eq!(imported.read_branch(&main).unwrap(), Some(tip));
        imported.verify(true).unwrap();
        let exported = t.path().join("roundtrip.git");
        export(&imported, &exported).unwrap();
        assert!(
            read_source_refs(&open_local(&git).unwrap()).unwrap()
                == read_source_refs(&open_local(&exported).unwrap()).unwrap()
        );
    }
}

#[cfg(test)]
mod export_publication_tests {
    use super::*;
    use std::process::Command;

    fn fixture(root: &Path) -> (Repository, ObjectId) {
        fs::create_dir(root).unwrap();
        let repo = Repository::initialize(root).unwrap();
        fs::write(
            root.join("tracked"),
            b"bare export from a verified commit\n",
        )
        .unwrap();
        repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
        let tip = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Publication Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 5678,
                    offset_minutes: 0,
                },
                b"git cut fixture".to_vec(),
            )
            .unwrap();
        (repo, tip)
    }

    #[test]
    fn export_publish_cut_child() {
        let Some(native) = std::env::var_os("RAVEL_GIT_EXPORT_CUT_SOURCE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_GIT_EXPORT_CUT_DESTINATION").unwrap();
        let repo = Repository::open(Path::new(&native)).unwrap();
        let (head, refs) = read_native_refs(&repo).unwrap();
        export_refs_with(
            &repo,
            Path::new(&into),
            &head,
            refs,
            None,
            GitExportOptions {
                durable: true,
                packed: std::env::var_os("RAVEL_GIT_EXPORT_CUT_PACKED").is_some(),
                ..GitExportOptions::default()
            },
            || {
                std::process::exit(83);
            },
        )
        .unwrap();
        panic!("export publication boundary not reached");
    }

    #[test]
    fn packed_export_matches_loose_without_a_git_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let (native, _) = fixture(&tmp.path().join("native"));
        for algorithm in [GitAlgorithm::Sha1, GitAlgorithm::Sha256] {
            let loose = tmp.path().join(format!("loose-{}", algorithm.name()));
            let packed = tmp.path().join(format!("pack-{}", algorithm.name()));
            let restore = tmp.path().join(format!("restore-{}", algorithm.name()));
            let ordinary = GitExportOptions {
                algorithm,
                ..GitExportOptions::default()
            };
            export_with_options(&native, &loose, ordinary).unwrap();
            let report = export_with_options(
                &native,
                &packed,
                GitExportOptions {
                    packed: true,
                    durable: true,
                    ..ordinary
                },
            )
            .unwrap();
            assert_eq!(report.object_storage, Some("pack"));
            let a = open_local(&loose).unwrap();
            let b = open_local(&packed).unwrap();
            assert!(read_source_refs(&a).unwrap() == read_source_refs(&b).unwrap());
            let mut files = fs::read_dir(packed.join("objects/pack"))
                .unwrap()
                .map(|entry| entry.unwrap().path().extension().unwrap().to_owned())
                .collect::<Vec<_>>();
            files.sort();
            assert_eq!(files, ["idx", "pack"]);
            assert_eq!(fs::read_dir(packed.join("objects")).unwrap().count(), 2);
            let receipt = import_checkout(&packed, &restore, None).unwrap();
            let returned = Repository::open(&restore).unwrap();
            assert_eq!(receipt.mapped_objects, 3);
            returned.verify(true).unwrap();
            assert_eq!(
                fs::read(restore.join("tracked")).unwrap(),
                fs::read(native.info().root.join("tracked")).unwrap()
            );
            if Command::new("git")
                .arg("--version")
                .output()
                .is_ok_and(|r| r.status.success())
            {
                let strict = Command::new("git")
                    .arg("--git-dir")
                    .arg(&packed)
                    .args(["fsck", "--strict", "--full"])
                    .output()
                    .unwrap();
                assert!(
                    strict.status.success(),
                    "{}",
                    String::from_utf8_lossy(&strict.stderr)
                );
            }
        }
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn packed_export_process_cut_is_private_and_retries_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("source");
        let (repo, _) = fixture(&root);
        let output = tmp.path().join("packed.git");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_exchange::export_publication_tests::export_publish_cut_child",
            ])
            .env("RAVEL_GIT_EXPORT_CUT_SOURCE", &root)
            .env("RAVEL_GIT_EXPORT_CUT_DESTINATION", &output)
            .env("RAVEL_GIT_EXPORT_CUT_PACKED", "1")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(83));
        assert!(!output.exists());
        let options = GitExportOptions {
            packed: true,
            ..GitExportOptions::default()
        };
        export_with_options(&repo, &output, options).unwrap();
        assert!(output.is_dir() && !output.join(EXPORT_INCOMPLETE).exists());
        let restored = tmp.path().join("restored");
        import(&output, &restored).unwrap();
        Repository::open(&restored).unwrap().verify(true).unwrap();
    }

    #[test]
    fn git_output_cut_does_not_offer_an_incomplete_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("source");
        let (repo, tip) = fixture(&root);
        let output = tmp.path().join("out.git");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_exchange::export_publication_tests::export_publish_cut_child",
            ])
            .env("RAVEL_GIT_EXPORT_CUT_SOURCE", &root)
            .env("RAVEL_GIT_EXPORT_CUT_DESTINATION", &output)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(83));

        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let leftover = {
            assert!(!output.exists());
            let stage = fs::read_dir(tmp.path())
                .unwrap()
                .map(Result::unwrap)
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".ravel-git-export-")
                })
                .unwrap();
            stage.path().join("bare")
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let leftover = output.clone();
        assert!(leftover.join(EXPORT_INCOMPLETE).is_file());
        // The Git refs are already present in the interruption fixture.
        let git = gix::open_opts(&leftover, gix::open::Options::isolated()).unwrap();
        assert_eq!(read_source_refs(&git).unwrap().branch.len(), 1);
        let not_opened = tmp.path().join("should-not-be-created");
        let error = import(&leftover, &not_opened).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(!not_opened.exists());

        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let retry = output;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let retry = tmp.path().join("retry.git");
        export_with_options(
            &repo,
            &retry,
            GitExportOptions {
                durable: true,
                ..GitExportOptions::default()
            },
        )
        .unwrap();
        assert!(!retry.join(EXPORT_INCOMPLETE).exists());
        let native = tmp.path().join("roundtrip");
        import(&retry, &native).unwrap();
        let reopened = Repository::open(&native).unwrap();
        assert_eq!(
            reopened.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(tip)
        );
        reopened.verify(true).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn atomic_git_publish_does_not_replace_a_racing_empty_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _) = fixture(&tmp.path().join("source"));
        let output = tmp.path().join("competing.git");
        let (head, refs) = read_native_refs(&repo).unwrap();
        let error = export_refs_with(
            &repo,
            &output,
            &head,
            refs,
            None,
            GitExportOptions::default(),
            || {
                fs::create_dir(&output).unwrap();
            },
        )
        .unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
            ),
            "{error}"
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}
