//! Private task checkouts and verified DAG artifact handoff for trusted host CI.
#[cfg(unix)]
use crate::object::blob_hasher;
use crate::{
    artifacts::{Artifact, ArtifactEntry},
    format::Mode,
    object::ObjectId,
    path::{RepoPath, portable_spelling},
    pipeline::{CheckoutBudget, Task},
    pool::LoosePool,
    restore::{apply_mode, open_directory},
    run_store::RunStore,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::PermissionsExt as CapPermissionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::TempDir;

mod checked_links;
use checked_links::LinkCopies;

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
    task: &Task,
    admission: CheckoutBudget,
    cancelled: &impl Fn() -> io::Result<bool>,
) -> io::Result<(TempDir, Option<ObjectId>)> {
    let local = tempfile::Builder::new().prefix(".task-").tempdir_in(run)?;
    let exact = Dir::open_ambient_dir(source, ambient_authority())?;
    let output = Dir::open_ambient_dir(local.path(), ambient_authority())?;
    let mut bounds = Limits::from(admission);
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
    #[cfg(windows)]
    if task.deterministic_host_cache {
        return Err(invalid(
            "Windows isolated tasks do not claim trusted cache identities",
        ));
    }
    if task.deterministic_host_cache || task.inputs_only {
        project_sources(task, &exact, &output, &mut bounds, &mut buffer, &mut check)?;
    } else {
        copy_full_sources(&exact, &output, &mut bounds, &mut buffer, &mut check)?;
    }
    #[cfg(unix)]
    let projection = task
        .deterministic_host_cache
        .then(|| projection_identity(&output, &mut buffer, &mut check))
        .transpose()?;
    #[cfg(windows)]
    let projection = None;
    apply_dependencies(store, &output, deps, &mut bounds, &mut check)?;
    Ok((local, projection))
}

struct Limits {
    items: usize,
    bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        CheckoutBudget::default().into()
    }
}
impl From<CheckoutBudget> for Limits {
    fn from(value: CheckoutBudget) -> Self {
        Self {
            items: value.entries as usize,
            bytes: value.bytes,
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

fn copy_full_sources(
    source: &Dir,
    into: &Dir,
    limit: &mut Limits,
    buffer: &mut [u8],
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut links = LinkCopies::default();
    copy_sources(
        source,
        into,
        &mut PathBuf::new(),
        0,
        &mut SourceCopy {
            limit,
            buffer,
            check,
            links: Some(&mut links),
        },
    )?;
    links.publish(into, check)
}

struct SourceCopy<'a, F> {
    limit: &'a mut Limits,
    buffer: &'a mut [u8],
    check: &'a mut F,
    links: Option<&'a mut LinkCopies>,
}

fn copy_sources(
    source: &Dir,
    into: &Dir,
    parent: &mut PathBuf,
    depth: usize,
    copy: &mut SourceCopy<'_, impl FnMut() -> io::Result<()>>,
) -> io::Result<()> {
    if depth > 256 {
        return Err(invalid("isolated task source exceeds directory depth"));
    }
    for item in source.entries()? {
        (copy.check)()?;
        let item = item?;
        let name = item.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("isolated task source path is not UTF-8"))?;
        let mode = item.file_type()?;
        if mode.is_dir() {
            copy.limit.item(0)?;
            into.create_dir(name)?;
            parent.push(name);
            copy_sources(
                &open_directory(source.try_clone()?, name)?,
                &open_directory(into.try_clone()?, name)?,
                parent,
                depth + 1,
                copy,
            )?;
            parent.pop();
        } else if mode.is_file() {
            copy_regular(source, into, name, copy.limit, copy.buffer, copy.check)?;
        } else if mode.is_symlink() && copy.links.is_some() {
            copy.links
                .as_deref_mut()
                .expect("link copy was selected")
                .collect(source, parent, name, copy.limit)?;
        } else {
            return Err(invalid(
                "isolated task projection refuses links and nonordinary files",
            ));
        }
    }
    Ok(())
}

fn copy_regular(
    source: &Dir,
    into: &Dir,
    name: &str,
    limit: &mut Limits,
    buffer: &mut [u8],
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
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
    #[cfg(unix)]
    if initial.permissions().mode() & 0o111 != 0 {
        apply_mode(&stage, Mode::Executable)?;
    }
    Ok(())
}

fn project_sources(
    task: &Task,
    source: &Dir,
    into: &Dir,
    limit: &mut Limits,
    buffer: &mut [u8],
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let paths: BTreeSet<_> = task
        .inputs
        .iter()
        .map(|input| {
            let path = task
                .directory
                .as_ref()
                .map_or_else(|| input.clone(), |dir| format!("{dir}/{input}"));
            path.parse::<RepoPath>().map_err(io::Error::other)
        })
        .collect::<io::Result<_>>()?;
    #[cfg(windows)]
    crate::checkout::verify_windows_projection_spelling(source, &paths)?;
    let mut links = LinkCopies::default();
    for path in &paths {
        check()?;
        let path = path.as_str();
        let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
        let components = || parent.split('/').filter(|part| !part.is_empty());
        let mut src = source.try_clone()?;
        for part in components() {
            src = open_directory(src, part)?;
        }
        let meta = src.symlink_metadata(leaf)?;
        if path
            .match_indices('/')
            .any(|(end, _)| paths.contains(&path[..end]))
        {
            // An ancestor selector avoids duplicate copies, not validation
            // of an exact nested declaration. Never follow a link ancestor.
            continue;
        }
        let mut dst = into.try_clone()?;
        for part in components() {
            dst = budgeted_directory(dst, part, limit)?;
        }
        if meta.is_dir() {
            limit.item(0)?;
            dst.create_dir(leaf)?;
            copy_sources(
                &open_directory(src, leaf)?,
                &open_directory(dst, leaf)?,
                &mut PathBuf::from(path),
                0,
                &mut SourceCopy {
                    limit,
                    buffer,
                    check,
                    links: Some(&mut links),
                },
            )?;
        } else if meta.is_file() {
            copy_regular(&src, &dst, leaf, limit, buffer, check)?;
        } else if meta.is_symlink() {
            links.collect(&src, Path::new(parent), leaf, limit)?;
        } else {
            return Err(invalid("projected task input is not a supported file kind"));
        }
    }
    links.publish_projected(into, &paths, check)
}

#[cfg(unix)]
fn projection_identity(
    dir: &Dir,
    buffer: &mut [u8],
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<ObjectId> {
    fn visit(
        dir: &Dir,
        prefix: &str,
        hash: &mut blake3::Hasher,
        buffer: &mut [u8],
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let names = dir
            .entries()?
            .map(|row| row.map(|item| item.file_name()))
            .collect::<io::Result<BTreeSet<_>>>()?;
        for name in names {
            check()?;
            let name = name
                .to_str()
                .ok_or_else(|| invalid("projected input is not UTF-8"))?;
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let meta = dir.symlink_metadata(name)?;
            hash.update(&(path.len() as u64).to_le_bytes());
            hash.update(path.as_bytes());
            if meta.is_dir() {
                hash.update(b"D");
                visit(
                    &open_directory(dir.try_clone()?, name)?,
                    &path,
                    hash,
                    buffer,
                    check,
                )?;
            } else if meta.is_file() {
                let mut file = dir
                    .open_with(
                        name,
                        OpenOptions::new().read(true).follow(FollowSymlinks::No),
                    )?
                    .into_std();
                let mut left = meta.len();
                let mut bytes = blob_hasher(left);
                while left != 0 {
                    check()?;
                    let n = left.min(buffer.len() as u64) as usize;
                    file.read_exact(&mut buffer[..n])?;
                    bytes.update(&buffer[..n]);
                    left -= n as u64;
                }
                if file.read(&mut [0])? != 0 {
                    return Err(invalid("projected input changed before cache proof"));
                }
                hash.update(b"F");
                hash.update(&[u8::from(meta.permissions().mode() & 0o111 != 0)]);
                hash.update(bytes.finalize().as_bytes());
            } else if meta.is_symlink() {
                let target =
                    crate::native_link::observe_worktree_target(dir, Path::new(name), &meta)?;
                hash.update(b"L");
                hash.update(&(target.len() as u64).to_le_bytes());
                hash.update(&target);
            } else {
                return Err(invalid("projected input is not a supported file kind"));
            }
        }
        Ok(())
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0ISOLATED-INPUTS\0v1\0");
    visit(dir, "", &mut hash, buffer, check)?;
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

// The task scratch is private. Count only a directory we actually add;
// an existing file or junction cannot satisfy a directory overlay.
fn budgeted_directory(parent: Dir, name: &str, limit: &mut Limits) -> io::Result<Dir> {
    match parent.symlink_metadata(name) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            limit.item(0)?;
            parent.create_dir(name)?;
        }
        Err(error) => return Err(error),
    }
    open_directory(parent, name)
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
            out = budgeted_directory(out, part, limit)?;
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

// Compute the same selected-input identity before creating a private writable
// checkout. The caller may only skip that checkout on a verified cache replay.
#[cfg(unix)]
pub(crate) fn replay_projection(
    source: &Path,
    task: &Task,
    admission: CheckoutBudget,
    cancelled: &impl Fn() -> io::Result<bool>,
) -> io::Result<ObjectId> {
    #[derive(Default)]
    enum Selection {
        #[default]
        Entire,
        Partial(BTreeMap<String, Selection>),
    }

    fn insert(parts: &[&str], into: &mut BTreeMap<String, Selection>) {
        if let [name] = parts {
            into.insert((*name).into(), Selection::Entire);
        } else if let Selection::Partial(children) = into
            .entry(parts[0].into())
            .or_insert_with(|| Selection::Partial(BTreeMap::new()))
        {
            insert(&parts[1..], children);
        }
    }

    struct Proof<'a, F> {
        hash: blake3::Hasher,
        buffer: [u8; 64 * 1024],
        limits: Limits,
        cancelled: &'a F,
        last: Option<Instant>,
    }

    impl<F: Fn() -> io::Result<bool>> Proof<'_, F> {
        fn check(&mut self) -> io::Result<()> {
            let now = Instant::now();
            if self
                .last
                .is_none_or(|then| now.duration_since(then) >= Duration::from_millis(100))
            {
                guard_cancel(self.cancelled)?;
                self.last = Some(now);
            }
            Ok(())
        }

        fn prefix(&mut self, name: &str, kind: &[u8]) {
            self.hash.update(&(name.len() as u64).to_le_bytes());
            self.hash.update(name.as_bytes());
            self.hash.update(kind);
        }

        fn node(
            &mut self,
            dir: &Dir,
            name: &str,
            path: &str,
            selected: &Selection,
            depth: usize,
        ) -> io::Result<()> {
            self.check()?;
            let meta = dir.symlink_metadata(name)?;
            if meta.is_dir() {
                self.limits.item(0)?;
                self.prefix(path, b"D");
                self.children(
                    &open_directory(dir.try_clone()?, name)?,
                    path,
                    selected,
                    depth,
                )
            } else if meta.is_file() && matches!(selected, Selection::Entire) {
                let mut file = dir
                    .open_with(
                        name,
                        OpenOptions::new().read(true).follow(FollowSymlinks::No),
                    )?
                    .into_std();
                let before = file.metadata()?;
                if !before.is_file() {
                    return Err(invalid("projected input stopped being a regular file"));
                }
                let mut left = before.len();
                self.limits.item(left)?;
                let mut bytes = blob_hasher(left);
                while left != 0 {
                    self.check()?;
                    let n = left.min(self.buffer.len() as u64) as usize;
                    file.read_exact(&mut self.buffer[..n])?;
                    bytes.update(&self.buffer[..n]);
                    left -= n as u64;
                }
                let after = file.metadata()?;
                if file.read(&mut [0])? != 0
                    || before.len() != after.len()
                    || before.modified()? != after.modified()?
                    || before.permissions().mode() != after.permissions().mode()
                {
                    return Err(invalid("projected input changed during cache verification"));
                }
                self.prefix(path, b"F");
                self.hash
                    .update(&[u8::from(before.permissions().mode() & 0o111 != 0)]);
                self.hash.update(bytes.finalize().as_bytes());
                Ok(())
            } else {
                Err(invalid(
                    "projected input is not an ordinary file or directory",
                ))
            }
        }

        fn children(
            &mut self,
            dir: &Dir,
            prefix: &str,
            selected: &Selection,
            depth: usize,
        ) -> io::Result<()> {
            let name_at = |name: &str| {
                if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}/{name}")
                }
            };
            match selected {
                Selection::Partial(children) => {
                    for (name, child) in children {
                        self.node(dir, name, &name_at(name), child, 0)?;
                    }
                }
                Selection::Entire => {
                    if depth > 256 {
                        return Err(invalid("isolated task source exceeds directory depth"));
                    }
                    let mut names = BTreeSet::new();
                    for row in dir.entries()? {
                        self.check()?;
                        names.insert(row?.file_name());
                        if names.len() > self.limits.items {
                            return Err(invalid("isolated task exceeds checkout entry limit"));
                        }
                    }
                    for name in names {
                        let name = name
                            .to_str()
                            .ok_or_else(|| invalid("projected input is not UTF-8"))?;
                        self.node(dir, name, &name_at(name), &Selection::Entire, depth + 1)?;
                    }
                }
            }
            Ok(())
        }
    }

    let mut selected = BTreeMap::new();
    for input in &task.inputs {
        let path = task
            .directory
            .as_ref()
            .map_or_else(|| input.clone(), |dir| format!("{dir}/{input}"));
        let path: RepoPath = path.parse().map_err(io::Error::other)?;
        let parts: Vec<_> = path.as_str().split('/').collect();
        if parts.len() > 128 {
            return Err(invalid(
                "direct projection exceeds its explicit path depth budget",
            ));
        }
        insert(&parts, &mut selected);
    }
    let mut proof = Proof {
        hash: blake3::Hasher::new(),
        buffer: [0; 64 * 1024],
        limits: Limits::from(admission),
        cancelled,
        last: None,
    };
    proof.hash.update(b"RAVEL\0ISOLATED-INPUTS\0v1\0");
    let root = Dir::open_ambient_dir(source, ambient_authority())?;
    proof.children(&root, "", &Selection::Partial(selected), 0)?;
    guard_cancel(cancelled)?;
    Ok(ObjectId(*proof.hash.finalize().as_bytes()))
}

#[cfg(all(unix, test))]
mod direct_projection_tests {
    use super::*;
    use crate::pipeline::Pipeline;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn task(inputs: &[&str]) -> Task {
        let raw = format!(
            "schema=1\nname='projection-test'\nisolated_jobs=2\n[[tasks]]\nname='project'\nargv=['/bin/sh','-c','true']\ninputs={inputs:?}\noutputs=['receipt']\ndeterministic_host_cache=true\n"
        );
        Pipeline::parse(&raw).unwrap().tasks[0].clone()
    }

    #[test]
    fn direct_projection_matches_copied_inputs_for_nesting_modes_and_overlap() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("src");
        let run = base.path().join("run");
        fs::create_dir_all(source.join("a/nested/empty")).unwrap();
        fs::create_dir(&run).unwrap();
        fs::write(source.join("a/z"), b"").unwrap();
        fs::write(source.join("a/nested/code"), vec![17; 160_000]).unwrap();
        fs::set_permissions(
            source.join("a/nested/code"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::write(source.join("a-nested"), b"separate lexical sibling").unwrap();
        fs::write(source.join("outside"), b"not a declared input").unwrap();
        let store = RunStore::open(base.path(), true).unwrap();
        for inputs in [
            vec!["a", "a/z", "a/nested/code", "a-nested"],
            vec!["a/nested/code", "a/z", "a-nested"],
            vec!["a/nested/empty"],
        ] {
            let task = task(&inputs);
            let expected = prepare(
                &store,
                &source,
                &run,
                &[],
                &task,
                CheckoutBudget::default(),
                &|| Ok(false),
            )
            .unwrap()
            .1
            .unwrap();
            assert_eq!(
                replay_projection(&source, &task, CheckoutBudget::default(), &|| Ok(false))
                    .unwrap(),
                expected
            );
        }
        let selected = task(&["a", "a-nested"]);
        let old = replay_projection(&source, &selected, CheckoutBudget::default(), &|| Ok(false))
            .unwrap();
        fs::write(source.join("a/nested/code"), vec![16; 160_000]).unwrap();
        assert_ne!(
            replay_projection(&source, &selected, CheckoutBudget::default(), &|| Ok(false))
                .unwrap(),
            old
        );
        assert_eq!(
            replay_projection(&source, &selected, CheckoutBudget::default(), &|| Ok(true))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        std::os::unix::fs::symlink(source.join("outside"), source.join("link")).unwrap();
        let linked = task(&["link"]);
        assert!(
            replay_projection(&source, &linked, CheckoutBudget::default(), &|| Ok(false)).is_err()
        );
        assert!(
            prepare(
                &store,
                &source,
                &run,
                &[],
                &linked,
                CheckoutBudget::default(),
                &|| Ok(false)
            )
            .is_err()
        );
    }
}
