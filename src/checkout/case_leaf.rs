//! Windows case-only replacement keeps both names in one recovered operation.
//! The immutable planner rules out cross-directory moves and alias siblings.
use super::{
    FileState, Forward, Item, Transition, WindowsSpelling, invalid, matches_file, parent_of,
    present, same_file, sync_dir, windows_exact_path_for,
};
use crate::{format::Mode, path::RepoPath, repository::Repository};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    os::windows::fs::MetadataExt as _,
};

type Row<'a> = (usize, &'a RepoPath, FileState);

pub(crate) struct Group<'a> {
    old: Row<'a>,
    new: Row<'a>,
}

#[derive(Default)]
pub(crate) struct Groups<'a> {
    anchors: BTreeMap<usize, Group<'a>>,
    members: BTreeSet<usize>,
}

impl<'a> Groups<'a> {
    pub(crate) fn from_rows(rows: &'a [(RepoPath, Transition)]) -> io::Result<Self> {
        let mut result = Self::default();
        if !rows
            .iter()
            .any(|(_, x)| matches!(x, Transition::Add { .. }))
            || !rows
                .iter()
                .any(|(_, x)| matches!(x, Transition::Remove { .. }))
        {
            return Ok(result);
        }
        // With no uppercase leaf on either side there cannot be an ASCII
        // case pair. Ordinary lower-case topology groups pay no map allocation.
        if !rows.iter().any(|(path, step)| {
            !matches!(step, Transition::Replace { .. })
                && leaf(path).1.bytes().any(|b| b.is_ascii_uppercase())
        }) {
            return Ok(result);
        }
        let mut removals = BTreeMap::new();
        for (i, (path, step)) in rows.iter().enumerate() {
            if let Transition::Remove { old } = step {
                let name = path.as_str();
                if removals
                    .insert(name.to_ascii_lowercase(), (i, path, *old))
                    .is_some()
                {
                    return Err(invalid("Windows spelling plan has aliased removed files"));
                }
            }
        }
        for (i, (path, step)) in rows.iter().enumerate() {
            let Transition::Add { new } = step else {
                continue;
            };
            let Some(old) = removals.get(&path.as_str().to_ascii_lowercase()).copied() else {
                continue;
            };
            if leaf(old.1).0 != leaf(path).0
                || old.1 == path
                || !matches!(old.2.0, Mode::File | Mode::Executable)
                || !matches!(new.0, Mode::File | Mode::Executable)
                || !result.members.insert(old.0.max(i))
                || result.anchors.contains_key(&old.0.min(i))
            {
                return Err(invalid("invalid Windows exact spelling transition"));
            }
            result.anchors.insert(
                old.0.min(i),
                Group {
                    old,
                    new: (i, path, *new),
                },
            );
        }
        Ok(result)
    }

    pub(crate) fn at(&self, row: usize) -> Option<&Group<'a>> {
        self.anchors.get(&row)
    }

    pub(crate) fn skip(&self, row: usize) -> bool {
        self.members.contains(&row)
    }
}

impl Group<'_> {
    fn parent(&self, root: &Dir, dev: u64, spelling: &mut WindowsSpelling) -> io::Result<Dir> {
        if let (Some(directory), _) = leaf(self.old.1) {
            let directory = directory.parse::<RepoPath>().map_err(io::Error::other)?;
            windows_exact_path_for(root, &directory, dev, spelling, false)?;
        }
        parent_of(root, self.old.1, dev, None)?
            .0
            .ok_or_else(|| invalid("case-only move parent is absent"))
    }

    pub(crate) fn preflight(
        &self,
        repo: &Repository,
        root: &Dir,
        dev: u64,
        spelling: &mut WindowsSpelling,
    ) -> io::Result<()> {
        let parent = self.parent(root, dev, spelling)?;
        let (old, new) = self.endpoints(&parent)?;
        let valid = match old {
            Some(file) => old_matches(file, self.old.2, repo.pool().blob_length(self.old.2.1)?)?,
            None => false,
        };
        if !valid || new.is_some() {
            return Err(invalid(
                "case-only move requires its clean original spelling and no destination file",
            ));
        }
        repo.pool().verify_blob(self.new.2.1)
    }

    pub(super) fn check_parent(
        &self,
        root: &Dir,
        dev: u64,
        spelling: &mut WindowsSpelling,
    ) -> io::Result<()> {
        self.parent(root, dev, spelling).map(drop)
    }

    pub(super) fn prepare(
        &self,
        repo: &Repository,
        scratch: &Dir,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<()> {
        self.destination()
            .prepare(repo, scratch, || cut("stage-durable", self.new.0))
    }

    fn source(&self) -> Item {
        Item::new(self.old.0, &Transition::Remove { old: self.old.2 })
    }

    fn destination(&self) -> Item {
        Item::new(self.new.0, &Transition::Add { new: self.new.2 })
    }

    fn names(&self) -> (&str, &str) {
        (leaf(self.old.1).1, leaf(self.new.1).1)
    }

    fn endpoints(&self, parent: &Dir) -> io::Result<(Option<File>, Option<File>)> {
        let (old, new) = self.names();
        Ok((exact_file(parent, old, new)?, exact_file(parent, new, old)?))
    }

    pub(super) fn observe(
        &self,
        repo: &Repository,
        root: &Dir,
        scratch: &Dir,
        dev: u64,
        spelling: &mut WindowsSpelling,
    ) -> io::Result<Forward> {
        let parent = self.parent(root, dev, spelling)?;
        self.observe_at(repo, &parent, scratch)
    }

    fn observe_at(&self, repo: &Repository, parent: &Dir, scratch: &Dir) -> io::Result<Forward> {
        let backup = self.source().backup;
        let staged = self.destination().staged;
        let has_backup = present(scratch, &backup)?;
        if (has_backup && !matches_file(scratch, &backup, self.old.2)?)
            || !matches_file(scratch, &staged, self.new.2)?
        {
            return Ok(Forward::Conflict);
        }
        let (old, new) = self.endpoints(parent)?;
        match (old, new, has_backup) {
            (Some(file), None, false)
                if old_matches(
                    file.try_clone()?,
                    self.old.2,
                    repo.pool().blob_length(self.old.2.1)?,
                )? =>
            {
                Ok(Forward::BackUpOld)
            }
            (None, None, true) => Ok(Forward::InstallNew),
            (None, Some(_), true) if same_file(parent, self.names().1, scratch, &staged)? => {
                Ok(Forward::Verified)
            }
            _ => Ok(Forward::Conflict),
        }
    }

    pub(super) fn apply(
        &self,
        repo: &Repository,
        root: &Dir,
        scratch: &Dir,
        dev: u64,
        spelling: &mut WindowsSpelling,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<bool> {
        let parent = self.parent(root, dev, spelling)?;
        let (old, new) = self.names();
        for _ in 0..3 {
            match self.observe_at(repo, &parent, scratch)? {
                Forward::BackUpOld => {
                    let checked = exact_file(&parent, old, new)?
                        .ok_or_else(|| invalid("checked case-only source disappeared"))?;
                    if !old_matches(
                        checked.try_clone()?,
                        self.old.2,
                        repo.pool().blob_length(self.old.2.1)?,
                    )? {
                        return Ok(false);
                    }
                    let from = parent.try_clone()?.into_std_file();
                    let into = scratch.try_clone()?.into_std_file();
                    let mover = ravel_windows_anchored_move::MoveSource::open(&from, old)?;
                    let moved = same_file::Handle::from_file(mover.file().try_clone()?)?;
                    let expected = same_file::Handle::from_file(checked.try_clone()?)?;
                    let path = winx::file::get_file_path(mover.file())?;
                    if moved != expected || path.file_name() != Some(old.as_ref()) {
                        return Ok(false);
                    }
                    mover.move_no_replace(&into, &self.source().backup)?;
                    sync_dir(scratch)?;
                    sync_dir(&parent)?;
                    cut("case-leaf-backup", self.old.0);
                }
                Forward::InstallNew => {
                    scratch.hard_link(&self.destination().staged, &parent, new)?;
                    sync_dir(&parent)?;
                    cut("case-leaf-install", self.new.0);
                }
                Forward::Verified => return Ok(true),
                Forward::Conflict => return Ok(false),
            }
        }
        Ok(false)
    }
}

fn leaf(path: &RepoPath) -> (Option<&str>, &str) {
    path.as_str()
        .rsplit_once('/')
        .map_or((None, path.as_str()), |(p, n)| (Some(p), n))
}

fn exact_file(dir: &Dir, wanted: &str, other: &str) -> io::Result<Option<File>> {
    let known = match dir.symlink_metadata(wanted) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Err(invalid("case-only move found a nonordinary entry")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut opts = OpenOptions::new();
    // Keep the physical file read-stable while verifying and moving it.
    // Windows FILE_SHARE_READ | FILE_SHARE_DELETE deliberately excludes writers.
    const FILE_SHARE_READ_DELETE: u32 = 1 | 4;
    opts.read(true)
        .share_mode(FILE_SHARE_READ_DELETE)
        .follow(FollowSymlinks::No);
    let file = dir.open_with(wanted, &opts)?;
    let actual = file.metadata()?;
    if (actual.dev(), actual.ino()) != (known.dev(), known.ino()) || !actual.is_file() {
        return Err(invalid(
            "case-only move entry changed or uses reparse semantics",
        ));
    }
    let file = file.into_std();
    if file.metadata()?.file_attributes() & 0x0400 != 0 {
        return Err(invalid("case-only move found a reparse object"));
    }
    let path = winx::file::get_file_path(&file)?;
    let found = path.file_name();
    if found == Some(wanted.as_ref()) {
        Ok(Some(file))
    } else if found == Some(other.as_ref()) {
        Ok(None)
    } else {
        Err(invalid(
            "case-only move physical name is neither planned spelling",
        ))
    }
}

fn old_matches(mut file: File, expected: FileState, len: u64) -> io::Result<bool> {
    let info = file.metadata()?;
    if info.permissions().readonly() || info.len() != len {
        return Ok(false);
    }
    let mut hash = crate::object::blob_hasher(len);
    let mut buffer = [0; 64 * 1024];
    let mut read = 0u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        if read > len {
            return Ok(false);
        }
        hash.update(&buffer[..count]);
    }
    Ok(read == len && crate::object::ObjectId(*hash.finalize().as_bytes()) == expected.1)
}
