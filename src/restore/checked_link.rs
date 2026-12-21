//! No-replace recreation of a checked relative link from an exact source.
use super::*;
use crate::{checkout::links, transition::Files};
use std::collections::BTreeSet;

pub(super) fn overlay_files(
    repo: &Repository,
    base: Option<ObjectId>,
    staged: Vec<crate::index::StagedEntry>,
    removed: Vec<RepoPath>,
) -> io::Result<Files> {
    if staged.is_empty() && removed.is_empty() {
        return repo.tree_files(base);
    }
    let base_tree = base
        .map(|id| crate::history::load_commit(repo, id).map(|commit| commit.root))
        .transpose()?;
    let home = tempfile::tempdir()?;
    let scratch = Repository::initialize(home.path())?;
    let root = repo.edit_tree_in(scratch.pool(), base_tree, staged, removed)?;
    let mut remaining = crate::status::MAX_PATHS;
    Repository::enumerate_tree_with(root, None, &mut remaining, "", |id| {
        match scratch.pool().get_metadata(id, Kind::Tree) {
            Ok(tree) => Ok(tree),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                repo.pool().get_metadata(id, Kind::Tree)
            }
            Err(error) => Err(error),
        }
    })
}

pub(super) struct Prepared {
    parent: Dir,
    leaf: String,
    text: String,
    mode: Mode,
}

impl Prepared {
    pub(super) fn publish(self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let _ = self.mode;
            rustix::fs::symlinkat(self.text.as_str(), &self.parent, self.leaf.as_str())?;
            self.parent.open(".")?.into_std().sync_all()?;
        }
        #[cfg(windows)]
        crate::materialize::create_windows_link(&self.parent, &self.leaf, &self.text, self.mode)?;
        Ok(())
    }
}

pub(super) fn prepare(
    repo: &Repository,
    path: &RepoPath,
    id: ObjectId,
    files: &Files,
    before_publish: impl FnOnce(),
) -> io::Result<Prepared> {
    if files.get(path) != Some(&(Mode::Symlink, id)) {
        return Err(invalid("link source no longer matches its exact Tree"));
    }
    let text = links::link_target(repo, id)?;
    let (target, mode) = links::resolve(path.as_str(), &text, files)?;
    let root = Dir::open_ambient_dir(&repo.info().root, ambient_authority())?;
    let (parent, leaf) = path
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()));
    let open = || {
        if parent.is_empty() {
            root.try_clone()
        } else {
            open_parent(root.try_clone()?, parent)
        }
    };
    let selected = open()?;
    require_missing(&selected, leaf)?;
    let identity = same_file::Handle::from_file(selected.into_std_file())?;
    before_publish();
    validate_working_target(&root, path, &text, &target, mode, files)?;
    let dir = open()?;
    if same_file::Handle::from_file(dir.try_clone()?.into_std_file())? != identity {
        return Err(invalid("working link parent changed before restore"));
    }
    Ok(Prepared {
        parent: dir,
        leaf: leaf.into(),
        text,
        mode,
    })
}

fn require_missing(dir: &Dir, leaf: &str) -> io::Result<()> {
    match dir.symlink_metadata(leaf) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "refusing to overwrite an existing worktree entry",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn validate_working_target(
    root: &Dir,
    link: &RepoPath,
    text: &str,
    target: &RepoPath,
    mode: Mode,
    files: &Files,
) -> io::Result<()> {
    // Check the actual traversal, not just the normalized final path.
    // A dirty directory in "x/../y" is still part of the link's target.
    let mut parts: Vec<_> = link
        .as_str()
        .rsplit_once('/')
        .map_or_else(Vec::new, |(parent, _)| parent.split('/').collect());
    let mut here = if parts.is_empty() {
        root.try_clone()?
    } else {
        open_parent(root.try_clone()?, &parts.join("/"))?
    };
    #[cfg(windows)]
    let mut physical = BTreeSet::from([link.clone(), target.clone()]);
    let mut next = text.split('/').peekable();
    while let Some(segment) = next.next() {
        match segment {
            "." => (),
            ".." => {
                parts
                    .pop()
                    .ok_or_else(|| invalid("working link target escapes the repository"))?;
                here = if parts.is_empty() {
                    root.try_clone()?
                } else {
                    open_parent(root.try_clone()?, &parts.join("/"))?
                };
            }
            leaf => {
                parts.push(leaf);
                #[cfg(windows)]
                physical.insert(parts.join("/").parse().map_err(io::Error::other)?);
                let kind = ordinary(&here.symlink_metadata(leaf)?)?;
                if kind == Mode::File {
                    if mode != Mode::Directory && next.peek().is_none() {
                        #[cfg(windows)]
                        crate::checkout::verify_windows_projection_spelling(root, &physical)?;
                        return Ok(());
                    }
                    return Err(invalid("working checked link target has a different kind"));
                }
                here = open_directory(here, leaf)?;
            }
        }
    }
    if mode != Mode::Directory {
        return Err(invalid(
            "working checked link target is not the expected ordinary file",
        ));
    }
    #[cfg(windows)]
    crate::checkout::verify_windows_projection_spelling(root, &physical)?;
    check_directory(&here, target, files)
}

fn check_directory(root: &Dir, target: &RepoPath, files: &Files) -> io::Result<()> {
    let prefix = format!("{}/", target.as_str());
    let expected: BTreeSet<_> = files
        .range::<str, _>((
            std::ops::Bound::Included(prefix.as_str()),
            std::ops::Bound::Unbounded,
        ))
        .take_while(|(path, _)| path.as_str().starts_with(&prefix))
        .map(|(path, (mode, _))| {
            if matches!(*mode, Mode::File | Mode::Executable) {
                Ok(&path.as_str()[prefix.len()..])
            } else {
                Err(invalid(
                    "directory link contains nonordinary committed entries",
                ))
            }
        })
        .collect::<io::Result<_>>()?;
    let mut seen = 0usize;
    let mut entries = crate::status::MAX_PATHS;
    check_contents(root, "", &expected, &mut seen, &mut entries, 0)?;
    if seen != expected.len() {
        return Err(invalid(
            "working directory link target is missing committed entries",
        ));
    }
    Ok(())
}

fn check_contents(
    root: &Dir,
    parent: &str,
    expected: &BTreeSet<&str>,
    seen: &mut usize,
    remaining: &mut usize,
    depth: u16,
) -> io::Result<()> {
    if depth >= 256 {
        return Err(invalid(
            "working directory link target exceeds its depth bound",
        ));
    }
    for entry in root.entries()? {
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| invalid("working directory link target exceeds its entry bound"))?;
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("invalid working directory link name"))?;
        let path = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        let _: RepoPath = path.parse().map_err(io::Error::other)?;
        match ordinary(&root.symlink_metadata(name)?)? {
            Mode::File if expected.contains(path.as_str()) => *seen += 1,
            Mode::Directory => {
                let prefix = format!("{path}/");
                if !expected
                    .range::<str, _>((
                        std::ops::Bound::Included(prefix.as_str()),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                    .is_some_and(|leaf| leaf.starts_with(&prefix))
                {
                    return Err(invalid(
                        "working directory link target has an unplanned directory",
                    ));
                }
                check_contents(
                    &open_directory(root.try_clone()?, name)?,
                    &path,
                    expected,
                    seen,
                    remaining,
                    depth + 1,
                )?;
            }
            _ => {
                return Err(invalid(
                    "working directory link target has an unplanned entry",
                ));
            }
        }
    }
    Ok(())
}

fn ordinary(meta: &cap_std::fs::Metadata) -> io::Result<Mode> {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            return Err(invalid("working link target uses reparse semantics"));
        }
    }
    if meta.is_file() {
        Ok(Mode::File)
    } else if meta.is_dir() {
        Ok(Mode::Directory)
    } else {
        Err(invalid(
            "working link target is not an ordinary file or directory",
        ))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
