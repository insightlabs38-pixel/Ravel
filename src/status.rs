//! Status compares one committed/index snapshot with the files observed in the working tree.
use crate::{
    format::{Kind, MetadataObject, Mode},
    index,
    object::{ObjectId, blob_hasher},
    path::{PathScope, RepoPath},
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    worktree_ignore::IgnoreRules,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    path::Path,
};

pub(crate) const MAX_PATHS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Modified,
    Deleted,
    TypeChanged,
    Untracked,
    Ignored,
}

impl Change {
    pub fn code(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::TypeChanged => 'T',
            Self::Untracked => '?',
            Self::Ignored => '!',
        }
    }
}

#[derive(Debug, Serialize)]
pub struct PathStatus {
    pub path: String,
    pub staged: Option<Change>,
    pub working: Option<Change>,
}

impl Repository {
    pub fn status(&self, branch: &BranchName, untracked: bool) -> io::Result<Vec<PathStatus>> {
        self.status_at(Some(branch), untracked, false, None)
            .map(|(_, paths)| paths)
    }

    pub fn workspace_status(&self, untracked: bool) -> io::Result<Vec<PathStatus>> {
        self.observe_workspace(untracked).map(|(_, paths)| paths)
    }

    pub fn workspace_status_including_ignored(&self) -> io::Result<Vec<PathStatus>> {
        self.status_at(None, true, true, None)
            .map(|(_, paths)| paths)
    }

    /// Exact working/staged status under selected literal committed path prefixes.
    /// Untracked discovery and branches outside those scopes are not examined.
    pub fn tracked_status_under(&self, paths: &[RepoPath]) -> io::Result<Vec<PathStatus>> {
        let scope = PathScope::new(paths, "status needs 1–32 literal selected paths")?;
        self.status_at(None, false, false, Some(&scope))
            .map(|(_, rows)| rows)
    }

    /// Inspect tracked and untracked status in exact literal scopes. Root
    /// ignore rules still apply, even when the scope begins below an ignored
    /// directory; unselected sibling subtrees are not traversed.
    pub fn workspace_status_under(
        &self,
        paths: &[RepoPath],
        show_ignored: bool,
    ) -> io::Result<Vec<PathStatus>> {
        let scope = PathScope::new(paths, "status needs 1–32 literal selected paths")?;
        self.status_at(None, true, show_ignored, Some(&scope))
            .map(|(_, rows)| rows)
    }

    /// Inspect one coherent index/commit snapshot using a bounded UTF-8
    /// manifest of literal root-relative paths (one per line).
    pub fn status_path_manifest(
        &self,
        source: impl io::BufRead,
        path_byte_budget: u64,
        untracked: bool,
        show_ignored: bool,
    ) -> io::Result<Vec<PathStatus>> {
        let scope = PathScope::from_manifest(source, path_byte_budget)?;
        self.status_at(None, untracked, show_ignored, Some(&scope))
            .map(|(_, rows)| rows)
    }

    pub(crate) fn observe_workspace(
        &self,
        untracked: bool,
    ) -> io::Result<(Option<ObjectId>, Vec<PathStatus>)> {
        self.observe_workspace_scope(untracked, None)
    }

    pub(crate) fn observe_workspace_scope(
        &self,
        untracked: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<(Option<ObjectId>, Vec<PathStatus>)> {
        self.status_at(None, untracked, false, scope)
    }

    fn status_at(
        &self,
        branch: Option<&BranchName>,
        untracked: bool,
        show_ignored: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<(Option<ObjectId>, Vec<PathStatus>)> {
        let (tip, entries) = self.status_entries(branch, untracked, show_ignored, scope)?;
        Ok((tip, status_rows(entries)))
    }

    /// Workspace status for people: a directory whose every entry is
    /// untracked, with nothing tracked or staged beneath it, is one row
    /// ending in `/`. The exact per-file rows stay available unchanged.
    pub fn workspace_status_grouped(&self) -> io::Result<Vec<PathStatus>> {
        let (_, entries) = self.status_entries(None, true, false, None)?;
        if !entries
            .values()
            .any(|(staged, working)| staged.is_none() && *working == Some(Change::Untracked))
        {
            return Ok(status_rows(entries));
        }
        let mut mixed = BTreeSet::<&str>::new();
        let mut untracked = BTreeSet::<&str>::new();
        for (path, (staged, working)) in &entries {
            let only_untracked = staged.is_none() && *working == Some(Change::Untracked);
            for (cut, _) in path.as_str().match_indices('/') {
                let directory = &path.as_str()[..cut];
                if only_untracked {
                    untracked.insert(directory);
                } else {
                    mixed.insert(directory);
                }
            }
        }
        let wholly: BTreeSet<&str> = untracked.difference(&mixed).copied().collect();
        fn outermost<'p>(path: &'p str, wholly: &BTreeSet<&str>) -> Option<&'p str> {
            path.match_indices('/')
                .map(|(cut, _)| &path[..cut])
                .find(|directory| wholly.contains(directory))
        }
        let mut rows = Vec::new();
        let mut last: Option<&str> = None;
        for (path, (staged, working)) in &entries {
            if staged.is_none() && *working == Some(Change::Untracked) {
                if let Some(directory) = outermost(path.as_str(), &wholly) {
                    if last != Some(directory) {
                        rows.push(PathStatus {
                            path: format!("{directory}/"),
                            staged: None,
                            working: Some(Change::Untracked),
                        });
                        last = Some(directory);
                    }
                    continue;
                }
            }
            if staged.is_some() || working.is_some() {
                rows.push(PathStatus {
                    path: path.as_str().to_owned(),
                    staged: *staged,
                    working: *working,
                });
            }
        }
        Ok(rows)
    }

    #[allow(clippy::type_complexity)]
    fn status_entries(
        &self,
        branch: Option<&BranchName>,
        untracked: bool,
        show_ignored: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<(
        Option<ObjectId>,
        BTreeMap<RepoPath, (Option<Change>, Option<Change>)>,
    )> {
        let _worktree = self.lock_worktree(false)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_file_idle(&tx)?;
        let active;
        let branch = match branch {
            Some(value) => value,
            None => {
                active = crate::workspace::active_branch(&tx)?;
                &active
            }
        };
        let tip = read_branch(&tx, branch)?;
        let (staged, removed) = if let Some(scope) = scope {
            index::snapshot_under(&tx, scope.roots())?
        } else {
            (index::snapshot(&tx)?.1, index::removals(&tx)?)
        };
        let removed: BTreeSet<_> = removed.into_iter().collect();
        tx.commit().map_err(sql_error)?;
        let committed = match scope {
            Some(paths) => self.commit_files_under(tip, paths.roots())?,
            None => self.tree_files(tip)?,
        };
        let mut staged_by_path = BTreeMap::new();
        for record in staged {
            staged_by_path.insert(record.path, (record.mode, record.id));
        }
        let working_root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let rules = if untracked {
            IgnoreRules::load(&working_root)?
        } else {
            IgnoreRules::default()
        };
        let mut entries = BTreeMap::new();
        let mut buffer = [0_u8; 64 * 1024];
        let tracked = committed
            .iter()
            .map(|(path, &baseline)| (path, Some(baseline), staged_by_path.get(path).copied()))
            .chain(staged_by_path.iter().filter_map(|(path, &indexed)| {
                (!committed.contains_key(path)).then_some((path, None, Some(indexed)))
            }))
            .chain(removed.iter().filter_map(|path| {
                (!committed.contains_key(path) && !staged_by_path.contains_key(path))
                    .then_some((path, None, None))
            }));
        for (path, baseline, indexed) in tracked {
            if removed.contains(path) {
                match working_root.symlink_metadata(path.to_native()) {
                    Ok(meta) => {
                        let working = if !untracked {
                            None
                        } else if rules.matches_worktree(path.as_str(), meta.is_dir())? {
                            show_ignored.then_some(Change::Ignored)
                        } else {
                            Some(Change::Untracked)
                        };
                        entries.insert(path.clone(), (Some(Change::Deleted), working));
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::NotFound
                            || e.kind() == io::ErrorKind::NotADirectory =>
                    {
                        entries.insert(path.clone(), (Some(Change::Deleted), None));
                    }
                    Err(e) => return Err(e),
                }
                continue;
            }
            let staged_change = match (baseline, indexed) {
                (None, Some(_)) => Some(Change::Added),
                (Some(old), Some(new)) if old != new => Some(Change::Modified),
                _ => None,
            };
            let Some(expected) = indexed.or(baseline) else {
                continue;
            };
            let current =
                compare_file_buffered::<true>(&working_root, path, expected, &mut buffer)?;
            if untracked || staged_change.is_some() || current.is_some() {
                entries.insert(path.clone(), (staged_change, current));
            }
        }
        if untracked {
            let mut visited = 0;
            let options = UntrackedScan {
                rules: &rules,
                show_ignored,
                scope,
            };
            if scope.is_some() {
                scan_untracked::<true>(&working_root, "", 0, &mut visited, &mut entries, options)?;
            } else {
                scan_untracked::<false>(&working_root, "", 0, &mut visited, &mut entries, options)?;
            }
        }
        Ok((tip, entries))
    }

    pub(crate) fn commit_files_under(
        &self,
        tip: Option<ObjectId>,
        paths: &BTreeSet<RepoPath>,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        let Some(tip) = tip else {
            return Ok(BTreeMap::new());
        };
        let MetadataObject::Commit(commit) = self.pool().get_metadata(tip, Kind::Commit)? else {
            return invalid("expected the branch tip to be a Commit");
        };
        let mut remaining = MAX_PATHS;
        self.tree_files_under_root(commit.root, paths, &mut remaining)
    }

    pub(crate) fn tree_files_under_root(
        &self,
        root: ObjectId,
        paths: &BTreeSet<RepoPath>,
        remaining: &mut usize,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        let mut files = BTreeMap::new();
        let requested = paths.iter().collect::<Vec<_>>();
        let resolved = crate::restore::tree_entries(self, root, &requested)?;
        for (path, found) in requested.into_iter().zip(resolved) {
            match found {
                Some((Mode::Directory, tree)) => {
                    files.extend(self.enumerate_tree(tree, None, remaining, path.as_str())?);
                }
                Some(entry) => {
                    *remaining = remaining.checked_sub(1).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "too many selected immutable paths",
                        )
                    })?;
                    files.insert(path.clone(), entry);
                }
                None => (),
            }
        }
        Ok(files)
    }

    pub(crate) fn tree_files(
        &self,
        tip: Option<ObjectId>,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        let Some(tip) = tip else {
            return Ok(BTreeMap::new());
        };
        let MetadataObject::Commit(commit) = self.pool().get_metadata(tip, Kind::Commit)? else {
            return invalid("expected the branch tip to be a Commit");
        };
        let mut budget = MAX_PATHS;
        self.tree_files_from_root(commit.root, &mut budget)
    }

    pub(crate) fn tree_files_from_root(
        &self,
        root: ObjectId,
        budget: &mut usize,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        self.tree_files_with_root(root, None, budget)
    }

    pub(crate) fn tree_files_with_root(
        &self,
        root: ObjectId,
        loaded: Option<Vec<crate::format::TreeEntry>>,
        budget: &mut usize,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        self.enumerate_tree(root, loaded, budget, "")
    }

    fn enumerate_tree(
        &self,
        root: ObjectId,
        loaded: Option<Vec<crate::format::TreeEntry>>,
        budget: &mut usize,
        prefix: &str,
    ) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
        Self::enumerate_tree_with(root, loaded, budget, prefix, |id| {
            self.pool().get_metadata(id, Kind::Tree)
        })
    }

    pub(crate) fn enumerate_tree_with(
        root: ObjectId,
        mut loaded: Option<Vec<crate::format::TreeEntry>>,
        budget: &mut usize,
        prefix: &str,
        mut load: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
    ) -> io::Result<crate::transition::Files> {
        let mut files = BTreeMap::new();
        let depth = if prefix.is_empty() {
            0
        } else {
            prefix.split('/').count() as u16
        };
        let mut pending = vec![(prefix.to_owned(), root, depth)];
        while let Some((prefix, tree, depth)) = pending.pop() {
            if depth >= 256 {
                return invalid("tree path exceeds depth limit");
            }
            let tree = match loaded.take() {
                Some(root) => root,
                None => {
                    let MetadataObject::Tree(tree) = load(tree)? else {
                        return invalid("expected Tree while enumerating commit");
                    };
                    tree
                }
            };
            for entry in tree {
                *budget = budget.checked_sub(1).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "too many immutable tree entries for comparison",
                    )
                })?;
                let name = std::str::from_utf8(&entry.name).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "non-UTF-8 tree names cannot yet be mapped to workspace paths",
                    )
                })?;
                let joined = join(&prefix, name);
                let path: RepoPath = joined.parse().map_err(io::Error::other)?;
                if entry.mode == Mode::Directory {
                    pending.push((joined, entry.child, depth + 1));
                } else {
                    files.insert(path, (entry.mode, entry.child));
                }
            }
        }
        Ok(files)
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

pub(crate) fn compare_file(
    root: &Dir,
    path: &RepoPath,
    expected: (Mode, ObjectId),
) -> io::Result<Option<Change>> {
    compare_file_buffered::<false>(root, path, expected, &mut [0; 64 * 1024])
}

/// Like `compare_file`, but an expected native link on Linux or macOS
/// compares by its exact target text, as status reports it.
pub(crate) fn compare_entry(
    root: &Dir,
    path: &RepoPath,
    expected: (Mode, ObjectId),
) -> io::Result<Option<Change>> {
    compare_file_buffered::<true>(root, path, expected, &mut [0; 64 * 1024])
}

fn compare_file_buffered<const STATUS_LINKS: bool>(
    root: &Dir,
    path: &RepoPath,
    expected: (Mode, ObjectId),
    buffer: &mut [u8; 64 * 1024],
) -> io::Result<Option<Change>> {
    let (prefix, leaf) = path
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()));
    let mut opened = None;
    for segment in prefix.split('/').filter(|name| !name.is_empty()) {
        let entry = Path::new(segment);
        let parent = opened.as_ref().unwrap_or(root);
        match parent.open_dir_nofollow(entry) {
            Ok(next) => opened = Some(next),
            Err(error) => match parent.symlink_metadata(entry) {
                Ok(meta) if !meta.is_dir() => return Ok(Some(Change::TypeChanged)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(Change::Deleted)),
                Err(e) if e.kind() == io::ErrorKind::NotADirectory => {
                    return Ok(Some(Change::TypeChanged));
                }
                _ => return Err(error),
            },
        }
    }
    let parent = opened.as_ref().unwrap_or(root);
    let leaf = Path::new(leaf);
    let meta = match parent.symlink_metadata(leaf) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(Change::Deleted)),
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => return Ok(Some(Change::TypeChanged)),
        Err(e) => return Err(e),
    };
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if STATUS_LINKS && expected.0 == Mode::Symlink && meta.is_symlink() {
        let target = match crate::native_link::observe_worktree_target(parent, leaf, &meta) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                return Ok(Some(Change::TypeChanged));
            }
            result => result?,
        };
        return Ok((crate::object::blob_id(&target) != expected.1).then_some(Change::Modified));
    }
    if !meta.is_file() || !matches!(expected.0, Mode::File | Mode::Executable) {
        return Ok(Some(Change::TypeChanged));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let mut file = match parent.open_with(leaf, &options) {
        Ok(file) => file.into_std(),
        Err(_)
            if parent
                .symlink_metadata(leaf)
                .is_ok_and(|meta| !meta.is_file()) =>
        {
            return Ok(Some(Change::TypeChanged));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return changed_during_scan(),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    if !before.is_file() || before.len() != meta.len() {
        return changed_during_scan();
    }
    let mut left = before.len();
    let mut digest = blob_hasher(left);
    while left > 0 {
        let size = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..size])?;
        digest.update(&buffer[..size]);
        left -= size as u64;
    }
    let after = file.metadata()?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return changed_during_scan();
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if after.permissions().mode() & 0o111 == 0 {
            Mode::File
        } else {
            Mode::Executable
        }
    };
    #[cfg(windows)]
    let mode = expected.0; // Git executable metadata has no distinct Win32 file mode.
    #[cfg(not(any(unix, windows)))]
    let mode = Mode::File;
    Ok(
        (ObjectId(*digest.finalize().as_bytes()) != expected.1 || mode != expected.0)
            .then_some(Change::Modified),
    )
}

fn status_rows(entries: BTreeMap<RepoPath, (Option<Change>, Option<Change>)>) -> Vec<PathStatus> {
    entries
        .into_iter()
        .filter_map(|(path, (staged, working))| {
            (staged.is_some() || working.is_some()).then(|| PathStatus {
                path: path.as_str().to_owned(),
                staged,
                working,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
struct UntrackedScan<'a> {
    rules: &'a IgnoreRules,
    show_ignored: bool,
    scope: Option<&'a PathScope>,
}

fn scan_untracked<const SCOPED: bool>(
    root: &Dir,
    prefix: &str,
    depth: u16,
    visited: &mut usize,
    entries: &mut BTreeMap<RepoPath, (Option<Change>, Option<Change>)>,
    scan: UntrackedScan<'_>,
) -> io::Result<()> {
    if depth >= 256 {
        return invalid("working path exceeds depth limit");
    }
    let included = !SCOPED || scan.scope.is_some_and(|scope| scope.contains(prefix));
    for child in root.entries()? {
        *visited += 1;
        if *visited > MAX_PATHS {
            return invalid("too many working entries for status");
        }
        let child = child?;
        let name = child.file_name();
        let Some(name) = name.to_str() else {
            if included {
                return invalid("non-UTF-8 working path cannot yet be displayed");
            }
            // Literal selectors are UTF-8; this sibling cannot match.
            continue;
        };
        if [".git", ".ravel", ".ravel-project"]
            .iter()
            .any(|x| name.eq_ignore_ascii_case(x))
        {
            continue;
        }
        let joined = join(prefix, name);
        let selected = included || scan.scope.is_some_and(|scope| scope.contains(&joined));
        if !selected && !scan.scope.is_some_and(|scope| scope.may_contain(&joined)) {
            continue;
        }
        let path: RepoPath = joined.parse().map_err(io::Error::other)?;
        let directory = child.file_type()?.is_dir();
        if directory && selected {
            if let Some((_, work)) = entries.get_mut(&path) {
                *work = Some(Change::TypeChanged);
            }
        }
        if scan.rules.matches_worktree(path.as_str(), directory)? {
            if selected && scan.show_ignored {
                entries.entry(path).or_insert((None, Some(Change::Ignored)));
            }
        } else if directory {
            scan_untracked::<SCOPED>(
                &root.open_dir_nofollow(Path::new(name))?,
                &joined,
                depth + 1,
                visited,
                entries,
                scan,
            )?;
        } else if selected {
            entries
                .entry(path)
                .or_insert((None, Some(Change::Untracked)));
        }
        if entries.len() > MAX_PATHS {
            return invalid("too many working paths for status");
        }
    }
    Ok(())
}

fn changed_during_scan<T>() -> io::Result<T> {
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "working file changed during status; retry",
    ))
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, why))
}

#[cfg(test)]
mod scoped_tests {
    use super::*;
    use crate::{format::Identity, selector::Revision};
    use std::fs;

    #[test]
    fn a_selected_tree_does_not_open_unrelated_metadata() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let repo = Repository::initialize(root).unwrap();
        let branch = "main".parse().unwrap();
        for group in ["focus", "unrelated"] {
            fs::create_dir(root.join(group)).unwrap();
            fs::write(root.join(group).join("file"), group.as_bytes()).unwrap();
        }
        repo.stage_files(
            ["focus/file", "unrelated/file"]
                .into_iter()
                .map(|p| p.parse().unwrap())
                .collect(),
        )
        .unwrap();
        let commit = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"scoped status".to_vec(),
            )
            .unwrap();
        let value = repo.inspect_revision(&Revision::Commit(commit)).unwrap();
        let (mode, child) =
            crate::restore::tree_entry(&repo, value.commit.root, &"unrelated".parse().unwrap())
                .unwrap()
                .unwrap();
        assert_eq!(mode, Mode::Directory);
        let hash = child.to_string();
        let path = root
            .join(".ravel/pool/objects")
            .join(&hash[..2])
            .join(&hash[2..]);
        fs::rename(path, root.join("removed-test-tree")).unwrap();
        assert!(repo.workspace_status(false).is_err());
        assert!(
            repo.tracked_status_under(&["focus".parse().unwrap()])
                .unwrap()
                .is_empty()
        );
        fs::write(root.join("focus/file"), b"update").unwrap();
        let one = repo
            .tracked_status_under(&["focus".parse().unwrap()])
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].path, "focus/file");
        assert_eq!(one[0].working, Some(Change::Modified));
    }
}
