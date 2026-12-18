//! Compare a pinned revision, staging snapshot, or observed working files.
//! This command is read-only; it never puts observed bytes in the pool.
use crate::{
    format::Mode,
    index,
    object::ObjectId,
    path::RepoPath,
    pool::copy_hashed,
    refs::read_branch,
    repository::{Repository, database, sql_error},
    restore::open_directory,
    selector::{Revision, resolve},
    text_diff::{TEXT_LIMIT, TextDiff, compare_lines},
    transition::Files,
    workspace::active_branch,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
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
}

impl Repository {
    pub fn diff(&self, comparison: Comparison<'_>, with_edits: bool) -> io::Result<Vec<DiffRow>> {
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
                let (_, adds) = index::snapshot(&tx)?;
                (head, None, Some((adds, index::removals(&tx)?)))
            }
        };
        tx.commit().map_err(sql_error)?;
        let committed = self.tree_files(tip)?;
        let mut report = Report::default();
        if let Some(to) = target {
            self.diff_maps(
                &committed,
                &self.tree_files(Some(to))?,
                with_edits,
                &mut report,
            )?;
            return Ok(report.rows);
        }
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
            self.diff_maps(&committed, &staged, with_edits, &mut report)?;
        } else {
            let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
            for (path, old) in staged {
                match capture(&root, &path)? {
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

    pub fn diff_commit(
        &self,
        old: Option<ObjectId>,
        new: ObjectId,
        with_edits: bool,
    ) -> io::Result<Vec<DiffRow>> {
        let mut report = Report::default();
        self.diff_maps(
            &self.tree_files(old)?,
            &self.tree_files(Some(new))?,
            with_edits,
            &mut report,
        )?;
        Ok(report.rows)
    }

    fn diff_maps(
        &self,
        old: &Files,
        new: &Files,
        with_edits: bool,
        report: &mut Report,
    ) -> io::Result<()> {
        let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        let mut removed = BTreeMap::new();
        let mut added = BTreeMap::new();
        for path in &paths {
            match (old.get(*path), new.get(*path)) {
                (Some(node), None) => unique(&mut removed, *node, path),
                (None, Some(node)) => unique(&mut added, *node, path),
                _ => (),
            }
        }
        for path in paths {
            let before = old.get(path).copied();
            let after = new.get(path).copied();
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
                    // A rename is byte-and-mode exact, never inferred from a partial ID.
                    self.pool().verify_blob(node.1)?;
                    let mut entry = row(path, Some(node), Some(node), DiffKind::Rename, None);
                    entry.prior_path = Some(prior.as_str().to_owned());
                    report.push(entry)?;
                    continue;
                }
            }
            let kind = match (before, after) {
                (None, Some(_)) => DiffKind::Add,
                (Some(_), None) => DiffKind::Delete,
                _ => DiffKind::Modify,
            };
            let text = if let (Some(old), Some(new)) = (before, after) {
                if old.1 == new.1 {
                    self.pool().verify_blob(old.1)?;
                    compare_lines(Some(b""), Some(b""), false)
                } else {
                    let a = self.content(old.1)?;
                    let b = self.content(new.1)?;
                    compare_lines(a.as_deref(), b.as_deref(), with_edits)
                }
            } else {
                let a = match before {
                    Some(node) => self.content(node.1)?,
                    None => Some(Vec::new()),
                };
                let b = match after {
                    Some(node) => self.content(node.1)?,
                    None => Some(Vec::new()),
                };
                compare_lines(a.as_deref(), b.as_deref(), with_edits)
            };
            report.push(row(path, before, after, kind, Some(text)))?;
        }
        Ok(())
    }

    pub(crate) fn content(&self, id: ObjectId) -> io::Result<Option<Vec<u8>>> {
        let mut buf = Preview::default();
        self.pool().copy_blob(id, &mut buf)?;
        Ok(buf.bytes())
    }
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
            + row
                .text
                .as_ref()
                .map_or(0, |t| t.edits.iter().map(|e| e.text.len() + 64).sum());
        if self.bytes > RESPONSE_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "diff exceeds result budget; use --stat or narrower revision range",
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

fn capture(root: &Dir, path: &RepoPath) -> io::Result<Working> {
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
