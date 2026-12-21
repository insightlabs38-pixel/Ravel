//! Compare a pinned revision, staging snapshot, or observed working files.
//! This command is read-only; it never puts observed bytes in the pool.
use crate::{
    format::Mode,
    history::load_commit,
    index,
    object::ObjectId,
    path::{PathScope, RepoPath},
    pool::copy_hashed,
    refs::read_branch,
    repository::{Repository, database, sql_error},
    restore::open_directory,
    selector::{Revision, resolve},
    text_diff::{TEXT_LIMIT, TextDiff, compare_review_lines as compare_lines},
    transition::{Files, ordered_files},
    workspace::active_branch,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

const RESPONSE_BUDGET: usize = 32 << 20;
type Node = (Mode, ObjectId);

pub enum Comparison<'a> {
    Staged,
    Working,
    Revisions(&'a Revision, &'a Revision),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Add,
    Delete,
    Modify,
    Rename,
    Incompatible,
}

#[derive(Debug, Serialize)]
pub struct DiffRow {
    pub path: String,
    pub prior_path: Option<String>,
    pub kind: DiffKind,
    pub before: Option<String>,
    pub after: Option<String>,
    pub old_mode: Option<u8>,
    pub new_mode: Option<u8>,
    pub text: Option<TextDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gitlink: Option<GitlinkDiff>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GitlinkVersion {
    pub algorithm: &'static str,
    pub commit: String,
}

#[derive(Debug, Serialize)]
pub struct GitlinkDiff {
    pub before: Option<GitlinkVersion>,
    pub after: Option<GitlinkVersion>,
}

impl Repository {
    pub fn diff(&self, comparison: Comparison<'_>, with_edits: bool) -> io::Result<Vec<DiffRow>> {
        self.diff_at(comparison, with_edits, None)
    }

    /// Diff literal paths and their descendants. A rename is included when
    /// either endpoint is selected, with ambiguity evaluated across the tree.
    pub fn diff_under(
        &self,
        comparison: Comparison<'_>,
        with_edits: bool,
        paths: &[RepoPath],
    ) -> io::Result<Vec<DiffRow>> {
        let scope = PathScope::new(paths, "diff needs 1–32 literal selected paths")?;
        self.diff_at(comparison, with_edits, Some(&scope))
    }

    fn diff_at(
        &self,
        comparison: Comparison<'_>,
        with_edits: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<Vec<DiffRow>> {
        let _worktree = match comparison {
            Comparison::Working => Some(self.lock_worktree(false)?),
            _ => None,
        };
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let (tip, target, staged) = match comparison {
            Comparison::Revisions(from, to) => (
                Some(resolve(self, &tx, from)?),
                Some(resolve(self, &tx, to)?),
                None,
            ),
            Comparison::Staged | Comparison::Working => {
                if matches!(comparison, Comparison::Working) {
                    crate::journal::ensure_file_idle(&tx)?;
                }
                let head = read_branch(&tx, &active_branch(&tx)?)?;
                let staged = match scope.filter(|_| matches!(comparison, Comparison::Working)) {
                    Some(selected) => index::snapshot_under(&tx, selected.roots())?,
                    None => (index::snapshot(&tx)?.1, index::removals(&tx)?),
                };
                (head, None, Some(staged))
            }
        };
        tx.commit().map_err(sql_error)?;
        if let Some(to) = target {
            return self.diff_commit_at(tip, to, with_edits, scope);
        }
        let committed = match scope.filter(|_| matches!(comparison, Comparison::Working)) {
            Some(selected) => self.commit_files_under(tip, selected.roots())?,
            None => self.tree_files(tip)?,
        };
        let mut report = Report::default();
        let (adds, removes) = staged.ok_or_else(|| io::Error::other("staging snapshot missing"))?;
        let (baseline, mut staged) = if matches!(comparison, Comparison::Staged) {
            (Some(committed.clone()), committed)
        } else {
            (None, committed)
        };
        for path in removes {
            staged.remove(&path);
        }
        for add in adds {
            staged.insert(add.path, (add.mode, add.id));
        }
        if let Some(committed) = baseline {
            self.diff_maps(&committed, &staged, with_edits, &mut report, scope)?;
        } else {
            let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
            for (path, old) in staged {
                match capture(&root, &path, old.0)? {
                    Working::File(new, content) if new != old => {
                        let text = if old.1 == new.1 {
                            compare_lines(Some(b""), Some(b""), false)
                        } else {
                            let before = self.content(old.1)?;
                            compare_lines(before.as_deref(), content.as_deref(), with_edits)
                        };
                        report.push(row(
                            &path,
                            Some(old),
                            Some(new),
                            DiffKind::Modify,
                            Some(text),
                        ))?;
                    }
                    Working::Missing => {
                        let old_content = self.content(old.1)?;
                        report.push(row(
                            &path,
                            Some(old),
                            None,
                            DiffKind::Delete,
                            Some(compare_lines(old_content.as_deref(), Some(b""), with_edits)),
                        ))?;
                    }
                    Working::Incompatible => {
                        report.push(row(&path, Some(old), None, DiffKind::Incompatible, None))?;
                    }
                    Working::File(_, _) => (),
                }
            }
        }
        Ok(report.rows)
    }

    /// Identify the changed names and modes in committed Trees without
    /// opening Blob bodies. This is not a content-health check.
    pub fn changed_revision_paths(
        &self,
        from: &Revision,
        to: &Revision,
    ) -> io::Result<Vec<RepoPath>> {
        self.changed_revision_paths_at(from, to, None)
    }

    pub fn changed_revision_paths_under(
        &self,
        from: &Revision,
        to: &Revision,
        paths: &[RepoPath],
    ) -> io::Result<Vec<RepoPath>> {
        let scope = PathScope::new(paths, "diff needs 1–32 literal selected paths")?;
        self.changed_revision_paths_at(from, to, Some(&scope))
    }

    pub fn changed_revision_paths_manifest(
        &self,
        from: &Revision,
        to: &Revision,
        input: impl io::BufRead,
        manifest_bytes: u64,
    ) -> io::Result<Vec<RepoPath>> {
        let scope = PathScope::from_manifest(input, manifest_bytes)?;
        self.changed_revision_paths_at(from, to, Some(&scope))
    }

    fn changed_revision_paths_at(
        &self,
        from: &Revision,
        to: &Revision,
        scope: Option<&PathScope>,
    ) -> io::Result<Vec<RepoPath>> {
        let mut db = crate::repository::database_read_only(&self.info().root.join(".ravel"))?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let old = resolve(self, &snapshot, from)?;
        let new = resolve(self, &snapshot, to)?;
        snapshot.commit().map_err(sql_error)?;
        let (before, after) = self.revision_tree_candidates(old, new, scope)?;
        let mut bytes = 0;
        let mut paths = Vec::new();
        for (path, before, after) in ordered_files(&before, &after) {
            if before != after {
                bytes += path.as_str().len() + 16;
                if bytes > RESPONSE_BUDGET {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "path diff exceeds response budget",
                    ));
                }
                paths.push(path.clone());
            }
        }
        Ok(paths)
    }

    fn revision_tree_candidates(
        &self,
        old: ObjectId,
        new: ObjectId,
        scope: Option<&PathScope>,
    ) -> io::Result<(Files, Files)> {
        let before = load_commit(self, old)?.root;
        let after = if old == new {
            before
        } else {
            load_commit(self, new)?.root
        };
        // The paired walk checks differing Trees and prunes equal identities.
        let mut budget = 2_000_000;
        match scope {
            Some(scope) => crate::tree_review::changed_tree_files_under(
                self,
                before,
                after,
                scope.roots(),
                &mut budget,
            ),
            None => crate::tree_review::changed_tree_files(self, before, after, &mut budget),
        }
    }

    pub fn diff_commit(
        &self,
        old: Option<ObjectId>,
        new: ObjectId,
        with_edits: bool,
    ) -> io::Result<Vec<DiffRow>> {
        self.diff_commit_at(old, new, with_edits, None)
    }

    fn diff_commit_at(
        &self,
        old: Option<ObjectId>,
        new: ObjectId,
        with_edits: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<Vec<DiffRow>> {
        let mut report = Report::default();
        let (before, after) = if let Some(old) = old {
            // Detailed output retains cross-scope rename detection.
            self.revision_tree_candidates(old, new, None)?
        } else {
            (Files::new(), self.tree_files(Some(new))?)
        };
        self.diff_maps(&before, &after, with_edits, &mut report, scope)?;
        Ok(report.rows)
    }

    fn diff_maps(
        &self,
        old: &Files,
        new: &Files,
        with_edits: bool,
        report: &mut Report,
        scope: Option<&PathScope>,
    ) -> io::Result<()> {
        self.diff_pairs(|| ordered_files(old, new), with_edits, report, scope)
    }

    fn diff_pairs<'a, I>(
        &self,
        pairs: impl Fn() -> I,
        with_edits: bool,
        report: &mut Report,
        scope: Option<&PathScope>,
    ) -> io::Result<()>
    where
        I: Iterator<Item = (&'a RepoPath, Option<Node>, Option<Node>)>,
    {
        let content = |_, _: &RepoPath, id| self.content(id);
        let verify = |_, _: &RepoPath, id| self.pool().verify_blob(id);
        match scope {
            Some(scope) => {
                compare_pairs(pairs, with_edits, report, content, verify, false, |path| {
                    scope.contains(path.as_str())
                })
            }
            None => compare_pairs(pairs, with_edits, report, content, verify, false, |_| true),
        }
    }

    pub(crate) fn content(&self, id: ObjectId) -> io::Result<Option<Vec<u8>>> {
        let mut buf = Preview::default();
        self.pool().copy_blob(id, &mut buf)?;
        Ok(buf.bytes())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Side {
    Before,
    After,
}

pub(crate) fn diff_composed_maps(
    old: &Files,
    new: &Files,
    with_edits: bool,
    content: impl Fn(Side, &RepoPath, ObjectId) -> io::Result<Option<Vec<u8>>>,
    verify: impl Fn(Side, &RepoPath, ObjectId) -> io::Result<()>,
) -> io::Result<Vec<DiffRow>> {
    let mut report = Report::default();
    compare_pairs(
        || ordered_files(old, new),
        with_edits,
        &mut report,
        content,
        verify,
        true,
        |_| true,
    )?;
    Ok(report.rows)
}

fn compare_pairs<'a, I>(
    pairs: impl Fn() -> I,
    with_edits: bool,
    report: &mut Report,
    content: impl Fn(Side, &RepoPath, ObjectId) -> io::Result<Option<Vec<u8>>>,
    verify: impl Fn(Side, &RepoPath, ObjectId) -> io::Result<()>,
    separate_sources: bool,
    selected: impl Fn(&RepoPath) -> bool,
) -> io::Result<()>
where
    I: Iterator<Item = (&'a RepoPath, Option<Node>, Option<Node>)>,
{
    let mut removed = BTreeMap::new();
    let mut added = BTreeMap::new();
    for (path, before, after) in pairs() {
        match (before, after) {
            (Some(node), None) => unique(&mut removed, node, path),
            (None, Some(node)) => unique(&mut added, node, path),
            _ => (),
        }
    }
    for (path, before, after) in pairs() {
        if before == after {
            continue;
        }
        if let Some(node) = before.filter(|_| after.is_none()) {
            let key = (node.0 as u8, node.1);
            if let (Some(Some(_)), Some(Some(_))) = (removed.get(&key), added.get(&key)) {
                continue;
            }
        }
        if let Some(node) = after.filter(|_| before.is_none()) {
            let key = (node.0 as u8, node.1);
            if let (Some(Some(prior)), Some(Some(_))) = (removed.get(&key), added.get(&key)) {
                if !selected(path) && !selected(prior) {
                    continue;
                }
                // A rename is byte-and-mode exact, never inferred from a partial ID.
                let mut entry = row(path, Some(node), Some(node), DiffKind::Rename, None);
                if node.0 == Mode::Gitlink {
                    let before = gitlink_version(content(Side::Before, prior, node.1)?)?;
                    let after = if separate_sources {
                        gitlink_version(content(Side::After, path, node.1)?)?
                    } else {
                        before.clone()
                    };
                    entry.gitlink = Some(GitlinkDiff {
                        before: Some(before),
                        after: Some(after),
                    });
                } else {
                    verify(Side::Before, prior, node.1)?;
                    if separate_sources {
                        verify(Side::After, path, node.1)?;
                    }
                }
                entry.prior_path = Some(prior.as_str().to_owned());
                report.push(entry)?;
                continue;
            }
        }
        if !selected(path) {
            continue;
        }
        let kind = match (before, after) {
            (None, Some(_)) => DiffKind::Add,
            (Some(_), None) => DiffKind::Delete,
            _ => DiffKind::Modify,
        };
        if [before, after]
            .into_iter()
            .flatten()
            .any(|node| node.0 == Mode::Gitlink)
        {
            let pin = |side, node: Option<Node>| -> io::Result<Option<GitlinkVersion>> {
                match node {
                    Some((Mode::Gitlink, id)) => {
                        gitlink_version(content(side, path, id)?).map(Some)
                    }
                    Some((_, id)) => {
                        verify(side, path, id)?;
                        Ok(None)
                    }
                    None => Ok(None),
                }
            };
            let mut entry = row(path, before, after, kind, None);
            entry.gitlink = Some(GitlinkDiff {
                before: pin(Side::Before, before)?,
                after: pin(Side::After, after)?,
            });
            report.push(entry)?;
            continue;
        }
        let text = if let (Some(old), Some(new)) = (before, after) {
            if old.1 == new.1 {
                verify(Side::Before, path, old.1)?;
                if separate_sources {
                    verify(Side::After, path, new.1)?;
                }
                compare_lines(Some(b""), Some(b""), false)
            } else {
                let a = content(Side::Before, path, old.1)?;
                let b = content(Side::After, path, new.1)?;
                compare_lines(a.as_deref(), b.as_deref(), with_edits)
            }
        } else {
            let a = match before {
                Some(node) => content(Side::Before, path, node.1)?,
                None => Some(Vec::new()),
            };
            let b = match after {
                Some(node) => content(Side::After, path, node.1)?,
                None => Some(Vec::new()),
            };
            compare_lines(a.as_deref(), b.as_deref(), with_edits)
        };
        report.push(row(path, before, after, kind, Some(text)))?;
    }
    Ok(())
}
fn gitlink_version(body: Option<Vec<u8>>) -> io::Result<GitlinkVersion> {
    let body = body.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Gitlink pointer exceeds decoded limit",
        )
    })?;
    let id = crate::git_exchange::decode_gitlink_bytes(&body)?;
    let algorithm = crate::git_exchange::GitAlgorithm::from_hash(id.kind())?.name();
    Ok(GitlinkVersion {
        algorithm,
        commit: id.to_string(),
    })
}

fn unique<'a>(
    map: &mut BTreeMap<(u8, ObjectId), Option<&'a RepoPath>>,
    key: Node,
    path: &'a RepoPath,
) {
    map.entry((key.0 as u8, key.1))
        .and_modify(|value| *value = None)
        .or_insert(Some(path));
}

fn row(
    path: &RepoPath,
    old: Option<Node>,
    new: Option<Node>,
    kind: DiffKind,
    text: Option<TextDiff>,
) -> DiffRow {
    DiffRow {
        path: path.as_str().to_owned(),
        prior_path: None,
        kind,
        before: old.map(|node| node.1.to_string()),
        after: new.map(|node| node.1.to_string()),
        old_mode: old.map(|node| node.0 as u8),
        new_mode: new.map(|node| node.0 as u8),
        text,
        gitlink: None,
    }
}

#[derive(Default)]
struct Report {
    rows: Vec<DiffRow>,
    bytes: usize,
}

impl Report {
    fn push(&mut self, row: DiffRow) -> io::Result<()> {
        self.bytes += 256
            + row.path.len()
            + row.prior_path.as_ref().map_or(0, String::len)
            + if row.gitlink.is_some() { 240 } else { 0 }
            + row
                .text
                .as_ref()
                .map_or(0, |t| t.edits.iter().map(|e| e.text.len() + 64).sum());
        if self.bytes > RESPONSE_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "diff exceeds result budget; use --stat, --path, or a narrower revision range",
            ));
        }
        self.rows.push(row);
        Ok(())
    }
}

#[derive(Default)]
struct Preview {
    bytes: Vec<u8>,
    oversize: bool,
}

impl Preview {
    fn bytes(self) -> Option<Vec<u8>> {
        (!self.oversize).then_some(self.bytes)
    }
}

impl Write for Preview {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if !self.oversize {
            if input.len() > TEXT_LIMIT - self.bytes.len() {
                self.oversize = true;
                self.bytes = Vec::new();
            } else {
                self.bytes.extend_from_slice(input);
            }
        }
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Working {
    File(Node, Option<Vec<u8>>),
    Missing,
    Incompatible,
}

fn capture(root: &Dir, path: &RepoPath, _expected: Mode) -> io::Result<Working> {
    let (parent, name) = path
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()));
    let mut location = root.try_clone()?;
    for part in parent.split('/').filter(|part| !part.is_empty()) {
        match location.symlink_metadata(part) {
            Ok(m) if m.is_dir() => location = open_directory(location, part)?,
            Ok(_) => return Ok(Working::Incompatible),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Working::Missing),
            Err(e) => return Err(e),
        }
    }
    match location.symlink_metadata(name) {
        Ok(m) if m.is_file() => (),
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        Ok(m) if m.is_symlink() && _expected == Mode::Symlink => {
            let bytes = match crate::native_link::observe_worktree_target(
                &location,
                std::path::Path::new(name),
                &m,
            ) {
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    return Ok(Working::Incompatible);
                }
                bytes => bytes?,
            };
            let id = crate::object::blob_id(&bytes);
            return Ok(Working::File(
                (Mode::Symlink, id),
                (bytes.len() <= TEXT_LIMIT).then_some(bytes),
            ));
        }
        Ok(_) => return Ok(Working::Incompatible),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Working::Missing),
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let mut file = location.open_with(name, &options)?.into_std();
    let before = file.metadata()?;
    let identity = same_file::Handle::from_file(file.try_clone()?)?;
    if !before.is_file() {
        return Ok(Working::Incompatible);
    }
    let mut preview = Preview::default();
    let id = copy_hashed(&mut file, &mut preview, before.len())?;
    let after = file.metadata()?;
    let current = location.open_with(name, &options)?.into_std();
    if same_file::Handle::from_file(current)? != identity
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || index::mode(&before) != index::mode(&after)
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{} changed during diff", path.as_str()),
        ));
    }
    Ok(Working::File((index::mode(&after), id), preview.bytes()))
}

#[cfg(test)]
mod ordered_diff_tests {
    use super::*;
    use std::{collections::BTreeSet, hint::black_box, time::Instant};

    fn reference(repo: &Repository, old: &Files, new: &Files, patch: bool) -> Report {
        let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        let mut report = Report::default();
        repo.diff_pairs(
            || {
                paths
                    .iter()
                    .map(|&path| (path, old.get(path).copied(), new.get(path).copied()))
            },
            patch,
            &mut report,
            None,
        )
        .unwrap();
        report
    }

    fn ordered(repo: &Repository, old: &Files, new: &Files, patch: bool) -> Report {
        let mut report = Report::default();
        repo.diff_maps(old, new, patch, &mut report, None).unwrap();
        report
    }

    fn data(repo: &Repository, bytes: &[u8]) -> Node {
        let id = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
        (Mode::File, id)
    }

    fn exact(left: &Report, right: &Report) {
        assert_eq!(left.bytes, right.bytes);
        assert_eq!(
            serde_json::to_vec(&left.rows).unwrap(),
            serde_json::to_vec(&right.rows).unwrap()
        );
    }

    #[test]
    fn streaming_diff_preserves_rename_ambiguity_edits_and_modes() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let a = data(&repo, b"before");
        let b = data(&repo, b"after\n");
        let c = data(&repo, b"renamed\n");
        let files =
            |rows: &[(&str, Node)]| rows.iter().map(|(p, n)| (p.parse().unwrap(), *n)).collect();
        let old = files(&[
            ("old", c),
            ("dup-a", b),
            ("dup-b", b),
            ("mode", a),
            ("edit", a),
        ]);
        let new = files(&[
            ("new", c),
            ("dup-c", b),
            ("mode", (Mode::Executable, a.1)),
            ("edit", b),
        ]);
        for patch in [true, false] {
            let current = ordered(&repo, &old, &new, patch);
            exact(&reference(&repo, &old, &new, patch), &current);
            assert_eq!(
                current
                    .rows
                    .iter()
                    .filter(|row| row.kind == DiffKind::Rename)
                    .count(),
                1
            );
            assert!(
                current
                    .rows
                    .iter()
                    .any(|row| row.path == "dup-c" && row.kind == DiffKind::Add)
            );
            assert!(
                current
                    .rows
                    .iter()
                    .any(|row| row.path == "mode" && row.new_mode == Some(Mode::Executable as u8))
            );
        }
    }

    #[test]
    #[ignore = "warm immutable diff planner A/B measurement"]
    fn ordered_diff_comparison() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let a = data(&repo, b"original line\n");
        let b = data(&repo, b"new line\n");
        let old: Files = (0..65_536)
            .map(|n| {
                (
                    format!("source/group-{}/path-{n:06}", n / 1000)
                        .parse()
                        .unwrap(),
                    a,
                )
            })
            .collect();
        for (changed, stride) in [(0, 512), (128, 512), (4096, 16)] {
            let mut new = old.clone();
            for (_, node) in new.iter_mut().step_by(stride).take(changed) {
                *node = b;
            }
            let baseline = reference(&repo, &old, &new, true);
            assert_eq!(baseline.rows.len(), changed);
            for round in 0..8 {
                let measure = |stock| {
                    let t = Instant::now();
                    let result = black_box(if stock {
                        reference(&repo, &old, &new, true)
                    } else {
                        ordered(&repo, &old, &new, true)
                    });
                    let us = t.elapsed().as_micros();
                    exact(&baseline, &result);
                    us
                };
                let (a, b) = if round % 2 == 0 {
                    (measure(true), measure(false))
                } else {
                    let b = measure(false);
                    (measure(true), b)
                };
                println!("{changed},{round},{},{a},{b}", old.len());
            }
        }
    }
}
