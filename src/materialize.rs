//! Materialize a verified immutable revision into a fresh, separate directory.
//! This never changes the source repository, staged index, or current branch.
use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    restore::{apply_mode, open_parent},
    selector::Revision,
};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{self, Write},
    path::Path,
};
use uuid::Uuid;

const MARKER: &str = ".ravel";
const MAX_ENTRIES: usize = 1_000_000;
const PATH_BUDGET: usize = 64 << 20;

#[derive(Debug, Serialize)]
pub struct Materialized {
    pub commit: String,
    pub files: usize,
    pub directories: usize,
}

struct Manifest {
    entries: BTreeMap<RepoPath, (Mode, ObjectId)>,
    files: usize,
    directories: usize,
}

impl Repository {
    pub fn materialize(&self, revision: &Revision, into: &Path) -> io::Result<Materialized> {
        let found = self.inspect_revision(revision)?;
        let manifest = Manifest::collect(self, found.commit.root)?;
        // Verify every distinct payload before creating a destination. Recheck
        // on copy so an unexpected pool change still cannot publish bad bytes.
        let mut verified = HashSet::new();
        for &(mode, id) in manifest.entries.values() {
            if mode != Mode::Directory && verified.insert(id) {
                self.pool().verify_blob(id)?;
            }
        }
        fs::create_dir(into)?;
        let root = Dir::open_ambient_dir(into, ambient_authority())?;
        let mut flag = root.open_with(MARKER, OpenOptions::new().write(true).create_new(true))?;
        flag.write_all(b"Ravel materialization incomplete; do not use partial files.\n")?;
        flag.into_std().sync_all()?;
        sync_dir(&root)?;
        for (path, (mode, id)) in manifest.entries {
            let (parent, name) = path
                .as_str()
                .rsplit_once('/')
                .unwrap_or(("", path.as_str()));
            let directory = if parent.is_empty() {
                root.try_clone()?
            } else {
                open_parent(root.try_clone()?, parent)?
            };
            if mode == Mode::Directory {
                directory.create_dir(name)?;
                sync_dir(&directory)?;
            } else {
                let staged = format!(".ravel-materialize-{}", Uuid::new_v4());
                let mut file = directory
                    .open_with(&staged, OpenOptions::new().write(true).create_new(true))?
                    .into_std();
                let install = (|| {
                    self.pool().copy_blob(id, &mut file)?;
                    apply_mode(&file, mode)?;
                    file.sync_all()?;
                    drop(file);
                    directory.hard_link(&staged, &directory, name)
                })();
                let cleanup = directory.remove_file(staged);
                install.and(cleanup)?;
                sync_dir(&directory)?;
            }
        }
        root.remove_file(MARKER)?;
        sync_dir(&root)?;
        #[cfg(unix)]
        fs::File::open(
            into.parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
        )?
        .sync_all()?;
        Ok(Materialized {
            commit: found.id.to_string(),
            files: manifest.files,
            directories: manifest.directories,
        })
    }
}

impl Manifest {
    fn collect(repo: &Repository, tree: ObjectId) -> io::Result<Self> {
        let mut entries = BTreeMap::new();
        let mut pending = vec![(String::new(), tree, 0u16)];
        let mut files = 0;
        let mut directories = 0;
        let mut retained = 0usize;
        while let Some((prefix, tree, depth)) = pending.pop() {
            if depth >= 256 {
                return Err(invalid("snapshot exceeds directory depth"));
            }
            let MetadataObject::Tree(tree) = repo.pool().get_metadata(tree, Kind::Tree)? else {
                return Err(invalid("snapshot root is not a Tree"));
            };
            let mut names = BTreeSet::new();
            for entry in tree {
                if entries.len() >= MAX_ENTRIES {
                    return Err(invalid("snapshot exceeds entry budget"));
                }
                let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
                if name.contains('/') || !names.insert(crate::path::portable_spelling(name)) {
                    return Err(invalid("snapshot has an invalid or case-aliased name"));
                }
                let full = if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}/{name}")
                };
                retained += full.len() + 96;
                if retained > PATH_BUDGET {
                    return Err(invalid("snapshot exceeds path memory budget"));
                }
                let path = full.parse().map_err(io::Error::other)?;
                match entry.mode {
                    Mode::Directory => {
                        directories += 1;
                        pending.push((full, entry.child, depth + 1));
                    }
                    Mode::File => files += 1,
                    Mode::Executable if cfg!(unix) => files += 1,
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "snapshot uses an unqualified native file mode",
                        ));
                    }
                }
                entries.insert(path, (entry.mode, entry.child));
            }
        }
        Ok(Self {
            entries,
            files,
            directories,
        })
    }
}

fn sync_dir(dir: &Dir) -> io::Result<()> {
    #[cfg(unix)]
    dir.open(".")?.into_std().sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
