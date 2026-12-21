//! An explicit, independently editable slice of an immutable revision.
//! Absence is never inferred outside the recorded scope; an ordinary
//! native patch remains the only bridge to a recipient's staged index.
use super::*;
use crate::{
    format::{Commit, Identity, MetadataObject},
    path::PathScope,
    status::compare_file,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{fs, path::PathBuf};
use uuid::Uuid;

mod proof;

const MARKER: &str = "selection.json";
const WORK: &str = "files";
const MAX_SCANNED: usize = 1_000_000;
const SCAN_PATH_BYTES: usize = 128 << 20;
const MARKER_BYTES: u64 = 256 << 10;

#[derive(Debug, Serialize)]
pub struct EditSlice {
    pub id: String,
    pub repository: Uuid,
    pub base: String,
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub absent_paths: Vec<String>,
    pub portable_metadata_bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    schema: u8,
    repository: Uuid,
    base: String,
    paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    absent_paths: Vec<String>,
}

pub(super) struct ExpectedComponentSlice<'a> {
    pub repository: Uuid,
    pub base: &'a str,
    pub paths: &'a [String],
    pub absent_paths: &'a [String],
}

#[derive(Clone, Copy, Default)]
pub struct EditCaptureOptions {
    pub include_removals: bool,
    pub compact: bool,
    pub topology: bool,
}

impl Repository {
    /// Materialize just the admitted files into a new, unregistered slice.
    pub fn create_edit_slice(
        &self,
        revision: &Revision,
        paths: &[RepoPath],
        into: &Path,
        portable: bool,
    ) -> io::Result<EditSlice> {
        let scope = PathScope::new(paths, "edit slice requires 1–32 exact path roots")?;
        self.create_edit_slice_from_scope(revision, &scope, into, portable, false)
    }

    /// Additionally reserve exact prospective file names under existing directories.
    pub fn create_edit_slice_with_absent_paths(
        &self,
        revision: &Revision,
        paths: &[RepoPath],
        into: &Path,
        portable: bool,
    ) -> io::Result<EditSlice> {
        let scope = PathScope::new(paths, "edit slice requires 1–32 exact path roots")?;
        self.create_edit_slice_from_scope(revision, &scope, into, portable, true)
    }

    /// A text manifest uses the same exact scope as direct selectors.
    pub fn create_edit_slice_manifest(
        &self,
        revision: &Revision,
        manifest: impl io::BufRead,
        manifest_bytes: u64,
        into: &Path,
        portable: bool,
        allow_missing: bool,
    ) -> io::Result<EditSlice> {
        let scope = PathScope::from_manifest(manifest, manifest_bytes)?;
        self.create_edit_slice_from_scope(revision, &scope, into, portable, allow_missing)
    }

    pub(super) fn create_edit_slice_from_scope(
        &self,
        revision: &Revision,
        scope: &PathScope,
        into: &Path,
        portable: bool,
        allow_missing: bool,
    ) -> io::Result<EditSlice> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return invalid("edit slices require atomic new-directory publication");
        }
        let selected = scope.roots().iter().cloned().collect::<Vec<_>>();
        let revision = self.inspect_revision(revision)?;
        let base = revision.id;
        let absent = absent_roots(self, revision.commit.root, scope)?;
        if !allow_missing && !absent.is_empty() {
            return invalid(
                "edit slice path is missing; reserve exact additions with --allow-missing",
            );
        }
        verify_slice_files(
            &self.commit_files_under(Some(base), scope.roots())?,
            &absent,
        )?;
        let present = PathScope::normalize(
            selected
                .iter()
                .filter(|path| !absent.contains(*path))
                .cloned()
                .collect(),
        );
        let path = private_destination(into)?;
        if path.starts_with(&self.info().root) {
            return invalid("edit slice must be outside the source worktree");
        }
        let selected_marker = Selection {
            schema: if absent.is_empty() { 1 } else { 2 },
            repository: self.info().id,
            base: base.to_string(),
            paths: selected.iter().map(|p| p.as_str().to_owned()).collect(),
            absent_paths: absent.iter().map(|p| p.as_str().to_owned()).collect(),
        };
        let raw = serde_json::to_vec(&selected_marker).map_err(io::Error::other)?;
        if raw.len() as u64 > MARKER_BYTES {
            return invalid("edit slice selection exceeds its metadata byte budget");
        }
        let id = crate::object::blob_id(&raw);
        let portable_metadata_bytes = bundle::restore_new(
            &path,
            |private| {
                let work = private.join(WORK);
                if present.roots().is_empty() {
                    fs::create_dir(&work)?;
                } else {
                    self.materialize_edit_scope(&Revision::Commit(base), &work, &present)?;
                }
                if !absent.is_empty() {
                    prepare_reserved_parents(&work, &absent)?;
                }
                crate::io::publish_new(&private.join(MARKER), &raw)?;
                portable
                    .then(|| proof::write(self, base, scope, private))
                    .transpose()
            },
            || {},
        )?;
        Ok(EditSlice {
            id: id.to_string(),
            repository: selected_marker.repository,
            base: selected_marker.base,
            paths: selected_marker.paths,
            absent_paths: selected_marker.absent_paths,
            portable_metadata_bytes,
        })
    }

    /// Package the slice's explicit edits without changing either worktree
    /// or publishing a revision. A deterministic synthetic result Commit
    /// identifies the patch but is created only in private scratch.
    pub fn capture_edit_slice(
        &self,
        slice: &Path,
        expected_slice: ObjectId,
        into: &Path,
        include_removals: bool,
        compressed: bool,
    ) -> io::Result<PatchReceipt> {
        Self::capture_slice(
            Some(self),
            slice,
            expected_slice,
            into,
            EditCaptureOptions {
                include_removals,
                compact: compressed,
                topology: false,
            },
        )
    }

    /// Capture from an independently pinned slice and its exact metadata witness.
    /// No original repository, working copy, or network is needed.
    pub fn capture_portable_slice(
        slice: &Path,
        expected_slice: ObjectId,
        into: &Path,
        include_removals: bool,
        compressed: bool,
    ) -> io::Result<PatchReceipt> {
        Self::capture_slice(
            None,
            slice,
            expected_slice,
            into,
            EditCaptureOptions {
                include_removals,
                compact: compressed,
                topology: false,
            },
        )
    }

    /// Capture a pinned slice with an explicit immutable topology policy.
    pub fn capture_slice_with_options(
        source: Option<&Self>,
        slice: &Path,
        expected_slice: ObjectId,
        into: &Path,
        options: EditCaptureOptions,
    ) -> io::Result<PatchReceipt> {
        Self::capture_slice(source, slice, expected_slice, into, options)
    }

    fn capture_slice(
        source: Option<&Self>,
        slice: &Path,
        expected_slice: ObjectId,
        into: &Path,
        options: EditCaptureOptions,
    ) -> io::Result<PatchReceipt> {
        let capsule = fs::canonicalize(slice)?;
        if source.is_some_and(|repo| capsule.starts_with(&repo.info().root)) {
            return invalid("edit slice must be outside the source worktree");
        }
        let destination = private_destination(into)?;
        if destination.starts_with(&capsule)
            || source.is_some_and(|repo| destination.starts_with(repo.info().root.join(".ravel")))
        {
            return invalid("captured patch must be outside the slice and repository metadata");
        }
        require_new_patch(&destination)?;
        let root = Dir::open_ambient_dir(&capsule, ambient_authority())?;
        Self::capture_from_dir(source, &root, expected_slice, &destination, options, None)?
            .ok_or_else(|| invalid_error("edit slice contains no changes"))
    }

    pub(super) fn capture_from_dir(
        source: Option<&Self>,
        root: &Dir,
        expected_slice: ObjectId,
        destination: &Path,
        options: EditCaptureOptions,
        component: Option<ExpectedComponentSlice<'_>>,
    ) -> io::Result<Option<PatchReceipt>> {
        let mut flags = OpenOptions::new();
        flags.read(true).follow(FollowSymlinks::No);
        if !root.symlink_metadata(MARKER)?.is_file() {
            return invalid("edit slice selection must be an ordinary file");
        }
        let raw = crate::io::read_bounded(root.open_with(MARKER, &flags)?, MARKER_BYTES)?;
        if crate::object::blob_id(&raw) != expected_slice {
            return invalid(
                "edit slice selection does not match the independently expected slice ID",
            );
        }
        let marker: Selection = serde_json::from_slice(&raw).map_err(io::Error::other)?;
        crate::io::require_canonical_json(&marker, &raw, "edit slice selection is not canonical")?;
        if !matches!(
            (marker.schema, marker.absent_paths.is_empty()),
            (1, true) | (2, false)
        ) || source.is_some_and(|repo| marker.repository != repo.info().id)
        {
            return invalid("edit slice belongs to another source repository");
        }
        if component.is_some_and(|row| {
            row.repository != marker.repository
                || row.base != marker.base
                || row.paths != marker.paths
                || row.absent_paths != marker.absent_paths
        }) {
            return invalid("component edit slice differs from its pinned Project selection");
        }
        let base = marker.base.parse::<ObjectId>().map_err(io::Error::other)?;
        if base.to_string() != marker.base {
            return invalid("edit slice base must be a canonical native Commit ID");
        }
        let paths = marker
            .paths
            .iter()
            .map(|p| p.parse::<RepoPath>().map_err(io::Error::other))
            .collect::<io::Result<Vec<_>>>()?;
        let scope = PathScope::normalize(paths.clone());
        if paths.is_empty() || !scope.roots().iter().eq(paths.iter()) {
            return invalid("edit slice path roots are not canonical");
        }
        let witness;
        let baseline_repo = if let Some(source) = source {
            source
        } else {
            witness = tempfile::tempdir()?;
            &proof::read(root, base, &scope, witness.path())?
        };
        let baseline = crate::history::load_commit(baseline_repo, base)?;
        let absent = absent_roots(baseline_repo, baseline.root, &scope)?;
        if !absent
            .iter()
            .map(RepoPath::as_str)
            .eq(marker.absent_paths.iter().map(String::as_str))
        {
            return invalid("edit slice reservation does not match exact base absence");
        }
        let before = baseline_repo.commit_files_under(Some(base), scope.roots())?;
        verify_slice_files(&before, &absent)?;
        let work = root.open_dir_nofollow(WORK)?;
        let mut inventory = Inventory {
            track_empty: options.topology,
            ..Inventory::default()
        };
        scan(&work, "", &scope, &absent, &mut inventory, 0)?;
        if options.topology
            && inventory.empty_directories.iter().any(|empty| {
                before.contains_key(empty.as_str())
                    || empty
                        .match_indices('/')
                        .any(|(cut, _)| before.contains_key(&empty[..cut]))
            })
        {
            return invalid("topology capture cannot expand a file into empty directories");
        }
        let selection = inventory.paths;
        let removed = before
            .keys()
            .filter(|path| !selection.contains(*path))
            .cloned()
            .collect::<Vec<_>>();
        if !options.include_removals && !removed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} admitted paths are missing; pass --include-removals to capture deletions",
                    removed.len()
                ),
            ));
        }
        if removed.len() > MAX_PATHS {
            return invalid("edit slice removals exceed the patch path budget");
        }
        let scratch = tempfile::tempdir()?;
        let stage = Repository::initialize(scratch.path())?;
        let mut after = before.clone();
        let mut changes = Vec::new();
        for path in selection {
            let previous = before.get(&path).copied();
            if let Some(same) = previous {
                if compare_file(&work, &path, same)?.is_none() {
                    continue;
                }
            }
            let mut incoming = index::capture_file_from(&work, stage.pool(), path)?;
            if cfg!(windows) {
                if let Some((logical, _)) = previous {
                    incoming.mode = logical;
                }
            }
            if previous == Some((incoming.mode, incoming.id)) {
                continue;
            }
            if changes.len() + removed.len() >= MAX_PATHS {
                return invalid("edit slice changes exceed the patch path budget");
            }
            after.insert(incoming.path.clone(), (incoming.mode, incoming.id));
            changes.push(incoming);
        }
        for path in &removed {
            after.remove(path);
        }
        if changes.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        let root =
            baseline_repo.edit_tree_in(stage.pool(), Some(baseline.root), changes, removed)?;
        let identity = Identity {
            name: b"Ravel edit slice".to_vec(),
            email: b"edit-slice@ravel.invalid".to_vec(),
            seconds: 0,
            offset_minutes: 0,
        };
        let target = stage.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: vec![base],
            author: identity.clone(),
            committer: identity,
            message: b"Synthetic edit slice result; not a published revision".to_vec(),
        }))?;
        let mut rows = Vec::new();
        for (path, delta) in patch_between(&before, &after, options.topology)? {
            let (previous, next) = match delta {
                Transition::Add { new } => (None, Some(new)),
                Transition::Remove { old } => (Some(old), None),
                Transition::Replace { old, new } => (Some(old), Some(new)),
            };
            if let (Some(source), Some((_, id))) = (source, previous) {
                source.pool().verify_blob(id)?;
            }
            rows.push(Row {
                path: path.as_str().to_owned(),
                before: previous.map(NodeRecord::new),
                after: next.map(NodeRecord::new),
            });
        }
        let mut tree_preimages = Vec::new();
        if options.topology {
            let mut checked = BTreeSet::new();
            for row in rows.iter().filter(|row| row.before.is_none()) {
                let path = row.path.parse::<RepoPath>().map_err(io::Error::other)?;
                if let Some((Mode::Directory, tree)) =
                    crate::restore::tree_entry(baseline_repo, baseline.root, &path)?
                {
                    verify_representable_tree(baseline_repo, tree, &mut checked)?;
                    tree_preimages.push(TreeBefore {
                        path: row.path.clone(),
                        tree: tree.to_string(),
                    });
                }
            }
        }
        let patch = stage.publish_patch_header(
            Header {
                from: base.to_string(),
                to: target.to_string(),
                topology: options.topology,
                tree_preimages,
                rows,
            },
            destination,
            options.compact,
            None,
        )?;
        drop(stage);
        drop(scratch);
        Ok(Some(patch))
    }
}

fn prepare_reserved_parents(work: &Path, absent: &BTreeSet<RepoPath>) -> io::Result<()> {
    let directories: BTreeSet<_> = absent
        .iter()
        .flat_map(|path| {
            let name = path.as_str();
            name.match_indices('/').map(move |(cut, _)| &name[..cut])
        })
        .collect();
    for parent in &directories {
        let path = work.join(parent);
        match fs::create_dir(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => (),
            Err(error) => return Err(error),
        }
    }
    for directory in directories.into_iter().rev() {
        crate::io::sync_directory(&work.join(directory))?;
    }
    crate::io::sync_directory(work)
}

fn verify_slice_files(
    files: &BTreeMap<RepoPath, (Mode, ObjectId)>,
    absent: &BTreeSet<RepoPath>,
) -> io::Result<()> {
    if (files.is_empty() && absent.is_empty())
        || !files
            .values()
            .all(|(mode, _)| matches!(mode, Mode::File | Mode::Executable))
    {
        return invalid("edit slice requires ordinary files or exactly reserved additions");
    }
    Ok(())
}

fn absent_roots(
    repo: &Repository,
    root: ObjectId,
    scope: &PathScope,
) -> io::Result<BTreeSet<RepoPath>> {
    let requested: Vec<_> = scope.roots().iter().collect();
    let locations = crate::restore::tree_entries(repo, root, &requested)?;
    let absent: BTreeSet<_> = requested
        .into_iter()
        .zip(locations)
        .filter_map(|(path, found)| found.is_none().then_some(path.clone()))
        .collect();
    if absent.is_empty() {
        return Ok(absent);
    }
    let mut parents = BTreeMap::<Option<RepoPath>, Vec<&str>>::new();
    for path in &absent {
        let (parent, leaf) = path
            .as_str()
            .rsplit_once('/')
            .map_or((None, path.as_str()), |(dir, leaf)| (Some(dir), leaf));
        let parent = parent
            .map(|dir| dir.parse::<RepoPath>().map_err(io::Error::other))
            .transpose()?;
        parents.entry(parent).or_default().push(leaf);
    }
    let directories: Vec<_> = parents.keys().flatten().collect();
    let pins = crate::restore::tree_entries(repo, root, &directories)?;
    let mut by_id = directories.into_iter().zip(pins);
    for (parent, leaves) in &parents {
        let tree = if let Some(parent) = parent {
            let Some((actual, Some((Mode::Directory, id)))) = by_id.next() else {
                return invalid("a reserved edit path needs an existing ordinary parent directory");
            };
            if actual != parent {
                return invalid("reserved edit parent order is inconsistent");
            }
            id
        } else {
            root
        };
        let mut folded = BTreeSet::new();
        for leaf in leaves {
            if !folded.insert(crate::path::portable_spelling(leaf)) {
                return invalid("reserved edit paths have portable case aliases");
            }
        }
        let MetadataObject::Tree(entries) = repo.pool().get_metadata(tree, Kind::Tree)? else {
            return invalid("reserved edit parent is not a Tree");
        };
        if entries.iter().any(|entry| {
            std::str::from_utf8(&entry.name)
                .is_ok_and(|name| folded.contains(&crate::path::portable_spelling(name)))
        }) {
            return invalid("reserved edit path is a portable alias of an existing name");
        }
    }
    Ok(absent)
}

pub(super) fn private_destination(path: &Path) -> io::Result<PathBuf> {
    let leaf = path
        .file_name()
        .ok_or_else(|| invalid_error("a new named destination is required"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    Ok(parent.join(leaf))
}

fn invalid_error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[derive(Default)]
struct Inventory {
    track_empty: bool,
    paths: BTreeSet<RepoPath>,
    empty_directories: BTreeSet<String>,
    entries: usize,
    bytes: usize,
}

fn scan(
    dir: &Dir,
    prefix: &str,
    scope: &PathScope,
    absent: &BTreeSet<RepoPath>,
    inventory: &mut Inventory,
    depth: usize,
) -> io::Result<()> {
    if depth >= 256 {
        return invalid("edit slice exceeds its path depth budget");
    }
    let initial = inventory.paths.len();
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid_error("edit slice path must be UTF-8"))?;
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        inventory.entries += 1;
        inventory.bytes += path.len() + 64;
        if inventory.entries > MAX_SCANNED || inventory.bytes > SCAN_PATH_BYTES {
            return invalid("edit slice traversal exceeds its inventory budget");
        }
        let file: RepoPath = path.parse().map_err(io::Error::other)?;
        let kind = entry.file_type()?;
        if kind.is_dir() && absent.contains(&file) {
            return invalid("a reserved edit path must become an ordinary file, not a directory");
        }
        if kind.is_dir() && (scope.contains(&path) || scope.may_contain(&path)) {
            let child = dir.open_dir_nofollow(name)?;
            scan(&child, &path, scope, absent, inventory, depth + 1)?;
        } else if kind.is_file() && scope.contains(&path) {
            inventory.paths.insert(file);
        } else {
            return invalid("edit slice contains an out-of-scope or nonordinary path");
        }
    }
    if inventory.track_empty && !prefix.is_empty() && inventory.paths.len() == initial {
        inventory.empty_directories.insert(prefix.to_owned());
    }
    Ok(())
}
