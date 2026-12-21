use crate::{
    format::Mode,
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    workspace::active_branch,
    worktree_ignore::IgnoreRules,
};
#[cfg(unix)]
use cap_fs_ext::OpenOptionsExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, Metadata},
    io,
    path::Path,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedEntry {
    pub path: RepoPath,
    pub mode: Mode,
    pub id: ObjectId,
}

#[derive(Serialize)]
pub struct StagedReceipt {
    pub path: String,
    pub object: String,
}

impl From<&StagedEntry> for StagedReceipt {
    fn from(item: &StagedEntry) -> Self {
        Self {
            path: item.path.as_str().to_owned(),
            object: item.id.to_string(),
        }
    }
}

pub enum RecursiveAdd {
    Root,
    Directories(Vec<RepoPath>),
    Paths(Vec<RepoPath>),
}

#[derive(Debug)]
pub struct RecursiveStage {
    pub entries: Vec<StagedEntry>,
    pub removed: Vec<RepoPath>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RecursiveStagePolicy {
    pub include_deletions: bool,
    /// Capture bounded literal link targets without traversing those paths.
    pub safe_links: bool,
}

/// Resource budget for working-directory discovery. It does not change
/// immutable metadata limits or authorize any previously refused path kind.
#[derive(Clone, Copy, Debug)]
pub struct RecursiveBudget {
    pub max_entries: u64,
    pub max_path_bytes: u64,
}

impl Default for RecursiveBudget {
    fn default() -> Self {
        Self {
            max_entries: 262_144,
            max_path_bytes: 32 << 20,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DeclaredStageScope {
    Directory,
    File,
    Link,
    Missing,
}

fn declared_stage_scopes(
    root: &Dir,
    scope: RecursiveAdd,
    safe_links: bool,
    budget: RecursiveBudget,
) -> io::Result<Option<BTreeMap<RepoPath, DeclaredStageScope>>> {
    let (paths, mixed) = match scope {
        RecursiveAdd::Root => return Ok(None),
        RecursiveAdd::Directories(paths) => (paths, false),
        RecursiveAdd::Paths(paths) => (paths, true),
    };
    if paths.is_empty() || (!mixed && paths.len() > 32) {
        return invalid("recursive staging needs explicit paths (1–32 for directory-only scopes)");
    }
    if mixed {
        // Bound literal selector work before filesystem classification.
        // Directory walks still charge their visited children as before.
        let mut arguments = Discovery::new(budget, safe_links);
        for path in &paths {
            arguments.enter(path.as_str().len())?;
        }
    }
    let paths: BTreeSet<_> = paths.into_iter().collect();
    #[cfg(windows)]
    if mixed {
        crate::checkout::verify_windows_projection_spelling(root, &paths)?;
    }
    let mut chosen = BTreeMap::new();
    for path in paths {
        let covered = path.as_str().match_indices('/').any(|(cut, _)| {
            matches!(
                chosen.get(&path.as_str()[..cut]),
                Some(DeclaredStageScope::Directory | DeclaredStageScope::Missing)
            )
        });
        if covered {
            continue;
        }
        let kind = if mixed {
            match stage_parent(root, &path).and_then(|(dir, leaf)| dir.symlink_metadata(leaf)) {
                Ok(meta) if meta.is_dir() => DeclaredStageScope::Directory,
                Ok(meta) if meta.is_file() => DeclaredStageScope::File,
                Ok(meta) if safe_links && meta.is_symlink() => DeclaredStageScope::Link,
                Ok(_) => return invalid("recursive staging found an unsupported explicit entry"),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    // The frozen index/tree will determine whether this
                    // was an exact tracked leaf, a directory scope, or unknown.
                    DeclaredStageScope::Missing
                }
                Err(err) => return Err(err),
            }
        } else {
            DeclaredStageScope::Directory
        };
        chosen.insert(path, kind);
    }
    Ok(Some(chosen))
}

struct Discovery {
    budget: RecursiveBudget,
    count: u64,
    bytes: u64,
    paths: BTreeSet<RepoPath>,
    links: BTreeSet<RepoPath>,
    safe_links: bool,
}

impl Discovery {
    fn new(budget: RecursiveBudget, safe_links: bool) -> Self {
        Self {
            budget,
            count: 0,
            bytes: 0,
            paths: BTreeSet::new(),
            links: BTreeSet::new(),
            safe_links,
        }
    }

    fn enter(&mut self, bytes: usize) -> io::Result<()> {
        fn charge(used: &mut u64, cost: u64, maximum: u64, option: &str) -> io::Result<()> {
            *used = used.checked_add(cost).filter(|&next| next <= maximum).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("recursive staging exceeds {option} ({maximum}); narrow the scope or raise the budget"),
                )
            })?;
            Ok(())
        }
        charge(
            &mut self.count,
            1,
            self.budget.max_entries,
            "--discovery-entries",
        )?;
        charge(
            &mut self.bytes,
            bytes as u64,
            self.budget.max_path_bytes,
            "--discovery-path-bytes",
        )
    }

    fn collect(
        &mut self,
        dir: &Dir,
        prefix: &str,
        depth: usize,
        rules: &IgnoreRules,
        tracked: &BTreeSet<RepoPath>,
        removed: &BTreeSet<RepoPath>,
    ) -> io::Result<()> {
        if depth >= 256 {
            return invalid("recursive staging exceeds 256 path components");
        }
        for child in dir.entries()? {
            let child = child?;
            let name = child.file_name();
            let name = name.to_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "recursive staging encountered a non-UTF-8 path",
                )
            })?;
            self.enter(prefix.len() + name.len() + usize::from(!prefix.is_empty()))?;
            if [".git", ".ravel", ".ravel-project"]
                .iter()
                .any(|item| name.eq_ignore_ascii_case(item))
            {
                continue;
            }
            let path: RepoPath = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            }
            .parse()
            .map_err(io::Error::other)?;
            let kind = child.file_type()?;
            let ignored = rules.matches_worktree(path.as_str(), kind.is_dir())?;
            if kind.is_dir() {
                if !ignored || has_child(tracked, &path) {
                    let next = dir.open_dir_nofollow(Path::new(name))?;
                    self.collect(&next, path.as_str(), depth + 1, rules, tracked, removed)?;
                }
            } else if !removed.contains(&path) && (!ignored || tracked.contains(&path)) {
                if kind.is_file() {
                    self.paths.insert(path);
                } else if self.safe_links && kind.is_symlink() {
                    // The target may be a directory, but this link is always
                    // a terminal entry and contributes only its literal bytes.
                    self.links.insert(path);
                } else {
                    return invalid(
                        "recursive staging found an unsupported entry; use --safe-links for portable symbolic links",
                    );
                }
            }
        }
        Ok(())
    }
}

// Only absence in an anchored ordinary directory authorizes deletion.
// Discovery omissions, permission failures, and wrong/reparse path kinds
// must not be turned into deletions.
fn missing_scoped_path(
    root: &Dir,
    path: &RepoPath,
    directory: bool,
    safe_links: bool,
) -> io::Result<bool> {
    let mut current = root.try_clone()?;
    let mut parts = path.as_str().split('/').peekable();
    while let Some(component) = parts.next() {
        let meta = match current.symlink_metadata(component) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        let last = parts.peek().is_none();
        if last {
            if (directory && meta.is_dir())
                || (!directory && (meta.is_file() || (safe_links && meta.is_symlink())))
            {
                return Ok(false);
            }
        } else if meta.is_dir() {
            current = current.open_dir_nofollow(Path::new(component))?;
            continue;
        }
        return invalid("scoped deletion found an incompatible or linked worktree entry");
    }
    invalid("scoped deletion has no path")
}

fn persist_removals(tx: &Transaction<'_>, paths: &[RepoPath]) -> io::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let mut drop_content = tx
        .prepare("DELETE FROM staged WHERE path=?1")
        .map_err(sql_error)?;
    let mut mark_removed = tx
        .prepare("INSERT OR IGNORE INTO staged_removals VALUES(?1)")
        .map_err(sql_error)?;
    let mut changed = 0;
    for path in paths {
        changed += drop_content.execute([path.as_str()]).map_err(sql_error)?;
        changed += mark_removed.execute([path.as_str()]).map_err(sql_error)?;
    }
    Ok(changed)
}

fn has_child(paths: &BTreeSet<RepoPath>, directory: &RepoPath) -> bool {
    let prefix = format!("{}/", directory.as_str());
    paths
        .range::<str, _>((
            std::ops::Bound::Included(prefix.as_str()),
            std::ops::Bound::Unbounded,
        ))
        .next()
        .is_some_and(|p| p.as_str().starts_with(&prefix))
}

impl Repository {
    /// Capture only these paths. Failed captures do not update the index.
    /// Unreachable blobs from an abandoned batch are retained, not deleted speculatively.
    pub fn stage_files(&self, paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        let _worktree = self.lock_worktree(false)?;
        let db = database(&self.info().root.join(".ravel"), false)?;
        crate::journal::ensure_idle(&db)?;
        let active = crate::workspace::active_branch(&db)?;
        drop(db);
        let entries = self.capture_paths(paths)?;
        if entries.is_empty() {
            return invalid("at least one explicit file is required");
        }
        self.publish_stage(entries, &[], &active, None)
    }

    /// Stage named ordinary files and bounded literal symlinks as one index
    /// update. Publication checks each new link against the exact planned Tree.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn stage_files_and_links(&self, paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        let _worktree = self.lock_worktree(false)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let old = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_idle(&old)?;
        let active = active_branch(&old)?;
        let base = read_branch(&old, &active)?;
        let generation = existing_generation(&old)?;
        old.commit().map_err(sql_error)?;
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let paths: BTreeSet<_> = paths.into_iter().collect();
        if paths.is_empty() {
            return invalid("at least one explicit file or link is required");
        }
        let entries = paths
            .into_iter()
            .map(|path| capture_file_or_link(&root, self.pool(), path))
            .collect::<io::Result<Vec<_>>>()?;
        self.publish_stage(entries, &[], &active, Some((base, generation)))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    pub fn stage_files_and_links(&self, _paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "staging working symbolic links requires Linux, macOS, or Windows",
        ))
    }

    /// Discover ordinary files under explicit roots without implicitly staging
    /// deletions or consuming an ignored untracked path.
    pub fn stage_recursive(&self, scope: RecursiveAdd) -> io::Result<Vec<StagedEntry>> {
        self.stage_recursive_budgeted(scope, false, RecursiveBudget::default())
            .map(|result| result.entries)
    }

    /// Stage ordinary discovered files and missing committed paths inside the
    /// same explicit scope and compare-and-swap. No filesystem writes occur.
    pub fn stage_recursive_with_deletions(
        &self,
        scope: RecursiveAdd,
    ) -> io::Result<RecursiveStage> {
        self.stage_recursive_budgeted(scope, true, RecursiveBudget::default())
    }

    /// Optionally admit a larger scan while retaining one atomic index update.
    pub fn stage_recursive_budgeted(
        &self,
        scope: RecursiveAdd,
        include_deletions: bool,
        budget: RecursiveBudget,
    ) -> io::Result<RecursiveStage> {
        self.stage_recursive_profile(
            scope,
            RecursiveStagePolicy {
                include_deletions,
                ..RecursiveStagePolicy::default()
            },
            budget,
        )
    }

    pub fn stage_recursive_profile(
        &self,
        scope: RecursiveAdd,
        policy: RecursiveStagePolicy,
        budget: RecursiveBudget,
    ) -> io::Result<RecursiveStage> {
        self.stage_recursive_with(scope, policy, budget, || {})
    }

    fn stage_recursive_with(
        &self,
        scope: RecursiveAdd,
        policy: RecursiveStagePolicy,
        budget: RecursiveBudget,
        before_publish: impl FnOnce(),
    ) -> io::Result<RecursiveStage> {
        let RecursiveStagePolicy {
            include_deletions,
            safe_links,
        } = policy;
        if safe_links && !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "staging working symbolic links requires Linux, macOS, or Windows",
            ));
        }
        let _worktree = self.lock_worktree(false)?;
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let declared = declared_stage_scopes(&root, scope, safe_links, budget)?;
        let roots = declared
            .as_ref()
            .map(|paths| paths.keys().cloned().collect::<BTreeSet<_>>());
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        let active = active_branch(&tx)?;
        let tip = read_branch(&tx, &active)?;
        let generation = existing_generation(&tx)?;
        let (staged, removed) = match &roots {
            Some(paths) => snapshot_under(&tx, paths)?,
            None => (snapshot(&tx)?.1, removals(&tx)?),
        };
        tx.commit().map_err(sql_error)?;
        let committed = match &roots {
            Some(paths) => self.commit_files_under(tip, paths)?,
            None => self.tree_files(tip)?,
        };
        let (mut tracked, original) = if include_deletions {
            (
                committed.keys().cloned().collect::<BTreeSet<_>>(),
                Some(committed),
            )
        } else {
            (committed.into_keys().collect(), None)
        };
        tracked.extend(staged.into_iter().map(|item| item.path));
        let removed: BTreeSet<_> = removed.into_iter().collect();
        let rules = IgnoreRules::load(&root)?;
        let mut found = Discovery::new(budget, safe_links);
        if let Some(declared) = declared {
            for (path, kind) in declared {
                if matches!(kind, DeclaredStageScope::File | DeclaredStageScope::Link) {
                    found.enter(path.as_str().len())?;
                    if !removed.contains(&path)
                        && (!rules.matches_worktree(path.as_str(), false)?
                            || tracked.contains(&path))
                    {
                        if kind == DeclaredStageScope::File {
                            found.paths.insert(path);
                        } else {
                            found.links.insert(path);
                        }
                    }
                    continue;
                }
                if kind == DeclaredStageScope::Missing
                    && include_deletions
                    && original
                        .as_ref()
                        .is_some_and(|files| files.contains_key(&path))
                {
                    if !missing_scoped_path(&root, &path, false, safe_links)? {
                        return invalid("a selected tracked file reappeared during staging");
                    }
                    found.enter(path.as_str().len())?;
                    continue;
                }
                let dir = match crate::restore::open_parent(root.try_clone()?, path.as_str()) {
                    Ok(dir) => dir,
                    Err(error) if include_deletions && error.kind() == io::ErrorKind::NotFound => {
                        // An absent explicitly named directory is valid only
                        // if there are committed children in that exact scope.
                        if original.as_ref().is_some_and(|files| {
                            let prefix = format!("{}/", path.as_str());
                            files
                                .range::<str, _>((
                                    std::ops::Bound::Included(prefix.as_str()),
                                    std::ops::Bound::Unbounded,
                                ))
                                .next()
                                .is_some_and(|(p, _)| p.as_str().starts_with(&prefix))
                        }) && missing_scoped_path(&root, &path, true, false)?
                        {
                            continue;
                        }
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                };
                if !rules.matches_worktree(path.as_str(), true)? || has_child(&tracked, &path) {
                    found.collect(
                        &dir,
                        path.as_str(),
                        path.as_str().split('/').count(),
                        &rules,
                        &tracked,
                        &removed,
                    )?;
                }
            }
        } else {
            found.collect(&root, "", 0, &rules, &tracked, &removed)?;
        }
        let mut deletions = Vec::new();
        if let Some(original) = original {
            for (path, (mode, _)) in original {
                if removed.contains(&path)
                    || found.paths.contains(&path)
                    || found.links.contains(&path)
                {
                    continue;
                }
                if !missing_scoped_path(&root, &path, false, safe_links)? {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "{} was not discovered with its exact working spelling; inspect before retrying",
                            path.as_str()
                        ),
                    ));
                }
                if !(matches!(mode, Mode::File | Mode::Executable)
                    || safe_links && mode == Mode::Symlink)
                {
                    return invalid("recursive deletion requires a supported tracked entry kind");
                }
                deletions.push(path);
            }
        }
        if found.paths.is_empty() && found.links.is_empty() && deletions.is_empty() {
            return Ok(RecursiveStage {
                entries: Vec::new(),
                removed: Vec::new(),
            });
        }
        let entries = self.capture_unique(found.paths)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let entries = if found.links.is_empty() {
            entries
        } else {
            let mut entries = entries;
            for path in found.links {
                let entry = capture_file_or_link(&root, self.pool(), path)?;
                if entry.mode != Mode::Symlink {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "a symbolic link changed kind during recursive staging",
                    ));
                }
                entries.push(entry);
            }
            entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
            entries
        };
        before_publish();
        for path in &deletions {
            if !missing_scoped_path(&root, path, false, safe_links)? {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("{} reappeared during scoped staging", path.as_str()),
                ));
            }
        }
        let entries = self.publish_stage(entries, &deletions, &active, Some((tip, generation)))?;
        Ok(RecursiveStage {
            entries,
            removed: deletions,
        })
    }

    fn publish_stage(
        &self,
        entries: Vec<StagedEntry>,
        deletions: &[RepoPath],
        active: &BranchName,
        before: Option<(Option<ObjectId>, i64)>,
    ) -> io::Result<Vec<StagedEntry>> {
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if &active_branch(&txn)? != active
            || if let Some((tip, generation)) = before {
                read_branch(&txn, active)? != tip || existing_generation(&txn)? != generation
            } else {
                false
            }
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace branch or scoped staging snapshot changed; inspect before retrying",
            ));
        }
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        if entries.iter().any(|entry| entry.mode == Mode::Symlink) {
            migrate_typed_links(&txn)?;
        }
        #[cfg(windows)]
        let entries = self.windows_index_projection(&txn, active, entries)?;
        let mut changed = 0;
        if !entries.is_empty() {
            let mut upsert = txn
                .prepare(
                    "INSERT INTO staged(path,mode,object_id) VALUES(?1,?2,?3)
                     ON CONFLICT(path) DO UPDATE SET mode=excluded.mode,object_id=excluded.object_id
                     WHERE staged.mode<>excluded.mode OR staged.object_id<>excluded.object_id",
                )
                .map_err(sql_error)?;
            let mut clear_removed = txn
                .prepare("DELETE FROM staged_removals WHERE path=?1")
                .map_err(sql_error)?;
            for item in &entries {
                changed += upsert
                    .execute(params![item.path.as_str(), item.mode as u8, &item.id.0[..]])
                    .map_err(sql_error)?;
            }
            for item in &entries {
                changed += clear_removed
                    .execute([item.path.as_str()])
                    .map_err(sql_error)?;
            }
        }
        changed += persist_removals(&txn, deletions)?;
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(entries)
    }

    #[cfg(windows)]
    fn windows_index_projection(
        &self,
        tx: &Transaction<'_>,
        active: &BranchName,
        mut entries: Vec<StagedEntry>,
    ) -> io::Result<Vec<StagedEntry>> {
        // Win32 reports ordinary file bytes only. Preserve the exact logical
        // executable bit from the staged row or its committed predecessor.
        // The branch/index are held behind the same publication transaction.
        if entries.is_empty() {
            return Ok(entries);
        }
        let root = read_branch(tx, active)?
            .map(|tip| crate::history::load_commit(self, tip).map(|commit| commit.root))
            .transpose()?;
        let mut staged = tx
            .prepare("SELECT mode FROM staged WHERE path=?1")
            .map_err(sql_error)?;
        let mut unresolved = Vec::new();
        for (i, entry) in entries.iter_mut().enumerate() {
            if entry.mode != Mode::File {
                continue;
            }
            use rusqlite::OptionalExtension as _;
            let prior = staged
                .query_row([entry.path.as_str()], |row| row.get::<_, u8>(0))
                .optional()
                .map_err(sql_error)?;
            match prior {
                Some(mode) if mode == Mode::Executable as u8 => entry.mode = Mode::Executable,
                None => unresolved.push(i),
                _ => {}
            }
        }
        if let Some(root) = root {
            let paths = unresolved
                .iter()
                .map(|&i| &entries[i].path)
                .collect::<Vec<_>>();
            let committed = crate::restore::tree_entries(self, root, &paths)?;
            for (i, found) in unresolved.into_iter().zip(committed) {
                if found.is_some_and(|(mode, _)| mode == Mode::Executable) {
                    entries[i].mode = Mode::Executable;
                }
            }
        }
        Ok(entries)
    }

    pub(crate) fn capture_paths(&self, paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        self.capture_unique(paths.into_iter().collect())
    }

    fn capture_unique(&self, paths: BTreeSet<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        let mut entries = Vec::with_capacity(paths.len());
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        for path in paths {
            entries.push(capture_file_from(&root, self.pool(), path)?);
        }
        Ok(entries)
    }

    pub fn staged_entries(&self) -> io::Result<Vec<StagedEntry>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        snapshot(&c).map(|(_, rows)| rows)
    }
    /// Remove tracked entries from the next commit, never the working tree.
    pub fn stage_removals(
        &self,
        branch: &BranchName,
        paths: Vec<RepoPath>,
    ) -> io::Result<Vec<RepoPath>> {
        let paths: Vec<_> = paths
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if paths.is_empty() {
            return invalid("at least one tracked path is required");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let read = c.transaction().map_err(sql_error)?;
        if active_branch(&read)? != *branch {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace branch changed",
            ));
        }
        let base = read_branch(&read, branch)?;
        let epoch = existing_generation(&read)?;
        read.commit().map_err(sql_error)?;
        let files = self.tree_files(base)?;
        for path in &paths {
            if !files.contains_key(path) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not tracked by the current commit", path.as_str()),
                ));
            }
        }
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&txn)? != *branch
            || read_branch(&txn, branch)? != base
            || existing_generation(&txn)? != epoch
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "branch or staged index changed; inspect before retrying",
            ));
        }
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        let changed = persist_removals(&txn, &paths)?;
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(paths)
    }

    /// Remove selected paths from the index without touching their files.
    pub fn unstage(&self, paths: Vec<RepoPath>) -> io::Result<usize> {
        if paths.is_empty() {
            return invalid("at least one explicit path is required");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        let mut changed = 0;
        for path in paths {
            changed += txn
                .execute("DELETE FROM staged WHERE path=?1", [path.as_str()])
                .map_err(sql_error)?;
            changed += txn
                .execute("DELETE FROM staged_removals WHERE path=?1", [path.as_str()])
                .map_err(sql_error)?;
        }
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(changed)
    }
}

pub(crate) fn migrate(txn: &Transaction<'_>) -> io::Result<()> {
    let schema = version(txn)?;
    match schema {
        1 => txn.execute_batch(
            "CREATE TABLE staged (
                path TEXT PRIMARY KEY, mode INTEGER NOT NULL CHECK(mode IN (1,2)),
                object_id BLOB NOT NULL CHECK(length(object_id)=32)
            ) WITHOUT ROWID, STRICT;
            CREATE TABLE index_clock(singleton INTEGER PRIMARY KEY CHECK(singleton=1), generation INTEGER NOT NULL) STRICT;
            INSERT INTO index_clock VALUES(1,0);",
        ).map_err(sql_error)?,
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    if schema < 3 {
        txn.execute_batch(
            "CREATE TABLE staged_removals(path TEXT PRIMARY KEY) WITHOUT ROWID, STRICT;
             PRAGMA user_version=3;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

fn migrate_typed_links(tx: &Transaction<'_>) -> io::Result<()> {
    let schema = version(tx)?;
    if schema < crate::repository::TYPED_INDEX_SCHEMA {
        // Older repositories initialize these features lazily. Advancing
        // the format floor must not skip any of the prerequisite tables.
        crate::rebase::ensure_schema(tx)?;
        tx.execute_batch(
            "CREATE TABLE typed_index_storage(
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                metadata_layout INTEGER NOT NULL CHECK(metadata_layout IN (0,1,2))
             ) STRICT;
             ALTER TABLE staged RENAME TO staged_before_links;
             CREATE TABLE staged (
                path TEXT PRIMARY KEY, mode INTEGER NOT NULL CHECK(mode IN (1,2,4)),
                object_id BLOB NOT NULL CHECK(length(object_id)=32)
             ) WITHOUT ROWID, STRICT;
             INSERT INTO staged(path,mode,object_id) SELECT path,mode,object_id FROM staged_before_links;
             DROP TABLE staged_before_links;",
        ).map_err(sql_error)?;
        let layout = match schema {
            crate::repository::GROUPED_METADATA_SCHEMA => 1,
            crate::repository::GROUPED_METADATA_CATALOG_SCHEMA => 2,
            _ => 0,
        };
        tx.execute("INSERT INTO typed_index_storage VALUES(1,?1)", [layout])
            .map_err(sql_error)?;
        tx.pragma_update(None, "user_version", crate::repository::TYPED_INDEX_SCHEMA)
            .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn existing_generation(c: &Connection) -> io::Result<i64> {
    match version(c)? {
        1 => Ok(0),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => generation(c),
        _ => invalid("unknown index schema"),
    }
}

pub(crate) fn removals(c: &Connection) -> io::Result<Vec<RepoPath>> {
    match version(c)? {
        1 | 2 => return Ok(Vec::new()),
        3..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let mut query = c
        .prepare("SELECT path FROM staged_removals ORDER BY path")
        .map_err(sql_error)?;
    let rows = query
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(sql_error)?;
    rows.map(|row| row.map_err(sql_error)?.parse().map_err(io::Error::other))
        .collect()
}

fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}

pub(crate) fn generation(c: &Connection) -> io::Result<i64> {
    c.query_row(
        "SELECT generation FROM index_clock WHERE singleton=1",
        [],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn bump(txn: &Transaction<'_>) -> io::Result<()> {
    txn.execute(
        "UPDATE index_clock SET generation=generation+1 WHERE singleton=1",
        [],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) enum RestoreOverlay {
    Unchanged,
    Removed,
    File(Mode, ObjectId),
}

/// Resolve an exact staged overlay row without reading its descendants.
pub(crate) fn restore_overlay(
    connection: &Connection,
    path: &RepoPath,
) -> io::Result<RestoreOverlay> {
    use rusqlite::OptionalExtension as _;
    let schema = version(connection)?;
    if schema == 1 {
        return Ok(RestoreOverlay::Unchanged);
    }
    if !(2..=crate::repository::MAX_REPOSITORY_SCHEMA).contains(&schema) {
        return invalid("unknown index schema");
    }
    let row = connection
        .query_row(
            "SELECT mode,object_id FROM staged WHERE path=?1",
            [path.as_str()],
            |row| Ok((row.get::<_, u8>(0)?, row.get::<_, [u8; 32]>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    let removed = schema >= 3
        && connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM staged_removals WHERE path=?1)",
                [path.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
    match (row, removed) {
        (None, false) => Ok(RestoreOverlay::Unchanged),
        (None, true) => Ok(RestoreOverlay::Removed),
        (Some((mode, id)), false) => Ok(RestoreOverlay::File(
            Mode::try_from(mode).map_err(io::Error::other)?,
            ObjectId(id),
        )),
        (Some(_), true) => invalid("staged index records both a file and its removal"),
    }
}

pub(crate) fn snapshot(c: &Connection) -> io::Result<(i64, Vec<StagedEntry>)> {
    match version(c)? {
        1 => return Ok((0, Vec::new())),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let clock = generation(c)?;
    let mut statement = c
        .prepare("SELECT path,mode,object_id FROM staged ORDER BY path")
        .map_err(sql_error)?;
    let mut entries = Vec::new();
    append_staged(&mut statement, [], &mut entries)?;
    Ok((clock, entries))
}

fn append_staged(
    statement: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
    entries: &mut Vec<StagedEntry>,
) -> io::Result<()> {
    let rows = statement
        .query_map(parameters, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u8>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(sql_error)?;
    for row in rows {
        let (path, stored_mode, raw) = row.map_err(sql_error)?;
        entries.push(StagedEntry {
            path: path.parse().map_err(io::Error::other)?,
            mode: Mode::try_from(stored_mode).map_err(io::Error::other)?,
            id: ObjectId(raw.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid index object ID")
            })?),
        });
    }
    Ok(())
}

/// The exact path and the contiguous BINARY range "path/" through "path0".
/// '/' and '0' are adjacent in ASCII. Bind values rather than interpreting
/// wildcard characters in the portable path as SQL patterns.
pub(crate) fn snapshot_under<'a>(
    c: &Connection,
    scopes: impl IntoIterator<Item = &'a RepoPath>,
) -> io::Result<(Vec<StagedEntry>, Vec<RepoPath>)> {
    let schema = version(c)?;
    match schema {
        1 => return Ok((Vec::new(), Vec::new())),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let mut staged = c
        .prepare(
            "SELECT path,mode,object_id FROM staged
         WHERE path=?1 OR (path>=?2 AND path<?3) ORDER BY path",
        )
        .map_err(sql_error)?;
    let mut removed = if schema >= 3 {
        Some(
            c.prepare(
                "SELECT path FROM staged_removals
             WHERE path=?1 OR (path>=?2 AND path<?3) ORDER BY path",
            )
            .map_err(sql_error)?,
        )
    } else {
        None
    };
    let mut staged_entries = Vec::new();
    let mut removed_entries = Vec::new();
    for scope in scopes {
        let prefix = scope.as_str();
        let lower = format!("{prefix}/");
        let upper = format!("{prefix}0");
        append_staged(
            &mut staged,
            params![prefix, &lower, &upper],
            &mut staged_entries,
        )?;
        if let Some(query) = &mut removed {
            let rows = query
                .query_map(params![prefix, &lower, &upper], |r| r.get::<_, String>(0))
                .map_err(sql_error)?;
            for row in rows {
                removed_entries.push(row.map_err(sql_error)?.parse().map_err(io::Error::other)?);
            }
        }
    }
    Ok((staged_entries, removed_entries))
}

pub(crate) fn capture_file_from(
    root: &Dir,
    pool: &crate::pool::LoosePool,
    path: RepoPath,
) -> io::Result<StagedEntry> {
    let file = open_stage_file(root, &path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return invalid("only ordinary files can be staged in this version");
    }
    let handle = same_file::Handle::from_file(file.try_clone()?)?;
    let id = pool.put_blob(&file, before.len())?;
    let after = file.metadata()?;
    let final_file = open_stage_file(root, &path)?;
    if same_file::Handle::from_file(final_file)? != handle
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || mode(&before) != mode(&after)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} changed while it was staged", path.as_str()),
        ));
    }
    Ok(StagedEntry {
        path,
        mode: mode(&before),
        id,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn capture_file_or_link(
    root: &Dir,
    pool: &crate::pool::LoosePool,
    path: RepoPath,
) -> io::Result<StagedEntry> {
    let (parent, leaf) = stage_parent(root, &path)?;
    let before = parent.symlink_metadata(leaf)?;
    if !before.is_symlink() {
        return capture_file_from(root, pool, path);
    }
    let contents = crate::native_link::observe_worktree_target(&parent, Path::new(leaf), &before)?;
    if contents.is_empty() || contents.len() as u64 > crate::materialize::MAX_LINK_TARGET {
        return invalid("symbolic link target is empty or exceeds 4096 bytes");
    }
    let target = std::str::from_utf8(&contents).map_err(io::Error::other)?;
    crate::checkout::links::validate_spelling(path.as_str(), target)?;
    // Re-resolve without following ancestors: a link moved together with its
    // former parent must not be confused with the current path.
    let (final_parent, final_leaf) = stage_parent(root, &path)?;
    let current =
        crate::native_link::observe_worktree_target(&final_parent, Path::new(final_leaf), &before)?;
    if current != contents {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "symbolic link changed during staging",
        ));
    }
    let id = pool.put_blob(contents.as_slice(), contents.len() as u64)?;
    Ok(StagedEntry {
        path,
        mode: Mode::Symlink,
        id,
    })
}

fn stage_parent<'a>(root: &Dir, path: &'a RepoPath) -> io::Result<(Dir, &'a str)> {
    match path.as_str().rsplit_once('/') {
        Some((parent, name)) => Ok((
            crate::restore::open_parent(root.try_clone()?, parent)?,
            name,
        )),
        None => Ok((root.try_clone()?, path.as_str())),
    }
}

fn open_stage_file(root: &Dir, path: &RepoPath) -> io::Result<File> {
    let (parent, name) = stage_parent(root, path)?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = match parent.open_with(name, &options) {
        Ok(file) => file.into_std(),
        // A no-follow open of a link fails with ELOOP; name the real limit.
        Err(error) if parent.symlink_metadata(name).is_ok_and(|m| m.is_symlink()) => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} is a symbolic link; use add --safe-links with explicit paths on Linux or macOS ({error})",
                    path.as_str()
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                error.kind(),
                format!("{}: not found in the working tree", path.as_str()),
            ));
        }
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return invalid("only ordinary files can be staged");
    }
    Ok(file)
}

#[cfg(unix)]
pub(crate) fn mode(meta: &Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        Mode::Executable
    } else {
        Mode::File
    }
}

#[cfg(not(unix))]
pub(crate) fn mode(_: &Metadata) -> Mode {
    Mode::File
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, why))
}

#[cfg(test)]
mod recursive_stage_tests {
    use super::*;

    fn scoped_fixture(root: &Path) -> Repository {
        use crate::format::Identity;
        let repo = Repository::initialize(root).unwrap();
        for path in ["scan/deep", "scan/ignored", "elsewhere"] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for (path, data) in [
            ("scan/old", b"exact old bytes".as_slice()),
            ("scan/deep/gone", b"missing descendant"),
            ("scan/ignored/gone", b"missing ignored tracked file"),
            ("elsewhere/gone", b"outside scope"),
        ] {
            std::fs::write(root.join(path), data).unwrap();
        }
        repo.stage_files(
            [
                "scan/old",
                "scan/deep/gone",
                "scan/ignored/gone",
                "elsewhere/gone",
            ]
            .into_iter()
            .map(|path| path.parse().unwrap())
            .collect(),
        )
        .unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"x@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"exact scoped fixture".to_vec(),
        )
        .unwrap();
        repo
    }

    #[test]
    fn recursive_deletions_stage_an_exact_move_and_leave_outside_paths_untouched() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = scoped_fixture(root);
        fs::rename(root.join("scan/old"), root.join("scan/new")).unwrap();
        fs::remove_file(root.join("scan/deep/gone")).unwrap();
        fs::remove_file(root.join("scan/ignored/gone")).unwrap();
        fs::remove_file(root.join("elsewhere/gone")).unwrap();
        fs::write(root.join(".ravelignore"), b"scan/ignored/\n").unwrap();
        fs::write(root.join("scan/ignored/keep"), b"ignored and untracked").unwrap();
        let scope = || RecursiveAdd::Directories(vec!["scan".parse().unwrap()]);
        assert_eq!(repo.stage_recursive(scope()).unwrap().len(), 1);
        let db = database(&root.join(".ravel"), false).unwrap();
        assert!(removals(&db).unwrap().is_empty());
        assert_eq!(repo.unstage(vec!["scan/new".parse().unwrap()]).unwrap(), 1);
        fs::write(root.join("scan/staged-only"), b"explicit snapshot").unwrap();
        repo.stage_files(vec!["scan/staged-only".parse().unwrap()])
            .unwrap();
        fs::remove_file(root.join("scan/staged-only")).unwrap();
        let stage_before = existing_generation(&db).unwrap();
        let applied = repo.stage_recursive_with_deletions(scope()).unwrap();
        assert_eq!(applied.entries.len(), 1);
        assert_eq!(applied.entries[0].path.as_str(), "scan/new");
        assert_eq!(
            applied
                .removed
                .iter()
                .map(RepoPath::as_str)
                .collect::<Vec<_>>(),
            vec!["scan/deep/gone", "scan/ignored/gone", "scan/old"]
        );
        assert_eq!(removals(&db).unwrap(), applied.removed);
        assert_eq!(existing_generation(&db).unwrap(), stage_before + 1);
        assert_eq!(fs::read(root.join("scan/new")).unwrap(), b"exact old bytes");
        assert_eq!(
            fs::read(root.join("scan/ignored/keep")).unwrap(),
            b"ignored and untracked"
        );
        let main = "main".parse().unwrap();
        let old = repo.read_branch(&main).unwrap();
        let new = repo
            .commit_staged(
                &main,
                crate::format::Identity {
                    name: b"Fixture".to_vec(),
                    email: b"x@example.test".to_vec(),
                    seconds: 2,
                    offset_minutes: 0,
                },
                b"Scoped worktree move".to_vec(),
            )
            .unwrap();
        let before = repo.tree_files(old).unwrap();
        let after = repo.tree_files(Some(new)).unwrap();
        assert_eq!(after["scan/new"], before["scan/old"]);
        assert_eq!(after["elsewhere/gone"], before["elsewhere/gone"]);
        assert_eq!(
            after["scan/staged-only"].1,
            crate::object::blob_id(b"explicit snapshot")
        );
        for path in &applied.removed {
            assert!(!after.contains_key(path));
        }
    }

    #[test]
    fn mixed_recursive_capture_combines_directories_files_and_named_tracked_deletions() {
        use std::fs;
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path();
        let repo = scoped_fixture(root);
        fs::write(root.join("README.md"), b"exact root file").unwrap();
        fs::write(root.join("scan/new"), b"inside named directory").unwrap();
        fs::write(root.join("another"), b"outside requested paths").unwrap();
        fs::remove_file(root.join("elsewhere/gone")).unwrap();
        let scope = |extra| {
            let mut paths = vec!["README.md", "scan", "scan/new", "elsewhere/gone"];
            paths.extend(extra);
            RecursiveAdd::Paths(
                paths
                    .into_iter()
                    .map(|path| path.parse().unwrap())
                    .collect(),
            )
        };
        let db = database(&root.join(".ravel"), false).unwrap();
        let start = existing_generation(&db).unwrap();
        assert!(repo.stage_recursive(scope(None)).is_err());
        assert!(
            repo.stage_recursive_with_deletions(scope(Some("not-present")))
                .is_err()
        );
        assert!(
            repo.stage_recursive_with_deletions(scope(Some("README.md/not-a-directory")))
                .is_err()
        );
        assert!(
            repo.stage_recursive_profile(
                scope(None),
                RecursiveStagePolicy {
                    include_deletions: true,
                    safe_links: false
                },
                RecursiveBudget {
                    max_entries: 1,
                    ..RecursiveBudget::default()
                },
            )
            .is_err()
        );
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(removals(&db).unwrap().is_empty());
        assert_eq!(existing_generation(&db).unwrap(), start);
        let applied = repo.stage_recursive_with_deletions(scope(None)).unwrap();
        let selected = applied
            .entries
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>();
        assert!(selected.contains(&"README.md"));
        assert_eq!(selected.iter().filter(|p| **p == "scan/new").count(), 1);
        assert!(!selected.contains(&"another"));
        assert_eq!(
            applied.removed,
            ["elsewhere/gone".parse::<RepoPath>().unwrap()]
        );
        assert_eq!(existing_generation(&db).unwrap(), start + 1);
        assert_eq!(
            fs::read(root.join("README.md")).unwrap(),
            b"exact root file"
        );
    }

    #[test]
    fn explicit_recursive_paths_use_the_discovery_allowance_not_the_legacy_scope_count() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        let paths = (0..48)
            .map(|n| {
                let name = format!("source-{n:02}.txt");
                std::fs::write(root.join(&name), n.to_string()).unwrap();
                name.parse::<RepoPath>().unwrap()
            })
            .collect::<Vec<_>>();
        assert!(
            repo.stage_recursive_profile(
                RecursiveAdd::Paths(paths.clone()),
                RecursiveStagePolicy::default(),
                RecursiveBudget {
                    max_entries: 47,
                    ..RecursiveBudget::default()
                },
            )
            .is_err()
        );
        assert!(repo.staged_entries().unwrap().is_empty());
        assert_eq!(
            repo.stage_recursive(RecursiveAdd::Paths(paths))
                .unwrap()
                .len(),
            48
        );
    }

    #[cfg(windows)]
    #[test]
    fn mixed_recursive_capture_does_not_use_a_case_alias_for_an_explicit_leaf() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        std::fs::create_dir(root.join("source")).unwrap();
        std::fs::write(root.join("source/pin"), b"nested file").unwrap();
        std::fs::write(root.join("ReadMe.TXT"), b"canonical leaf").unwrap();
        let scope = |name: &str| {
            RecursiveAdd::Paths(
                ["source", name]
                    .into_iter()
                    .map(|path| path.parse().unwrap())
                    .collect(),
            )
        };
        assert!(repo.stage_recursive(scope("README.txt")).is_err());
        assert!(repo.staged_entries().unwrap().is_empty());
        let entries = repo.stage_recursive(scope("ReadMe.TXT")).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            ["ReadMe.TXT", "source/pin"]
        );
    }

    #[test]
    fn recursive_deletions_require_a_tracked_scope_and_recheck_absence_before_publication() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = scoped_fixture(root);
        let explicit = |p: &str| RecursiveAdd::Directories(vec![p.parse().unwrap()]);
        assert!(
            repo.stage_recursive_with_deletions(explicit("untracked-missing"))
                .is_err()
        );
        fs::remove_file(root.join("scan/deep/gone")).unwrap();
        fs::remove_dir(root.join("scan/deep")).unwrap();
        let stage = repo
            .stage_recursive_with_deletions(explicit("scan/deep"))
            .unwrap();
        assert!(stage.entries.is_empty());
        assert_eq!(stage.removed[0].as_str(), "scan/deep/gone");
        assert_eq!(repo.unstage(stage.removed).unwrap(), 1);

        fs::write(root.join("scan/new"), b"would have staged").unwrap();
        let failed = repo
            .stage_recursive_with(
                explicit("scan"),
                RecursiveStagePolicy {
                    include_deletions: true,
                    safe_links: false,
                },
                RecursiveBudget::default(),
                || {
                    fs::create_dir(root.join("scan/deep")).unwrap();
                    fs::write(root.join("scan/deep/gone"), b"anything").unwrap();
                },
            )
            .unwrap_err();
        assert_eq!(failed.kind(), io::ErrorKind::WouldBlock);
        assert!(repo.staged_entries().unwrap().is_empty());
        let db = database(&root.join(".ravel"), false).unwrap();
        assert!(removals(&db).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn recursive_deletions_do_not_follow_a_replacement_link() {
        use std::fs;
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = scoped_fixture(root);
        fs::remove_file(root.join("scan/deep/gone")).unwrap();
        fs::remove_dir(root.join("scan/deep")).unwrap();
        symlink(root.join("elsewhere"), root.join("scan/deep")).unwrap();
        fs::write(root.join("scan/new"), b"do not partially stage").unwrap();
        assert!(
            repo.stage_recursive_with_deletions(RecursiveAdd::Directories(vec![
                "scan".parse().unwrap()
            ]))
            .is_err()
        );
        assert!(repo.staged_entries().unwrap().is_empty());
        let db = database(&root.join(".ravel"), false).unwrap();
        assert!(removals(&db).unwrap().is_empty());
        assert_eq!(
            fs::read(root.join("scan/deep/gone")).unwrap(),
            b"outside scope"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn recursive_safe_links_capture_literal_moves_without_visiting_targets() {
        use std::{fs, os::unix::fs::symlink};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = scoped_fixture(root);
        let scope = || RecursiveAdd::Directories(vec!["scan".parse().unwrap()]);
        let policy = RecursiveStagePolicy {
            include_deletions: true,
            safe_links: true,
        };
        let commit = || {
            repo.commit_staged(
                &"main".parse().unwrap(),
                crate::format::Identity {
                    name: b"Fixture".to_vec(),
                    email: b"x@example.test".to_vec(),
                    seconds: 2,
                    offset_minutes: 0,
                },
                b"Committed literal links".to_vec(),
            )
            .unwrap()
        };
        symlink("../elsewhere", root.join("scan/old-link")).unwrap();
        assert!(repo.stage_recursive(scope()).is_err());
        assert!(repo.staged_entries().unwrap().is_empty());
        repo.stage_files_and_links(vec!["scan/old-link".parse().unwrap()])
            .unwrap();
        let before = repo.tree_files(Some(commit())).unwrap();

        fs::rename(root.join("scan/old-link"), root.join("scan/new-link")).unwrap();
        fs::write(root.join("elsewhere/unstaged"), b"must not be visited").unwrap();
        fs::write(root.join("scan/new-file"), b"legitimate addition").unwrap();
        fs::write(root.join(".ravelignore"), b"scan/skip-link\n").unwrap();
        symlink("../../outside", root.join("scan/skip-link")).unwrap();
        let empty = repo
            .stage_recursive_profile(
                scope(),
                policy,
                RecursiveBudget {
                    max_entries: 1,
                    ..RecursiveBudget::default()
                },
            )
            .unwrap_err();
        assert_eq!(empty.kind(), io::ErrorKind::InvalidInput);
        assert!(repo.staged_entries().unwrap().is_empty());

        let staged = repo
            .stage_recursive_profile(scope(), policy, RecursiveBudget::default())
            .unwrap();
        assert_eq!(staged.removed, vec!["scan/old-link".parse().unwrap()]);
        assert_eq!(
            staged
                .entries
                .iter()
                .map(|e| e.path.as_str())
                .collect::<Vec<_>>(),
            [
                "scan/deep/gone",
                "scan/ignored/gone",
                "scan/new-file",
                "scan/new-link",
                "scan/old"
            ]
        );
        assert_eq!(staged.entries[3].mode, Mode::Symlink);
        assert_eq!(staged.entries[3].id, before["scan/old-link"].1);
        let after = repo.tree_files(Some(commit())).unwrap();
        assert_eq!(after["scan/new-link"], before["scan/old-link"]);
        assert_eq!(after["elsewhere/gone"], before["elsewhere/gone"]);
        for path in ["scan/old-link", "scan/skip-link", "elsewhere/unstaged"] {
            assert!(!after.contains_key(path));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn recursive_safe_link_deletion_rechecks_and_never_accepts_an_unsafe_link() {
        use std::{fs, os::unix::fs::symlink};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = scoped_fixture(root);
        let scope = || RecursiveAdd::Directories(vec!["scan".parse().unwrap()]);
        let policy = RecursiveStagePolicy {
            include_deletions: true,
            safe_links: true,
        };
        let link = root.join("scan/checked-link");
        symlink("old", &link).unwrap();
        repo.stage_files_and_links(vec!["scan/checked-link".parse().unwrap()])
            .unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            crate::format::Identity {
                name: b"Fixture".to_vec(),
                email: b"x@example.test".to_vec(),
                seconds: 2,
                offset_minutes: 0,
            },
            b"Scoped link fixture".to_vec(),
        )
        .unwrap();
        fs::remove_file(&link).unwrap();
        let race = repo
            .stage_recursive_with(scope(), policy, RecursiveBudget::default(), || {
                symlink("old", &link).unwrap();
            })
            .unwrap_err();
        assert_eq!(race.kind(), io::ErrorKind::WouldBlock);
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(
            removals(&database(&root.join(".ravel"), false).unwrap())
                .unwrap()
                .is_empty()
        );
        symlink("../../outside", root.join("scan/unsafe")).unwrap();
        let invalid = repo
            .stage_recursive_profile(scope(), policy, RecursiveBudget::default())
            .unwrap_err();
        assert!(invalid.to_string().contains("leaves the repository"));
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(
            removals(&database(&root.join(".ravel"), false).unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn staged_index_change_invalidates_a_recursive_capture() {
        let temp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(temp.path()).unwrap();
        std::fs::write(temp.path().join("kept"), b"initial stage").unwrap();
        repo.stage_files(vec!["kept".parse().unwrap()]).unwrap();
        std::fs::create_dir(temp.path().join("scan")).unwrap();
        std::fs::write(temp.path().join("scan/pending"), b"pending addition").unwrap();
        let err = repo
            .stage_recursive_with(
                RecursiveAdd::Directories(vec!["scan".parse().unwrap()]),
                RecursiveStagePolicy::default(),
                RecursiveBudget::default(),
                || {
                    assert_eq!(repo.unstage(vec!["kept".parse().unwrap()]).unwrap(), 1);
                },
            )
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert!(repo.staged_entries().unwrap().is_empty());
        assert_eq!(
            std::fs::read(temp.path().join("scan/pending")).unwrap(),
            b"pending addition"
        );
    }
}
