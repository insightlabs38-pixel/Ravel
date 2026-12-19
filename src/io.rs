use std::{
    io,
    io::{Read, Write},
    path::Path,
};

/// Read a complete payload, rejecting overflow instead of returning a prefix.
pub fn read_bounded(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let probe_limit = limit.checked_add(1).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "read limit exceeds the supported range",
        )
    })?;
    let mut bytes = Vec::new();
    reader.take(probe_limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload exceeds the configured limit",
        ));
    }
    Ok(bytes)
}

/// Publish a file without replacing an existing destination, within a trusted directory.
/// Flushes the contents and, on Unix, the directory entry. An error after persistence
/// may leave the completed file present; callers must verify it on an idempotent retry.
pub fn publish_new(path: &Path, contents: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    sync_directory(directory)
}

#[cfg(unix)]
fn sync_directory(directory: &Path) -> io::Result<()> {
    std::fs::File::open(directory)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Open a regular final path component without following a symlink or blocking
/// on a Unix FIFO. The parent directory is selected by the caller.
pub(crate) fn open_regular_nofollow(path: &Path) -> io::Result<std::fs::File> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    #[cfg(unix)]
    use cap_std::fs::OpenOptionsExt;
    use cap_std::{
        ambient_authority,
        fs::{Dir, OpenOptions},
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing input filename"))?;
    let directory = Dir::open_ambient_dir(parent, ambient_authority())?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = directory.open_with(name, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "input is not a regular file",
        ));
    }
    Ok(file)
}

/// Publish a fully prepared directory on the same filesystem, without
/// replacing an existing entry. Callers own preparation and durability.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn move_directory_new(
    from: &std::path::Path,
    to: &std::path::Path,
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            from,
            rustix::fs::CWD,
            to,
            rustix::fs::RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if [from, to]
            .iter()
            .any(|path| path.as_os_str().encode_wide().any(|word| word == 0))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "directory move path contains NUL",
            ));
        }
        atomicwrites::move_atomic(from, to)
    }
}
