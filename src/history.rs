use crate::{
    format::{Commit, Identity, Kind, MetadataObject, Mode, TreeEntry},
    index,
    object::ObjectId,
    refs::{BranchName, install_branch, read_branch},
    repository::{Repository, database, sql_error},
    workspace::active_branch,
};
use rusqlite::TransactionBehavior;
use std::{collections::BTreeMap, io};

#[derive(Default)]
struct TreeEdit(BTreeMap<Vec<u8>, Edit>);

enum Edit {
    File(Mode, ObjectId),
    Delete,
    Directory(TreeEdit),
    Expand(TreeEdit),
    Collapse(Mode, ObjectId, TreeEdit),
}

impl TreeEdit {
    fn place(&mut self, path: &str, edit: Edit) -> io::Result<()> {
        let parts: Vec<_> = path.split('/').collect();
        if parts.len() > 256 {
            return invalid("staged path exceeds 256 components");
        }
        let (name, parents) = parts
            .split_last()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing tree name"))?;
        let mut at = self;
        for part in parents {
            match at
                .0
                .entry(part.as_bytes().to_owned())
                .or_insert_with(|| Edit::Directory(TreeEdit::default()))
            {
                Edit::Directory(child) => at = child,
                Edit::File(_, _) | Edit::Delete | Edit::Expand(_) | Edit::Collapse(..) => {
                    return invalid("staged paths conflict as file and directory");
                }
            }
        }
        if at.0.insert(name.as_bytes().to_owned(), edit).is_some() {
            return invalid("staged paths conflict as file and directory");
        }
        Ok(())
    }

    /// Overlay only explicit tombstones onto the proposed file edits. Keep
    /// whether a type change had a deletion witness until the old Tree is
    /// loaded and checked; mere prefix overlap never authorizes deletion.
    fn with_removals(mut self, deletions: TreeEdit) -> io::Result<Self> {
        use std::collections::btree_map::Entry;
        for (name, deletion) in deletions.0 {
            match self.0.entry(name) {
                Entry::Vacant(slot) => {
                    slot.insert(deletion);
                }
                Entry::Occupied(mut slot) => {
                    let edit = std::mem::replace(slot.get_mut(), Edit::Delete);
                    let combined = match (edit, deletion) {
                        (Edit::Directory(new), Edit::Delete) => Edit::Expand(new),
                        (Edit::File(mode, id), Edit::Directory(removed)) => {
                            Edit::Collapse(mode, id, removed)
                        }
                        (Edit::Directory(new), Edit::Directory(removed)) => {
                            Edit::Directory(new.with_removals(removed)?)
                        }
                        _ => return invalid("conflicting staged writes and removals"),
                    };
                    slot.insert(combined);
                }
            }
        }
        Ok(self)
    }
}

impl Repository {
    /// Create one commit from the staged snapshot, never from later working bytes.
    /// The tip and index generation are checked together before either can change.
    pub fn commit_staged(
        &self,
        branch: &BranchName,
        author: Identity,
        message: Vec<u8>,
    ) -> io::Result<ObjectId> {
        self.commit_staged_with_object_budget(branch, author, message, None)
    }

    /// The same deep publication proof with an explicit operator graph
    /// budget. No integrity or concurrency check is skipped.
    pub fn commit_staged_with_object_budget(
        &self,
        branch: &BranchName,
        author: Identity,
        message: Vec<u8>,
        object_budget: Option<usize>,
    ) -> io::Result<ObjectId> {
        let object_budget = crate::verify::graph_budget(object_budget)?;
        if author.name.is_empty() || author.email.is_empty() || message.is_empty() {
            return invalid("author name, author email and commit message are required");
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        if active_branch(&snapshot)? != *branch {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace branch changed",
            ));
        }
        let previous = read_branch(&snapshot, branch)?;
        let (generation, entries) = index::snapshot(&snapshot)?;
        let removed = index::removals(&snapshot)?;
        snapshot.commit().map_err(sql_error)?;
        if entries.is_empty() && removed.is_empty() {
            return invalid("nothing is staged");
        }
        let base = previous
            .map(|id| load_commit(self, id))
            .transpose()?
            .map(|c| c.root);
        let linked: Vec<_> = entries
            .iter()
            .filter(|entry| entry.mode == Mode::Symlink)
            .map(|entry| (entry.path.clone(), entry.id))
            .collect();
        let root = self.edit_tree(base, entries, removed)?;
        if !linked.is_empty() {
            let mut path_budget = crate::status::MAX_PATHS;
            let destination = self.tree_files_from_root(root, &mut path_budget)?;
            for (path, id) in linked {
                if destination.get(&path) != Some(&(Mode::Symlink, id)) {
                    return invalid("staged symbolic link lost its exact Tree entry");
                }
                let target = crate::checkout::links::link_target(self, id)?;
                crate::checkout::links::validate(path.as_str(), &target, &destination)?;
            }
        }
        if Some(root) == base {
            return invalid("the staged tree matches the current commit");
        }
        let id = self.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: previous.into_iter().collect(),
            committer: author.clone(),
            author,
            message,
        }))?;
        crate::verify::walk_with_object_budget(
            self,
            vec![(Kind::Commit, id)],
            object_budget,
            true,
        )?;
        let txn = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&txn)? != *branch
            || read_branch(&txn, branch)? != previous
            || index::generation(&txn)? != generation
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "branch or staged index changed; inspect before retrying",
            ));
        }
        crate::journal::ensure_idle(&txn)?;
        install_branch(&txn, branch, id)?;
        txn.execute_batch("DELETE FROM staged; DELETE FROM staged_removals;")
            .map_err(sql_error)?;
        index::bump(&txn)?;
        crate::operations::record(
            &txn,
            uuid::Uuid::new_v4(),
            crate::operations::Event {
                kind: crate::operations::OperationKind::Commit,
                subject: branch.as_str(),
                from_branch: None,
                before: previous,
                after: id,
                related: None,
            },
        )?;
        txn.commit().map_err(sql_error)?;
        Ok(id)
    }

    pub(crate) fn edit_tree(
        &self,
        base: Option<ObjectId>,
        entries: Vec<index::StagedEntry>,
        removed: Vec<crate::path::RepoPath>,
    ) -> io::Result<ObjectId> {
        self.edit_tree_in(self.pool(), base, entries, removed)
    }

    pub(crate) fn edit_tree_in(
        &self,
        destination: &crate::pool::LoosePool,
        base: Option<ObjectId>,
        entries: Vec<index::StagedEntry>,
        removed: Vec<crate::path::RepoPath>,
    ) -> io::Result<ObjectId> {
        let mut edit = TreeEdit::default();
        for item in entries {
            edit.place(item.path.as_str(), Edit::File(item.mode, item.id))?;
        }
        let mut deletions = TreeEdit::default();
        for path in removed {
            deletions.place(path.as_str(), Edit::Delete)?;
        }
        match merge_tree(
            self,
            destination,
            base,
            edit.with_removals(deletions)?,
            false,
        )? {
            Some(id) => Ok(id),
            None => destination.put_metadata(&MetadataObject::Tree(Vec::new())),
        }
    }

    pub(crate) fn materialize_files(
        &self,
        files: &crate::transition::Files,
    ) -> io::Result<ObjectId> {
        self.materialize_projection(files, false)
    }

    pub(crate) fn materialize_replayed_files(
        &self,
        files: &crate::transition::Files,
    ) -> io::Result<ObjectId> {
        self.materialize_projection(files, true)
    }

    fn materialize_projection(
        &self,
        files: &crate::transition::Files,
        reuse_verified: bool,
    ) -> io::Result<ObjectId> {
        let mut edit = TreeEdit::default();
        for (path, (mode, id)) in files {
            edit.place(path.as_str(), Edit::File(*mode, *id))?;
        }
        match merge_tree(self, self.pool(), None, edit, reuse_verified)? {
            Some(root) => Ok(root),
            None => store_tree(self, Vec::new(), reuse_verified),
        }
    }

    pub fn first_parent_log(
        &self,
        branch: &BranchName,
        limit: usize,
    ) -> io::Result<Vec<(ObjectId, Commit)>> {
        self.walk_history(self.read_branch(branch)?, None, false, limit)
    }
}

pub(crate) fn load_commit(repo: &Repository, id: ObjectId) -> io::Result<Commit> {
    match repo.pool().get_metadata(id, Kind::Commit)? {
        MetadataObject::Commit(commit) => Ok(commit),
        _ => invalid("expected a Commit object"),
    }
}

fn merge_tree(
    repo: &Repository,
    destination: &crate::pool::LoosePool,
    existing: Option<ObjectId>,
    edit: TreeEdit,
    reuse_verified: bool,
) -> io::Result<Option<ObjectId>> {
    let mut result = BTreeMap::new();
    if let Some(id) = existing {
        match repo.pool().get_metadata(id, Kind::Tree)? {
            MetadataObject::Tree(tree) => {
                for entry in tree {
                    result.insert(entry.name, (entry.mode, entry.child));
                }
            }
            _ => return invalid("expected a Tree object"),
        }
    }
    for (name, change) in edit.0 {
        let old = result.get(&name).copied();
        let next = match change {
            Edit::Delete => {
                if matches!(old, None | Some((Mode::Directory, _))) {
                    return invalid("index removal no longer names a tracked file");
                }
                result.remove(&name);
                continue;
            }
            Edit::File(mode, id) => {
                if matches!(old, Some((Mode::Directory, _))) {
                    return invalid("staged file would replace an existing directory");
                }
                (mode, id)
            }
            Edit::Expand(inner) => {
                if !matches!(old, Some((Mode::File | Mode::Executable, _))) {
                    return invalid(
                        "expanded directory requires the explicitly removed ordinary file",
                    );
                }
                let dir = merge_tree(repo, destination, None, inner, reuse_verified)?
                    .ok_or_else(|| io::Error::other("expanded directory has no staged files"))?;
                (Mode::Directory, dir)
            }
            Edit::Collapse(mode, id, removals) => {
                let Some((Mode::Directory, dir)) = old else {
                    return invalid("collapsed directory requires its exact prior path");
                };
                verify_directory_removals(repo, dir, removals)?;
                (mode, id)
            }
            Edit::Directory(inner) => {
                let old_dir = match old {
                    Some((Mode::Directory, id)) => Some(id),
                    Some(_) => return invalid("staged directory would replace an existing file"),
                    None => None,
                };
                match merge_tree(repo, destination, old_dir, inner, reuse_verified)? {
                    Some(id) => (Mode::Directory, id),
                    None => {
                        result.remove(&name);
                        continue;
                    }
                }
            }
        };
        result.insert(name, next);
    }
    if result.is_empty() {
        return Ok(None);
    }
    let entries = result
        .into_iter()
        .map(|(name, (mode, child))| TreeEntry { name, mode, child })
        .collect();
    if reuse_verified {
        destination.put_replayed_tree(entries).map(Some)
    } else {
        destination
            .put_metadata(&MetadataObject::Tree(entries))
            .map(Some)
    }
}

/// A new regular leaf may replace a directory only if every previously
/// tracked leaf is an explicit ordinary-file tombstone. Do not materialize
/// a partial transient Tree or silently drop incompatible entries.
fn verify_directory_removals(
    repo: &Repository,
    id: ObjectId,
    removals: TreeEdit,
) -> io::Result<()> {
    let MetadataObject::Tree(entries) = repo.pool().get_metadata(id, Kind::Tree)? else {
        return invalid("expected a Tree object");
    };
    if entries.len() != removals.0.len() {
        return invalid("staged file would replace a directory with unstaged descendants");
    }
    let mut removals = removals.0;
    for entry in entries {
        let deletion = removals.remove(&entry.name);
        match (entry.mode, deletion) {
            (Mode::Directory, Some(Edit::Directory(inner))) => {
                verify_directory_removals(repo, entry.child, inner)?
            }
            (Mode::File | Mode::Executable, Some(Edit::Delete)) => (),
            _ => return invalid("staged file would replace a directory with unstaged descendants"),
        }
    }
    Ok(())
}

fn store_tree(
    repo: &Repository,
    entries: Vec<TreeEntry>,
    reuse_verified: bool,
) -> io::Result<ObjectId> {
    if reuse_verified {
        repo.pool().put_replayed_tree(entries)
    } else {
        repo.pool().put_metadata(&MetadataObject::Tree(entries))
    }
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, why))
}
