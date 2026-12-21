//! A shared clone can retain unique local objects while borrowing its base.
//! Never open the original Git config or allow Git to follow its alternates.
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::io::{Read, Write};

#[derive(Debug, Serialize)]
pub struct BorrowedGitImport {
    pub translated: GitImport,
    pub exact_git_commit: String,
    pub primary_bytes: u64,
    pub primary_files: usize,
}

/// Reviewed roots for an isolated shared-clone recovery.
#[derive(Clone, Copy)]
pub enum BorrowedGitSelection<'a> {
    Commit(&'a str),
    RefSet(&'a Path),
}

/// Use only the shared clone's own ordinary records plus this separately
/// approved independent donor. The advertised head and alternate hint are
/// irrelevant: the caller specifies the exact native Git Commit.
pub fn import_borrowed_commit(
    source: &Path,
    donor: &Path,
    into: &Path,
    commit: &str,
    copy_budget: u64,
    decoded_budget: Option<u64>,
    options: GitImportOptions,
) -> io::Result<BorrowedGitImport> {
    import_borrowed_from_donors(
        source,
        &[donor],
        into,
        commit,
        copy_budget,
        decoded_budget,
        options,
    )
}

/// Use ordered approved stores to recover missing exact Git objects; no
/// donor can choose a ref or cause another location to be opened.
pub fn import_borrowed_from_donors(
    source: &Path,
    donors: &[&Path],
    into: &Path,
    commit: &str,
    copy_budget: u64,
    decoded_budget: Option<u64>,
    options: GitImportOptions,
) -> io::Result<BorrowedGitImport> {
    import_borrowed_selection(
        source,
        donors,
        into,
        BorrowedGitSelection::Commit(commit),
        copy_budget,
        decoded_budget,
        options,
    )
}

pub fn import_borrowed_selection(
    source: &Path,
    donors: &[&Path],
    into: &Path,
    selection: BorrowedGitSelection<'_>,
    copy_budget: u64,
    decoded_budget: Option<u64>,
    options: GitImportOptions,
) -> io::Result<BorrowedGitImport> {
    if decoded_budget == Some(0) {
        return Err(invalid("decoded borrowed Git byte budget must be positive"));
    }
    let mut limits = options.limits()?;
    limits.total_bytes = decoded_budget.or(limits.total_bytes);
    import_borrowed_with_limits(
        source,
        donors,
        into,
        selection,
        copy_budget,
        limits,
        options.checkout,
    )
    .map(|pair| pair.0)
}

pub(super) fn import_borrowed_with_limits(
    source: &Path,
    donor_paths: &[&Path],
    into: &Path,
    selection: BorrowedGitSelection<'_>,
    copy_budget: u64,
    limits: ImportLimits,
    checkout: bool,
) -> io::Result<(BorrowedGitImport, SourceRefs)> {
    large_stream::supported_platform()?;
    let roots = match selection {
        BorrowedGitSelection::Commit(commit) => {
            let pin = GitId::from_hex(commit.as_bytes()).map_err(git_err)?;
            if pin.is_null() || pin.to_string() != commit {
                return Err(invalid(
                    "borrowed Git import requires a complete exact Commit ID",
                ));
            }
            SourceRefs {
                algorithm: GitAlgorithm::from_hash(pin.kind())?,
                head: "main".parse().map_err(io::Error::other)?,
                branch: BTreeMap::from([("main".to_owned(), pin)]),
                tag: BTreeMap::new(),
                ignored: 0,
            }
        }
        BorrowedGitSelection::RefSet(path) => ref_set::read_pins_without_config(path, limits.refs)?,
    };
    let algorithm = roots.algorithm;
    let gitdir = git_directory(source)?;
    if !(1..=64).contains(&donor_paths.len()) {
        return Err(invalid(
            "borrowed Git recovery needs 1–64 approved local donor stores",
        ));
    }
    let destination_parent = into
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    let mut locations = HashSet::from([gitdir.clone()]);
    let mut donors = Vec::with_capacity(donor_paths.len());
    let cache = (8 << 20).min((64 << 20) / donor_paths.len());
    for path in donor_paths {
        if destination_parent.starts_with(fs::canonicalize(path)?) {
            return Err(invalid(
                "borrowed import output must be outside all Git repositories",
            ));
        }
        let mut donor = open_local(path)?;
        if !locations.insert(donor.git_dir().canonicalize()?) {
            return Err(invalid(
                "shared clone and approved donors must be distinct local repositories",
            ));
        }
        if donor.object_hash() != algorithm.hash() {
            return Err(invalid(
                "borrowed import donor uses a different Git object format",
            ));
        }
        donor.object_cache_size(cache);
        donors.push(donor);
    }
    if destination_parent.starts_with(fs::canonicalize(source)?) {
        return Err(invalid(
            "borrowed import output must be outside all Git repositories",
        ));
    }
    let original = Dir::open_ambient_dir(&gitdir, ambient_authority())?;
    let source_objects = original.open_dir_nofollow("objects")?;
    let info = source_objects.open_dir_nofollow("info")?;
    if !info.symlink_metadata("alternates")?.is_file() {
        return Err(invalid(
            "borrowed source requires an ordinary local alternates marker",
        ));
    }
    // Presence is recognized, but never read or resolved. A known HTTP
    // alternate layout remains explicitly unsupported.
    match info.symlink_metadata("http-alternates") {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => return Err(invalid("HTTP alternate layouts are not supported")),
        Err(error) => return Err(error),
    }
    let local_view = tempfile::tempdir_in(&destination_parent)?;
    setup_view(local_view.path(), algorithm)?;
    let mut tally = Primary {
        bytes: 0,
        files: 0,
        copy_budget,
    };
    copy_primary(
        &source_objects,
        &local_view.path().join("objects"),
        algorithm,
        &mut tally,
    )?;
    let git = open_local(local_view.path())?;
    let (translated, selected) = crate::bundle::restore_new(
        into,
        |target| {
            import_resolved(
                git,
                target,
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                    partial_bodies: Some(PartialBodies { donors: &donors }),
                },
                |_| Ok((roots.clone(), 0)),
                || Ok(()),
                || {},
            )
        },
        || {},
    )?;
    Ok((
        BorrowedGitImport {
            translated,
            exact_git_commit: roots.branch[roots.head.as_str()].to_string(),
            primary_bytes: tally.bytes,
            primary_files: tally.files,
        },
        selected,
    ))
}

pub(super) fn setup_view(at: &Path, algorithm: GitAlgorithm) -> io::Result<()> {
    fs::create_dir_all(at.join("objects/pack"))?;
    fs::create_dir_all(at.join("refs/heads"))?;
    fs::write(at.join("HEAD"), b"ref: refs/heads/main\n")?;
    let raw = if algorithm == GitAlgorithm::Sha256 {
        "[core]\nrepositoryformatversion = 1\nbare = true\n[extensions]\nobjectFormat = sha256\n"
    } else {
        "[core]\nrepositoryformatversion = 0\nbare = true\n"
    };
    fs::write(at.join("config"), raw)
}

struct Primary {
    bytes: u64,
    files: usize,
    copy_budget: u64,
}

fn copy_primary(
    source: &Dir,
    target: &Path,
    algorithm: GitAlgorithm,
    tally: &mut Primary,
) -> io::Result<()> {
    let hex_tail = if algorithm == GitAlgorithm::Sha256 {
        62
    } else {
        38
    };
    let mut observed = 0usize;
    for item in source.entries()? {
        let item = item?;
        observed += 1;
        if observed > MAX_OBJECTS {
            return Err(invalid(
                "borrowed source object inventory exceeds its work budget",
            ));
        }
        let name = item.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name == "pack" {
            let dir = source.open_dir_nofollow(name)?;
            for packed in dir.entries()? {
                let packed = packed?;
                observed += 1;
                if observed > MAX_OBJECTS {
                    return Err(invalid(
                        "borrowed source object inventory exceeds its work budget",
                    ));
                }
                let name = packed.file_name();
                let Some(pack_name) = name.to_str() else {
                    continue;
                };
                if pack_name.ends_with(".promisor") {
                    return Err(invalid(
                        "promisor packs are not supported in a borrowed Git clone",
                    ));
                }
                if pack_name
                    .strip_prefix("pack-")
                    .and_then(|tail| tail.split_once('.'))
                    .is_some_and(|(hex, suffix)| {
                        hex_name(hex, hex_tail + 2) && matches!(suffix, "idx" | "pack")
                    })
                {
                    copy_record(&dir, pack_name, &target.join("pack").join(pack_name), tally)?;
                }
            }
        } else if hex_name(name, 2) {
            let dir = source.open_dir_nofollow(name)?;
            let output = target.join(name);
            fs::create_dir(&output)?;
            for item in dir.entries()? {
                let item = item?;
                observed += 1;
                if observed > MAX_OBJECTS {
                    return Err(invalid(
                        "borrowed source object inventory exceeds its work budget",
                    ));
                }
                let name = item.file_name();
                if let Some(name) = name.to_str().filter(|name| hex_name(name, hex_tail)) {
                    copy_record(&dir, name, &output.join(name), tally)?;
                }
            }
        }
    }
    Ok(())
}

fn hex_name(name: &str, len: usize) -> bool {
    name.len() == len
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn copy_record(parent: &Dir, name: &str, out: &Path, tally: &mut Primary) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let mut input = parent.open_with(name, &opts)?;
    let found = input.metadata()?;
    if !found.is_file() {
        return Err(invalid(
            "borrowed primary Git object record is not an ordinary file",
        ));
    }
    let admitted = tally
        .bytes
        .checked_add(found.len())
        .filter(|sum| *sum <= tally.copy_budget)
        .ok_or_else(|| {
            invalid("borrowed Git primary stored bytes exceed the explicit copy budget")
        })?;
    let mut file = fs::File::create_new(out)?;
    if io::copy(&mut (&mut input).take(found.len()), &mut file)? != found.len()
        || input.read(&mut [0])? != 0
    {
        return Err(invalid(
            "borrowed primary Git record changed during the local copy",
        ));
    }
    file.flush()?;
    tally.bytes = admitted;
    tally.files += 1;
    Ok(())
}

// A bounded primary-only view for incremental bridge updates. The source
// config is parsed without imports only to confirm its ref/ID profile;
// Gitoxide never opens the original source repository or its alternates.
pub(super) struct BridgeView {
    original: PathBuf,
    root_handle: same_file::Handle,
    root: Dir,
    scratch: tempfile::TempDir,
    config: Vec<u8>,
    algorithm: GitAlgorithm,
    pub(super) primary_bytes: u64,
}

fn bounded_record(root: &Dir, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
    open_record(root, name)?
        .map(|file| crate::io::read_bounded(file, limit))
        .transpose()
}

fn open_record(root: &Dir, name: &str) -> io::Result<Option<cap_std::fs::File>> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    match root.open_with(name, &options) {
        Ok(file) if file.metadata()?.is_file() => Ok(Some(file)),
        Ok(_) => Err(invalid(
            "borrowed Git bridge control is not an ordinary file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_absent(root: &Dir, name: &str) -> io::Result<()> {
    match root.symlink_metadata(name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(invalid(
            "borrowed Git bridge requires a complete ordinary files-ref source",
        )),
        Err(error) => Err(error),
    }
}

impl BridgeView {
    pub(super) fn create(
        source: &Path,
        into: &Path,
        algorithm: GitAlgorithm,
        copy_budget: u64,
    ) -> io::Result<Self> {
        large_stream::supported_platform()?;
        let original = git_directory(source)?;
        let source = fs::canonicalize(source)?;
        let temp = std::env::temp_dir().canonicalize()?;
        if fs::canonicalize(into)?.starts_with(&source) || temp.starts_with(&source) {
            return Err(invalid(
                "borrowed bridge receiver and scratch must be outside the Git source",
            ));
        }
        let root = Dir::open_ambient_dir(&original, ambient_authority())?;
        let root_handle = same_file::Handle::from_file(root.try_clone()?.into_std_file())?;
        let config = Self::config_seal(&root, algorithm)?;
        let objects = root.open_dir_nofollow("objects")?;
        let info = objects.open_dir_nofollow("info")?;
        if !info.symlink_metadata("alternates")?.is_file() {
            return Err(invalid(
                "borrowed Git bridge requires an ordinary alternates marker",
            ));
        }
        require_absent(&info, "http-alternates")?;
        let scratch = tempfile::tempdir_in(temp)?;
        setup_view(scratch.path(), algorithm)?;
        let mut tally = Primary {
            bytes: 0,
            files: 0,
            copy_budget,
        };
        copy_primary(
            &objects,
            &scratch.path().join("objects"),
            algorithm,
            &mut tally,
        )?;
        Ok(Self {
            original,
            root_handle,
            root,
            scratch,
            config,
            algorithm,
            primary_bytes: tally.bytes,
        })
    }

    fn config_seal(root: &Dir, algorithm: GitAlgorithm) -> io::Result<Vec<u8>> {
        for absent in [
            "commondir",
            "config.worktree",
            "shallow",
            "reftable",
            EXPORT_INCOMPLETE,
        ] {
            require_absent(root, absent)?;
        }
        match root.open_dir_nofollow("info") {
            Ok(info) => require_absent(&info, "grafts")?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let config = bounded_record(root, "config", 1 << 20)?
            .ok_or_else(|| invalid("borrowed Git bridge needs the local files-ref config"))?;
        let parsed = gix::config::File::from_bytes_no_includes(
            &config,
            gix::config::file::Metadata::default(),
            Default::default(),
        )
        .map_err(git_err)?;
        if parsed.sections_by_name("include").is_some()
            || parsed.sections_by_name("includeIf").is_some()
            || parsed.raw_value("extensions.compatObjectFormat").is_ok()
            || parsed.raw_value("extensions.partialClone").is_ok()
            || parsed
                .raw_value("extensions.refStorage")
                .is_ok_and(|backend| backend.as_ref() != gix::bstr::BStr::new("files"))
        {
            return Err(invalid(
                "borrowed Git bridge cannot prove this exact local refs profile",
            ));
        }
        let format = parsed.raw_value("extensions.objectFormat").ok();
        let expected = algorithm.name();
        if format
            .as_deref()
            .map_or("sha1".as_bytes(), |entry| entry.as_ref())
            != expected.as_bytes()
        {
            return Err(invalid(
                "source object format differs from the exact approved Git commit",
            ));
        }
        drop(parsed);
        Ok(config)
    }

    pub(super) fn open(&self) -> io::Result<gix::Repository> {
        open_local(self.scratch.path())
    }

    pub(super) fn location(&self) -> &Path {
        &self.original
    }

    pub(super) fn observe(&self, source: &Path, reference: &BranchName) -> io::Result<SourceRefs> {
        let now = git_directory(source)?;
        if now != self.original
            || same_file::Handle::from_path(&now)? != self.root_handle
            || Self::config_seal(&self.root, self.algorithm)? != self.config
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "borrowed Git source changed during exact verification",
            ));
        }
        let found = match loose_branch(&self.root, reference, self.algorithm)? {
            Some(pin) => Some(pin),
            None => packed_branch(&self.root, reference, self.algorithm)?,
        }
        .ok_or_else(|| invalid("borrowed Git source is missing the exact selected branch"))?;
        Ok(SourceRefs {
            algorithm: self.algorithm,
            head: reference.clone(),
            branch: BTreeMap::from([(reference.as_str().to_owned(), found)]),
            tag: BTreeMap::new(),
            ignored: 0,
        })
    }
}

fn parse_pin(raw: &[u8], algo: GitAlgorithm) -> io::Result<GitId> {
    let id = GitId::from_hex(raw).map_err(git_err)?;
    if id.is_null() || id.kind() != algo.hash() || id.to_string().as_bytes() != raw {
        return Err(invalid(
            "borrowed Git branch does not contain an exact direct object name",
        ));
    }
    Ok(id)
}

fn loose_branch(root: &Dir, branch: &BranchName, algo: GitAlgorithm) -> io::Result<Option<GitId>> {
    let traverse = |dir: &Dir, child: &str| match dir.open_dir_nofollow(child) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let Some(refs) = traverse(root, "refs")? else {
        return Ok(None);
    };
    let Some(mut at) = traverse(&refs, "heads")? else {
        return Ok(None);
    };
    let mut parts = branch.as_str().split('/').peekable();
    let leaf = loop {
        let piece = parts.next().expect("validated nonempty branch");
        if parts.peek().is_none() {
            break piece;
        }
        let Some(next) = traverse(&at, piece)? else {
            return Ok(None);
        };
        at = next;
    };
    bounded_record(&at, leaf, 66)?
        .map(|b| {
            let raw = b.strip_suffix(b"\n").unwrap_or(&b);
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            parse_pin(raw, algo)
        })
        .transpose()
}

fn packed_branch(root: &Dir, branch: &BranchName, algo: GitAlgorithm) -> io::Result<Option<GitId>> {
    use std::io::{BufRead, BufReader};
    let Some(file) = open_record(root, "packed-refs")? else {
        return Ok(None);
    };
    let mut input = BufReader::new(file);
    let full = format!("refs/heads/{}", branch.as_str());
    let mut found = None;
    // Read at most the longest possible matching record into memory.
    // Longer unrelated names, comments and peeled rows are streamed past.
    let record_limit = 65 + full.len() + 3;
    let mut short = Vec::with_capacity(record_limit);
    loop {
        short.clear();
        let read = (&mut input)
            .take(record_limit as u64)
            .read_until(b'\n', &mut short)?;
        if read == 0 {
            break;
        }
        if !short.ends_with(b"\n") && read == record_limit {
            input.skip_until(b'\n')?;
            continue;
        }
        let line = short.strip_suffix(b"\n").unwrap_or(&short);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if !matches!(line.first(), None | Some(b'#' | b'^')) {
            if let Some(raw) = line
                .strip_suffix(full.as_bytes())
                .and_then(|p| p.strip_suffix(b" "))
            {
                let pin = parse_pin(raw, algo)?;
                if found.replace(pin).is_some() {
                    return Err(invalid(
                        "packed refs contain the selected branch more than once",
                    ));
                }
            }
        }
    }
    Ok(found)
}
