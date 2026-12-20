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

fn setup_view(at: &Path, algorithm: GitAlgorithm) -> io::Result<()> {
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
