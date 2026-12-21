//! Explicit, offline projection of selected standard Git LFS payloads.
//! Native history preserves the pointer Blob, not a substituted Git object.
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use std::io::Read;

#[derive(Clone, Copy)]
pub(super) struct Pointer {
    hash: Option<gix::ObjectId>,
    pub(super) size: u64,
}

#[derive(Debug, Serialize)]
pub struct MaterializedLfs {
    pub tree: Materialized,
    pub payload_bytes: u64,
}

pub(crate) struct LfsPlan {
    commit: ObjectId,
    manifest: Manifest,
    pointers: BTreeMap<ObjectId, Pointer>,
    pub(crate) payload_bytes: u64,
}

impl LfsPlan {
    pub(crate) fn write(self, root: &Dir, stage: &Path) -> io::Result<MaterializedLfs> {
        let tree = write_materialized(
            self.commit,
            self.manifest,
            stage,
            true,
            MaterializeRoot::PrivateTree { readable: false },
            |id, file| {
                self.pointers
                    .get(&id)
                    .ok_or_else(|| invalid("unexpected LFS path"))
                    .and_then(|pointer| pointer.copy(root, file))
            },
        )?;
        Ok(MaterializedLfs {
            tree,
            payload_bytes: self.payload_bytes,
        })
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RunPath {
    pub path: String,
    pub pointer_blob: String,
    pub sha256: Option<String>,
    pub bytes: u64,
    pub mode: u8,
}

impl LfsPlan {
    pub(crate) fn run_paths(&self) -> io::Result<Vec<RunPath>> {
        let mut paths = Vec::new();
        for (path, &(mode, id)) in &self.manifest.entries {
            if mode == Mode::Directory {
                continue;
            }
            let pointer = self
                .pointers
                .get(&id)
                .ok_or_else(|| invalid("unexpected LFS Run path"))?;
            paths.push(RunPath {
                path: path.as_str().to_owned(),
                pointer_blob: id.to_string(),
                sha256: pointer.hash.map(|hash| hash.to_string()),
                bytes: pointer.size,
                mode: mode as u8,
            });
        }
        Ok(paths)
    }
}

impl Repository {
    /// Export only the explicitly selected ordinary v1 pointers. No Git
    /// attributes, drivers, hooks, URL resolution or network are involved.
    pub fn materialize_lfs(
        &self,
        revision: &Revision,
        paths: &[RepoPath],
        object_store: &Path,
        into: &Path,
        byte_budget: u64,
    ) -> io::Result<MaterializedLfs> {
        let selected = self.inspect_revision(revision)?;
        let plan = self.plan_lfs(selected.id, selected.commit.root, paths, byte_budget)?;
        let root = open_lfs_store(object_store)?;
        crate::bundle::restore_new(into, |stage| plan.write(&root, stage), || {})
    }

    /// Populate a private full native source tree, replacing only named
    /// path entries with their independently verified local LFS bodies.
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    pub(crate) fn capture_lfs_run_source(
        &self,
        commit: ObjectId,
        paths: &[RepoPath],
        object_store: &Path,
        into: &Path,
        byte_budget: u64,
    ) -> io::Result<(u64, Vec<RunPath>)> {
        let revision = self.inspect_revision(&Revision::Commit(commit))?;
        let tree = revision.commit.root;
        // Validate every requested pointer and the whole LFS budget before
        // opening the donor or writing any captured source.
        let plan = self.plan_lfs(commit, tree, paths, byte_budget)?;
        let mut selected = BTreeMap::new();
        let bindings = plan.run_paths()?;
        for (path, &(_, id)) in &plan.manifest.entries {
            if let Some(&pointer) = plan.pointers.get(&id) {
                selected.insert(path.clone(), (id, pointer));
            }
        }
        let source = Manifest::collect(self, tree, None)?;
        let root = open_lfs_store(object_store)?;
        write_path_manifest(
            source,
            into,
            true,
            MaterializeRoot::Create,
            |path, id, file| match selected.get(path) {
                Some((expected, pointer)) if *expected == id => pointer.copy(&root, file),
                Some(_) => Err(invalid(
                    "LFS Run capture no longer matches the pinned pointer",
                )),
                None => self.pool().copy_blob(id, file),
            },
        )?;
        Ok((plan.payload_bytes, bindings))
    }

    pub(crate) fn plan_lfs(
        &self,
        commit: ObjectId,
        tree: ObjectId,
        paths: &[RepoPath],
        byte_budget: u64,
    ) -> io::Result<LfsPlan> {
        let wanted = selected_paths(paths)?;
        let manifest = Manifest::collect(self, tree, Some(&wanted))?;
        let mut pointers = BTreeMap::new();
        let mut payload_bytes: u64 = 0;
        for path in paths {
            let Some(&(Mode::File | Mode::Executable, id)) = manifest.entries.get(path) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "selected LFS path must be an ordinary file: {}",
                        path.as_str()
                    ),
                ));
            };
            let pointer = match pointers.entry(id) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    *entry.insert(Pointer::read(self.pool(), id)?)
                }
            };
            payload_bytes = payload_bytes
                .checked_add(pointer.size)
                .filter(|&sum| sum <= byte_budget)
                .ok_or_else(|| invalid("selected LFS payloads exceed the output byte budget"))?;
        }
        Ok(LfsPlan {
            commit,
            manifest,
            pointers,
            payload_bytes,
        })
    }
}

pub(crate) fn open_lfs_store(object_store: &Path) -> io::Result<Dir> {
    let (parent, root_name) = match object_store.file_name() {
        Some(name) => (
            object_store
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
            name,
        ),
        None => (object_store, std::ffi::OsStr::new(".")),
    };
    Dir::open_ambient_dir(parent, ambient_authority())?.open_dir_nofollow(root_name)
}

impl Pointer {
    pub(super) fn read(pool: &crate::pool::LoosePool, id: ObjectId) -> io::Result<Self> {
        let mut bytes = Vec::new();
        pool.copy_framed_blob(id, &mut bytes, |length, _| {
            if length >= 1024 {
                return Err(invalid("selected file is not a bounded Git LFS pointer"));
            }
            Ok(())
        })?;
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.is_empty() {
            return Ok(Self {
                hash: None,
                size: 0,
            });
        }
        let invalid_pointer =
            || invalid("selected file is not a canonical, unextended Git LFS v1 pointer");
        let text = std::str::from_utf8(bytes).map_err(|_| invalid_pointer())?;
        let mut lines = text
            .strip_suffix('\n')
            .ok_or_else(invalid_pointer)?
            .split('\n');
        if !matches!(
            lines.next(),
            Some(
                "version https://git-lfs.github.com/spec/v1"
                    | "version https://hawser.github.com/spec/v1"
            )
        ) {
            return Err(invalid_pointer());
        }
        let oid = lines
            .next()
            .and_then(|v| v.strip_prefix("oid sha256:"))
            .ok_or_else(invalid_pointer)?;
        if oid.len() != 64
            || !oid
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid_pointer());
        }
        let hash = gix::ObjectId::from_hex(oid.as_bytes()).map_err(io::Error::other)?;
        let length = lines
            .next()
            .and_then(|v| v.strip_prefix("size "))
            .ok_or_else(invalid_pointer)?;
        let size = length.parse::<u64>().map_err(|_| invalid_pointer())?;
        if size == 0 || size.to_string() != length || lines.next().is_some() {
            return Err(invalid_pointer());
        }
        Ok(Self {
            hash: Some(hash),
            size,
        })
    }

    pub(super) fn copy_from_store(&self, store: &Path, output: &mut fs::File) -> io::Result<()> {
        if self.hash.is_none() {
            return Ok(());
        }
        self.copy(&open_lfs_store(store)?, output)
    }

    pub(super) fn copy(&self, root: &Dir, output: &mut fs::File) -> io::Result<()> {
        let Some(expected) = self.hash else {
            return Ok(());
        };
        let oid = expected.to_string();
        let shard = crate::restore::open_directory(root.try_clone()?, &oid[..2])?;
        let shard = crate::restore::open_directory(shard, &oid[2..4])?;
        let mut flags = OpenOptions::new();
        flags.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        flags.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        let mut input = shard.open_with(&oid, &flags)?;
        let meta = input.metadata()?;
        if !meta.is_file() || meta.len() != self.size {
            return Err(invalid(
                "local LFS payload is not an ordinary file of the declared size",
            ));
        }
        let mut hash = gix::hash::hasher(gix::hash::Kind::Sha256);
        let mut buffer = [0u8; 64 << 10];
        let mut left = self.size;
        while left != 0 {
            let n = buffer.len().min(left.try_into().unwrap_or(usize::MAX));
            input.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            output.write_all(&buffer[..n])?;
            left -= n as u64;
        }
        if input.read(&mut buffer[..1])? != 0
            || hash.try_finalize().map_err(io::Error::other)? != expected
        {
            return Err(invalid("local LFS payload differs from its exact pointer"));
        }
        Ok(())
    }
}
