//! Checked native link observation and typed link edits on inactive branches.
use crate::{
    format::{Commit, Identity, Kind, MetadataObject, Mode},
    index::StagedEntry,
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, RefUpdate},
    repository::Repository,
};
use serde::Serialize;
use std::io;

/// Observe a leaf link's literal bytes without opening its target. A
/// concurrent name or metadata change must not look like a stable edit.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn observe_worktree_target(
    parent: &cap_std::fs::Dir,
    leaf: &std::path::Path,
    before: &cap_std::fs::Metadata,
) -> io::Result<Vec<u8>> {
    use cap_std::fs::MetadataExt as _;
    use std::os::unix::ffi::OsStringExt as _;

    let unstable = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "symbolic link changed during inspection",
        )
    };
    let target = parent.read_link_contents(leaf).map_err(|error| {
        if matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
        ) {
            unstable()
        } else {
            error
        }
    })?;
    let after = parent.symlink_metadata(leaf).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            unstable()
        } else {
            error
        }
    })?;
    if !after.is_symlink()
        || before.ino() != after.ino()
        || before.dev() != after.dev()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
    {
        return Err(unstable());
    }
    Ok(target.into_os_string().into_vec())
}

#[cfg(windows)]
pub(crate) fn observe_worktree_target(
    parent: &cap_std::fs::Dir,
    leaf: &std::path::Path,
    before: &cap_std::fs::Metadata,
) -> io::Result<Vec<u8>> {
    use cap_std::fs::MetadataExt as _;
    use std::os::windows::fs::MetadataExt as _;
    let unstable = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "symbolic link changed during inspection",
        )
    };
    let name = leaf.to_str().ok_or_else(unstable)?;
    let root = parent.try_clone()?.into_std_file();
    let open = || {
        ravel_windows_anchored_move::read_relative_symbolic_link(&root, name).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                unstable()
            } else {
                e
            }
        })
    };
    let (file, target) = open()?;
    let meta = file.metadata()?;
    if !before.is_symlink()
        || before.file_attributes() != meta.file_attributes()
        || before.creation_time() != meta.creation_time()
        || before.last_write_time() != meta.last_write_time()
    {
        return Err(unstable());
    }
    let stable = same_file::Handle::from_file(file)?;
    let (current, text) = open()?;
    let current_meta = current.metadata()?;
    if stable != same_file::Handle::from_file(current)?
        || target != text
        || meta.file_attributes() != current_meta.file_attributes()
        || meta.last_write_time() != current_meta.last_write_time()
    {
        return Err(unstable());
    }
    Ok(target.into_bytes())
}

pub struct LinkRecordRequest<'a> {
    pub branch: &'a BranchName,
    pub expect_native: ObjectId,
    pub expect_link: Option<ObjectId>,
    pub path: &'a RepoPath,
    pub target: &'a str,
    pub author: Identity,
    pub message: Vec<u8>,
    pub object_budget: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct LinkRecord {
    pub branch: String,
    pub previous_commit: String,
    pub commit: String,
    pub path: String,
    pub target: String,
    pub resolved_target: String,
    pub target_blob: String,
    pub link_blob: String,
}

impl Repository {
    /// Create or replace one exact link to a committed ordinary file. Neither
    /// the current branch, staged index, nor working files are modified.
    pub fn record_inactive_link(&self, request: LinkRecordRequest<'_>) -> io::Result<LinkRecord> {
        let stale = || {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "inactive branch or expected link changed before publication",
            )
        };
        if self.current_branch()? == *request.branch
            || self.read_branch(request.branch)? != Some(request.expect_native)
        {
            return Err(stale());
        }
        if request.target.is_empty()
            || request.target.len() as u64 > crate::materialize::MAX_LINK_TARGET
        {
            return invalid("portable symbolic link target is empty or exceeds 4096 bytes");
        }
        if request.author.name.is_empty()
            || request.author.email.is_empty()
            || request.message.is_empty()
        {
            return invalid("recording a link requires an author and nonempty commit message");
        }

        let previous = crate::history::load_commit(self, request.expect_native)?;
        let (parent, leaf) = request
            .path
            .as_str()
            .rsplit_once('/')
            .unwrap_or(("", request.path.as_str()));
        let mut parents = vec![previous.root];
        let mut spelling = Vec::new();
        for name in parent.split('/').filter(|part| !part.is_empty()) {
            let tree = *parents
                .last()
                .ok_or_else(|| io::Error::other("missing root tree"))?;
            let Some((Mode::Directory, child)) = child_of(self, tree, name)? else {
                return invalid("link needs an existing ordinary parent directory");
            };
            parents.push(child);
            spelling.push(name);
        }
        let parent = *parents
            .last()
            .ok_or_else(|| io::Error::other("missing root tree"))?;
        let MetadataObject::Tree(entries) = self.pool().get_metadata(parent, Kind::Tree)? else {
            return invalid("link path needs an exact parent Tree");
        };
        let current = entries
            .binary_search_by(|entry| entry.name.as_slice().cmp(leaf.as_bytes()))
            .ok()
            .map(|index| (entries[index].mode, entries[index].child));
        if current.is_some_and(|(mode, _)| mode != Mode::Symlink) {
            return invalid("recording a link cannot replace an ordinary entry");
        }
        if current.is_none() {
            let portable = crate::path::portable_spelling(leaf);
            for entry in &entries {
                let spelling = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
                if crate::path::portable_spelling(spelling) == portable {
                    return invalid("the link name would alias an existing tree entry");
                }
            }
        }
        if current != request.expect_link.map(|id| (Mode::Symlink, id)) {
            return Err(stale());
        }

        let mut steps = request.target.split('/').peekable();
        let (resolved_target, target_blob) = loop {
            let Some(part) = steps.next() else {
                return invalid("a portable link must resolve to a committed ordinary file");
            };
            match part {
                "." => (),
                ".." if parents.len() > 1 => {
                    parents.pop();
                    spelling.pop();
                }
                ".." => return invalid("a portable link target cannot leave the repository"),
                part => {
                    part.parse::<RepoPath>().map_err(io::Error::other)?;
                    spelling.push(part);
                    let _: RepoPath = spelling.join("/").parse().map_err(io::Error::other)?;
                    let tree = *parents
                        .last()
                        .ok_or_else(|| io::Error::other("missing root tree"))?;
                    let entry = child_of(self, tree, part)?;
                    if steps.peek().is_none() {
                        let Some((Mode::File | Mode::Executable, file)) = entry else {
                            return invalid(
                                "a portable link must target a committed ordinary file",
                            );
                        };
                        break (spelling.join("/"), file);
                    }
                    let Some((Mode::Directory, subtree)) = entry else {
                        return invalid("a link target ancestor is not an ordinary directory");
                    };
                    parents.push(subtree);
                }
            }
        };
        let body = request.target.as_bytes();
        let link_blob = self.pool().put_blob(body, body.len() as u64)?;
        if request.expect_link == Some(link_blob) {
            return invalid("the link already records the exact target bytes");
        }
        let tree = self.edit_tree(
            Some(previous.root),
            vec![StagedEntry {
                path: request.path.clone(),
                mode: Mode::Symlink,
                id: link_blob,
            }],
            Vec::new(),
        )?;
        let commit = self.pool().put_metadata(&MetadataObject::Commit(Commit {
            root: tree,
            parents: vec![request.expect_native],
            author: request.author.clone(),
            committer: request.author,
            message: request.message,
            git_witness: None,
        }))?;
        if self.advance_inactive_branch_with_object_budget(
            request.branch,
            request.expect_native,
            commit,
            request.object_budget,
        )? != RefUpdate::Applied
        {
            return Err(stale());
        }
        Ok(LinkRecord {
            branch: request.branch.as_str().to_owned(),
            previous_commit: request.expect_native.to_string(),
            commit: commit.to_string(),
            path: request.path.as_str().to_owned(),
            target: request.target.to_owned(),
            resolved_target,
            target_blob: target_blob.to_string(),
            link_blob: link_blob.to_string(),
        })
    }
}

fn child_of(repo: &Repository, tree: ObjectId, name: &str) -> io::Result<Option<(Mode, ObjectId)>> {
    let MetadataObject::Tree(entries) = repo.pool().get_metadata(tree, Kind::Tree)? else {
        return invalid("link path needs an exact Tree");
    };
    Ok(entries
        .binary_search_by(|entry| entry.name.as_slice().cmp(name.as_bytes()))
        .ok()
        .map(|i| (entries[i].mode, entries[i].child)))
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}
