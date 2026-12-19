//! Private task checkouts and verified DAG artifact handoff for trusted host CI.
use crate::{
    artifacts::{Artifact, ArtifactEntry},
    format::Mode,
    path::{RepoPath, portable_spelling},
    pool::LoosePool,
    restore::{apply_mode, open_directory},
    run_store::RunStore,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const WORK_ITEMS: usize = 100_000;
const WORK_BYTES: u64 = 2 << 30;

#[derive(Clone)]
pub(crate) struct DependencyOutput {
    pub(crate) directory: Option<String>,
    pub(crate) artifact: Artifact,
}

pub(crate) fn prepare(
    store: &RunStore,
    source: &Path,
    run: &Path,
    deps: &[DependencyOutput],
    cancelled: &impl Fn() -> io::Result<bool>,
) -> io::Result<TempDir> {
    let local = tempfile::Builder::new().prefix(".task-").tempdir_in(run)?;
    let exact = Dir::open_ambient_dir(source, ambient_authority())?;
    let output = Dir::open_ambient_dir(local.path(), ambient_authority())?;
    let mut bounds = Limits::default();
    let mut buffer = [0; 64 * 1024];
    let mut last = None;
    let mut check = || {
        let now = Instant::now();
        if last.is_none_or(|then| now.duration_since(then) >= Duration::from_millis(100)) {
            guard_cancel(cancelled)?;
            last = Some(now);
        }
        Ok(())
    };
    copy_sources(&exact, &output, 0, &mut bounds, &mut buffer, &mut check)?;
    apply_dependencies(store, &output, deps, &mut bounds, &mut check)?;
    Ok(local)
}

struct Limits {
    items: usize,
    bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            items: WORK_ITEMS,
            bytes: WORK_BYTES,
        }
    }
}
impl Limits {
    fn item(&mut self, bytes: u64) -> io::Result<()> {
        self.items = self
            .items
            .checked_sub(1)
            .ok_or_else(|| invalid("isolated task exceeds checkout entry limit"))?;
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or_else(|| invalid("isolated task exceeds checkout byte limit"))?;
        Ok(())
    }
}

fn copy_sources(
    source: &Dir,
    into: &Dir,
    depth: usize,
    limit: &mut Limits,
    buffer: &mut [u8],
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    if depth > 256 {
        return Err(invalid("isolated task source exceeds directory depth"));
    }
    for item in source.entries()? {
        check()?;
        let item = item?;
        let name = item.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("isolated task source path is not UTF-8"))?;
        let mode = item.file_type()?;
        if mode.is_dir() {
            limit.item(0)?;
            into.create_dir(name)?;
            copy_sources(
                &open_directory(source.try_clone()?, name)?,
                &open_directory(into.try_clone()?, name)?,
                depth + 1,
                limit,
                buffer,
                check,
            )?;
        } else if mode.is_file() {
            let mut read = source
                .open_with(
                    name,
                    OpenOptions::new().read(true).follow(FollowSymlinks::No),
                )?
                .into_std();
            let initial = read.metadata()?;
            if !initial.is_file() {
                return Err(invalid("isolated task source file was replaced"));
            }
            limit.item(initial.len())?;
            let mut stage = into
                .open_with(name, OpenOptions::new().write(true).create_new(true))?
                .into_std();
            // A bounded buffer lets a Run cancellation interrupt even a large checkout.
            let mut remaining = initial.len();
            while remaining != 0 {
                check()?;
                let step = remaining.min(buffer.len() as u64) as usize;
                read.read_exact(&mut buffer[..step])?;
                stage.write_all(&buffer[..step])?;
                remaining -= step as u64;
            }
            let after = read.metadata()?;
            if read.read(&mut [0])? != 0
                || initial.len() != after.len()
                || initial.modified()? != after.modified()?
            {
                return Err(invalid("isolated task source changed while being copied"));
            }
            if initial.permissions().mode() & 0o111 != 0 {
                apply_mode(&stage, Mode::Executable)?;
            }
        } else {
            return Err(invalid(
                "isolated task checkout refuses links and nonordinary files",
            ));
        }
    }
    Ok(())
}

fn apply_dependencies(
    store: &RunStore,
    into: &Dir,
    deps: &[DependencyOutput],
    limit: &mut Limits,
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut outputs: BTreeMap<RepoPath, &ArtifactEntry> = BTreeMap::new();
    let mut spellings = BTreeSet::new();
    let mut parent_spelling = BTreeMap::<String, String>::new();
    for dependency in deps {
        for entry in &dependency.artifact.entries {
            let path = match &dependency.directory {
                Some(dir) => format!("{dir}/{}", entry.path),
                None => entry.path.clone(),
            };
            let path: RepoPath = path.parse().map_err(io::Error::other)?;
            if let Some(old) = outputs.get(&path) {
                if (old.bytes, old.mode, &old.blob) != (entry.bytes, entry.mode, &entry.blob) {
                    return Err(invalid(
                        "dependency artifacts disagree at the same output path",
                    ));
                }
                continue;
            }
            for prefix in path
                .as_str()
                .match_indices('/')
                .map(|(end, _)| &path.as_str()[..end])
            {
                let known = parent_spelling
                    .entry(portable_spelling(prefix))
                    .or_insert_with(|| prefix.to_owned());
                if known != prefix {
                    return Err(invalid(
                        "dependency artifact directories have aliased spelling",
                    ));
                }
            }
            if !spellings.insert(portable_spelling(path.as_str())) {
                return Err(invalid("dependency artifacts alias an output path"));
            }
            limit.item(entry.bytes)?;
            outputs.insert(path, entry);
        }
    }
    for path in outputs.keys() {
        for (offset, _) in path.as_str().match_indices('/') {
            if spellings.contains(&portable_spelling(&path.as_str()[..offset])) {
                return Err(invalid(
                    "dependency artifacts conflict as a file and directory",
                ));
            }
        }
    }
    if outputs.is_empty() {
        return Ok(());
    }
    let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
    for (path, entry) in outputs {
        check()?;
        let (parent, leaf) = path
            .as_str()
            .rsplit_once('/')
            .unwrap_or(("", path.as_str()));
        let mut out = into.try_clone()?;
        for part in parent.split('/').filter(|part| !part.is_empty()) {
            match out.create_dir(part) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            out = open_directory(out, part)?;
        }
        match out.symlink_metadata(leaf) {
            Ok(old) if old.is_file() => out.remove_file(leaf)?,
            Ok(_) => {
                return Err(invalid(
                    "dependency output would replace a nonordinary source entry",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let mut target = out
            .open_with(leaf, OpenOptions::new().write(true).create_new(true))?
            .into_std();
        pool.copy_blob_sized(
            entry.blob.parse().map_err(io::Error::other)?,
            entry.bytes,
            CheckedWriter {
                writer: &mut target,
                check,
            },
        )?;
        apply_mode(
            &target,
            Mode::try_from(entry.mode).map_err(io::Error::other)?,
        )?;
    }
    Ok(())
}

struct CheckedWriter<'a, W, F> {
    writer: &'a mut W,
    check: &'a mut F,
}

impl<W: Write, F: FnMut() -> io::Result<()>> Write for CheckedWriter<'_, W, F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (self.check)()?;
        self.writer.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

fn guard_cancel(cancelled: &impl Fn() -> io::Result<bool>) -> io::Result<()> {
    if cancelled()? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled by request",
        ));
    }
    Ok(())
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
