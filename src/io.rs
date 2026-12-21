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
pub(crate) fn sync_directory(directory: &Path) -> io::Result<()> {
    std::fs::File::open(directory)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_directory(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Open a regular final path component without following a symlink or blocking
/// on a Unix FIFO. The parent directory is selected by the caller.
pub(crate) fn open_regular_nofollow(path: &Path) -> io::Result<std::fs::File> {
    use cap_std::{ambient_authority, fs::Dir};
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing input filename"))?;
    let directory = Dir::open_ambient_dir(parent, ambient_authority())?;
    open_regular_at(&directory, Path::new(name))
}

pub(crate) fn open_regular_at(
    directory: &cap_std::fs::Dir,
    name: &Path,
) -> io::Result<std::fs::File> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::OpenOptions;
    #[cfg(unix)]
    use cap_std::fs::OpenOptionsExt;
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

/// Read the whole contents of an explicitly selected regular file.
pub fn read_regular_file_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    read_bounded(open_regular_nofollow(path)?, limit)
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

pub(crate) const TILED_JSON_MIN: usize = 4 << 20;

/// Require equality against the complete canonical serialization. For
/// wide records, compare bounded tiles instead of retaining a full copy.
pub(crate) fn require_canonical_json(
    value: &impl serde::Serialize,
    bytes: &[u8],
    error: &'static str,
) -> io::Result<()> {
    let mismatch = || io::Error::new(io::ErrorKind::InvalidData, error);
    if bytes.len() < TILED_JSON_MIN {
        if serde_json::to_vec(value).map_err(io::Error::other)? != bytes {
            return Err(mismatch());
        }
        return Ok(());
    }
    let mut comparison = CanonicalBytes::new(bytes);
    let encoded = {
        let mut output = io::BufWriter::with_capacity(32 << 10, &mut comparison);
        serde_json::to_writer(&mut output, value)
            .map_err(io::Error::other)
            .and_then(|()| output.flush())
    };
    comparison.finish(encoded, error)
}

pub(crate) struct CanonicalBytes<'a> {
    remaining: &'a [u8],
    differed: bool,
}

impl<'a> CanonicalBytes<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            remaining: bytes,
            differed: false,
        }
    }

    pub(crate) fn finish(self, encoded: io::Result<()>, error: &'static str) -> io::Result<()> {
        let mismatch = || io::Error::new(io::ErrorKind::InvalidData, error);
        if self.differed {
            return Err(mismatch());
        }
        encoded?;
        if !self.remaining.is_empty() {
            return Err(mismatch());
        }
        Ok(())
    }
}

impl Write for CanonicalBytes<'_> {
    fn write(&mut self, value: &[u8]) -> io::Result<usize> {
        match self.remaining.strip_prefix(value) {
            Some(rest) => {
                self.remaining = rest;
                Ok(value.len())
            }
            None => {
                self.differed = true;
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "canonical bytes differ",
                ))
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod canonical_wire_tests {
    use super::*;

    #[test]
    fn tiled_json_comparison_refuses_noncanonical_bytes_in_each_region() {
        let key = "canonical fixture";
        let text = "x".repeat(4 << 20);
        let encoded = serde_json::to_vec(&text).unwrap();
        require_canonical_json(&text, &encoded, key).unwrap();
        for offset in [1, 32 << 10, encoded.len() - 2] {
            let mut other = encoded.clone();
            other[offset] = b'y';
            let error = require_canonical_json(&text, &other, key).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), key);
        }
        assert!(require_canonical_json(&text, &encoded[..encoded.len() - 1], key).is_err());
        let mut extra = encoded;
        extra.push(b' ');
        assert!(require_canonical_json(&text, &extra, key).is_err());
        assert!(
            require_canonical_json(&serde_json::json!({"name": 1}), b"{\"name\": 1}", key).is_err()
        );
    }
}

/// Text as a terminal should show it: tabs, quotes and backslashes stay
/// readable, while control characters and invisible bidirectional
/// formatting characters (which can reorder what a reviewer sees) are
/// written as `\u{..}` escapes. A line feed is escaped too, since callers
/// print one logical line at a time.
pub fn terminal_text(text: &str) -> std::borrow::Cow<'_, str> {
    fn hidden(c: char) -> bool {
        (c.is_control() && c != '\t')
            || matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    }
    if !text.chars().any(hidden) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if hidden(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod terminal_tests {
    #[test]
    fn readable_text_is_unchanged_and_controls_are_visible() {
        let plain = "a\tb \"q\" \\ café";
        assert!(matches!(
            super::terminal_text(plain),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(super::terminal_text("x\u{1b}[2Jy"), "x\\u{1b}[2Jy");
        assert_eq!(super::terminal_text("a\u{202e}b\r"), "a\\u{202e}b\\u{d}");
    }
}
