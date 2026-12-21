//! Explicit bounded transfer for oversized immutable Blobs. Metadata still
//! uses the existing native decoder and its separate, smaller bound.
use super::*;
use std::{
    io::Read,
    process::{Child, ChildStdout, Command, Stdio},
};

pub(super) fn supported_platform() -> io::Result<()> {
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "streaming Git transfer requires atomic directory publication",
        ))
    }
}

struct GitBody {
    child: Child,
    output: ChildStdout,
}

impl Drop for GitBody {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) fn absolute_git_executable() -> io::Result<PathBuf> {
    let path = std::env::var_os("PATH")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "local Git is not on PATH"))?;
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    for dir in std::env::split_paths(&path).filter(|path| path.is_absolute()) {
        let executable = dir.join(name);
        if let Ok(meta) = fs::metadata(&executable) {
            if !meta.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Ok(executable);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "trusted local Git requires an executable on an absolute PATH entry",
    ))
}

pub(super) fn local_git(executable: &Path, directory: &Path) -> Command {
    // Set the validated directory using the OS, not a Git path argument.
    // Windows canonical paths can be verbatim ("\\?\…"), which the Git
    // for Windows command line and its Unix path conversions need not accept.
    // Resolve the absolute executable first: never discover git in the donor.
    let mut command = Command::new(executable);
    command.current_dir(directory).env_clear();
    for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("--no-replace-objects")
        .arg("--git-dir=.");
    command
}

pub(super) fn import_blob(
    source: &gix::Repository,
    pool: &mut crate::pool::RecordPopulation<'_>,
    id: GitId,
    length: u64,
) -> io::Result<ObjectId> {
    with_git_blob(source, id, length, |stream| {
        pool.store_imported_blob(stream, length)
    })
}

/// Read an already selected ordinary loose Git Blob using the same
/// Git-format decoder and exact ID seal, without opening a subprocess.
pub(super) fn import_loose_blob(
    source: &gix::Repository,
    pool: &mut crate::pool::RecordPopulation<'_>,
    id: GitId,
    length: u64,
) -> io::Result<ObjectId> {
    use cap_fs_ext::DirExt as _;
    use cap_std::{ambient_authority, fs::Dir};

    let name = id.to_string();
    let common = Dir::open_ambient_dir(source.common_dir(), ambient_authority())?;
    let objects = common.open_dir_nofollow("objects")?;
    let prefix = objects.open_dir_nofollow(&name[..2])?;
    let file = crate::io::open_regular_at(&prefix, Path::new(&name[2..]))?;
    // Bound actual encoded work separately from declared decoded length.
    // Ordinary zlib overhead is far smaller than this headroom.
    let encoded_limit = length
        .checked_add(length / 16)
        .and_then(|n| n.checked_add(16 << 20))
        .ok_or_else(|| invalid("loose Git Blob length exceeds the encoded budget"))?;
    if file.metadata()?.len() > encoded_limit {
        return Err(invalid("loose Git Blob exceeds its encoded byte allowance"));
    }
    let input_budget = encoded_limit
        .checked_add(1)
        .ok_or_else(|| invalid("loose Git Blob encoded admission overflows"))?;
    let mut decoder = LooseZlib {
        input: io::BufReader::with_capacity(64 << 10, file.take(input_budget)),
        inflater: gix::features::zlib::Decompress::new(),
        ended: false,
    };
    let header = objs::encode::loose_header(GitKind::Blob, length);
    let mut actual = vec![0; header.len()];
    decoder.read_exact(&mut actual)?;
    if actual.as_slice() != header.as_slice() {
        return Err(invalid(
            "streamed loose Git Blob header is not canonical or changed",
        ));
    }
    let mut hash = gix::hash::hasher(source.object_hash());
    hash.update(&header);
    let mut checked = BodyReader {
        source: &mut decoder,
        left: length,
        check: Some(GitSeal { hash, expected: id }),
        ended: false,
    };
    let native = pool.store_imported_blob(&mut checked, length)?;
    if !checked.ended {
        return Err(invalid(
            "native writer did not consume the whole verified loose Git Blob",
        ));
    }
    Ok(native)
}

/// Stream a non-delta packed Blob through a verified compressed byte
/// region. Never call the object location helper that first expands the
/// full body. All pack and index file opens stay under the admitted
/// common object directory.
pub(super) fn import_packed_base_blob(
    source: &gix::Repository,
    pool: &mut crate::pool::RecordPopulation<'_>,
    id: GitId,
    length: u64,
) -> io::Result<ObjectId> {
    use cap_fs_ext::DirExt as _;
    use cap_std::{ambient_authority, fs::Dir};
    use gix::odb::pack;
    use std::io::{Seek as _, SeekFrom};

    // This bounded fallback only needs indexes, not unrelated pack data.
    // Operators with wider index sets can still authorize trusted Git.
    const INDEX_BYTES: u64 = 128 << 20;
    const INDEX_FILES: usize = 4096;
    let common = Dir::open_ambient_dir(source.common_dir(), ambient_authority())?;
    let objects = common.open_dir_nofollow("objects")?;
    let packs = objects.open_dir_nofollow("pack")?;
    let algorithm = source.object_hash();
    let hash_size = algorithm.len_in_bytes();
    let digits = hash_size * 2;
    let unavailable = |message| io::Error::new(io::ErrorKind::Unsupported, message);
    let mut names = Vec::new();
    for entry in packs.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(hex) = name
            .strip_prefix("pack-")
            .and_then(|s| s.strip_suffix(".idx"))
        else {
            continue;
        };
        if hex.len() != digits
            || !hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            continue;
        }
        if names.len() == INDEX_FILES {
            return Err(unavailable(
                "native pack index count exceeds default streaming admission; use --large-blob-budget",
            ));
        }
        names.push(name.to_string());
    }
    names.sort_unstable();
    let mut left = INDEX_BYTES;
    for name in names {
        let index_file = crate::io::open_regular_at(&packs, Path::new(&name))?;
        let bytes = index_file.metadata()?.len();
        left = left.checked_sub(bytes)
            .ok_or_else(|| unavailable("native pack index bytes exceed default streaming admission; use --large-blob-budget"))?;
        let mut encoded = Vec::new();
        encoded
            .try_reserve_exact(bytes as usize)
            .map_err(io::Error::other)?;
        index_file.take(bytes + 1).read_to_end(&mut encoded)?;
        if encoded.len() as u64 != bytes || encoded.len() < 2 * hash_size {
            return Err(invalid(
                "packed Git index changed length or has no full trailer",
            ));
        }

        let mut checksum = gix::hash::hasher(algorithm);
        checksum.update(&encoded[..encoded.len() - hash_size]);
        if checksum.try_finalize().map_err(git_err)?.as_bytes()
            != &encoded[encoded.len() - hash_size..]
        {
            return Err(invalid("packed Git index checksum does not match"));
        }
        let index = pack::index::File::from_data(encoded, PathBuf::from(&name), algorithm)
            .map_err(git_err)?;
        let Some(hit) = index.lookup(id) else {
            continue;
        };
        let expected_pack = index.pack_checksum();
        let expected_name = format!("pack-{expected_pack}.idx");
        if name != expected_name {
            return Err(invalid(
                "packed Git index filename and pack identity differ",
            ));
        }
        let pack_name = format!("pack-{expected_pack}.pack");
        let mut file = crate::io::open_regular_at(&packs, Path::new(&pack_name))?;
        let entity_bytes = file.metadata()?.len();
        let trailer_offset = entity_bytes
            .checked_sub(hash_size as u64)
            .filter(|n| *n > 12)
            .ok_or_else(|| invalid("Git pack has no complete data region"))?;
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        let (_, records) = pack::data::header::decode(&header).map_err(git_err)?;
        if records != index.num_objects() {
            return Err(invalid("Git pack and index object counts differ"));
        }
        file.seek(SeekFrom::Start(trailer_offset))?;
        let mut trailing = vec![0; hash_size];
        file.read_exact(&mut trailing)?;
        if trailing.as_slice() != expected_pack.as_bytes() || file.read(&mut [0])? != 0 {
            return Err(invalid("Git pack trailer does not match its checked index"));
        }
        let start = index.pack_offset_at_index(hit);
        let mut end = trailer_offset;
        let mut matches = 0;
        for row in index.iter() {
            let at = row.pack_offset;
            if at < 12 || at >= trailer_offset {
                return Err(invalid("Git pack index references outside its data region"));
            }
            if at == start {
                matches += 1;
            }
            if at > start {
                end = end.min(at);
            }
        }
        if matches != 1 || start >= end {
            return Err(invalid("Git pack has an invalid or ambiguous body extent"));
        }
        let max_wire = length
            .checked_add(length / 16)
            .and_then(|v| v.checked_add(16 << 20))
            .ok_or_else(|| invalid("Git pack body span allowance overflows"))?;
        if end - start > max_wire {
            return Err(invalid("Git pack body span exceeds encoded byte allowance"));
        }
        file.seek(SeekFrom::Start(start))?;
        let mut compressed = PackCrc {
            source: file.take(end - start),
            crc: 0,
        };
        let entry = pack::data::Entry::from_read(&mut compressed, start, hash_size)?;
        if !matches!(entry.header, pack::data::entry::Header::Blob) {
            // A second admitted pack may store the same ID as a base.
            continue;
        }
        if entry.decompressed_size != length {
            return Err(invalid("Git pack entry and selected Blob lengths differ"));
        }
        let mut decoder = LooseZlib {
            input: io::BufReader::with_capacity(64 << 10, compressed),
            inflater: gix::features::zlib::Decompress::new(),
            ended: false,
        };
        let mut hash = gix::hash::hasher(algorithm);
        hash.update(&objs::encode::loose_header(GitKind::Blob, length));
        let mut checked = BodyReader {
            source: &mut decoder,
            left: length,
            check: Some(GitSeal { hash, expected: id }),
            ended: false,
        };
        let native = pool.store_imported_blob(&mut checked, length)?;
        if !checked.ended {
            return Err(invalid(
                "native writer did not consume the verified packed Git Blob",
            ));
        }
        let consumed = decoder.input.into_inner();
        if consumed.source.limit() != 0
            || index
                .crc32_at_index(hit)
                .is_some_and(|crc| crc != consumed.crc)
        {
            return Err(invalid(
                "Git packed Blob CRC or exact compressed extent does not match",
            ));
        }
        return Ok(native);
    }
    Err(unavailable(
        "a checked directly stored packed Blob is unavailable; use --large-blob-budget explicitly",
    ))
}

struct PackCrc<R> {
    source: R,
    crc: u32,
}

impl<R: Read> Read for PackCrc<R> {
    fn read(&mut self, target: &mut [u8]) -> io::Result<usize> {
        let bytes = self.source.read(target)?;
        self.crc = gix::features::hash::crc32_update(self.crc, &target[..bytes]);
        Ok(bytes)
    }
}

struct LooseZlib<R> {
    input: R,
    inflater: gix::features::zlib::Decompress,
    ended: bool,
}

impl<R: io::BufRead> Read for LooseZlib<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        use gix::features::zlib::{FlushDecompress, Status};
        if output.is_empty() || self.ended {
            return Ok(0);
        }
        loop {
            let source = self.input.fill_buf()?;
            let flush = if source.is_empty() {
                FlushDecompress::Finish
            } else {
                FlushDecompress::None
            };
            let before_in = self.inflater.total_in();
            let before_out = self.inflater.total_out();
            let status = self
                .inflater
                .decompress(source, output, flush)
                .map_err(git_err)?;
            let used =
                usize::try_from(self.inflater.total_in() - before_in).map_err(io::Error::other)?;
            let produced = usize::try_from(self.inflater.total_out() - before_out)
                .map_err(io::Error::other)?;
            self.input.consume(used);
            if status == Status::StreamEnd {
                if !self.input.fill_buf()?.is_empty() {
                    return Err(invalid("loose Git Blob contains trailing compressed bytes"));
                }
                self.ended = true;
                return Ok(produced);
            }
            if produced != 0 {
                return Ok(produced);
            }
            if used == 0 {
                return Err(invalid(
                    "loose Git Blob is truncated or cannot make decoded progress",
                ));
            }
        }
    }
}

pub(super) fn verify_blob(source: &gix::Repository, id: GitId, length: u64) -> io::Result<()> {
    let header = source.find_header(id).map_err(git_err)?;
    if header.kind() != GitKind::Blob || header.size() != length {
        return Err(invalid("installed large Git Blob header differs"));
    }
    with_git_blob(source, id, length, |mut stream| {
        if io::copy(&mut stream, &mut io::sink())? != length {
            return Err(invalid("installed large Git Blob length differs"));
        }
        Ok(())
    })
}

fn with_git_blob<T>(
    source: &gix::Repository,
    id: GitId,
    length: u64,
    consume: impl FnOnce(BodyReader<'_, GitSeal>) -> io::Result<T>,
) -> io::Result<T> {
    let mut command = local_git(&absolute_git_executable()?, source.git_dir());
    command
        .args(["cat-file", "blob"])
        .arg(id.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("large Git Blob streaming requires a working local git executable: {error}"),
        )
    })?;
    let output = child
        .stdout
        .take()
        .expect("stdout was configured as a pipe");
    let mut body = GitBody { child, output };
    let mut hash = gix::hash::hasher(source.object_hash());
    hash.update(&objs::encode::loose_header(GitKind::Blob, length));
    let streaming = BodyReader {
        source: &mut body.output,
        left: length,
        check: Some(GitSeal { hash, expected: id }),
        ended: false,
    };
    let result = consume(streaming);
    if result
        .as_ref()
        .is_err_and(|error| error.kind() != io::ErrorKind::UnexpectedEof)
    {
        // The reader may still be running on integrity or storage failures.
        // The Drop guard stops it without waiting for an undrained pipe.
        return result;
    }
    let status = body.child.wait()?;
    if !status.success() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("local Git could not stream the exact selected Blob ({status})"),
        ));
    }
    result
}

pub(super) fn export_blob(
    destination: &gix::Repository,
    source: &Repository,
    id: ObjectId,
    length: u64,
) -> io::Result<GitId> {
    use objs::Write as _;
    source.pool().feed_provisional_blob(id, |actual, source| {
        if actual != length {
            return Err(invalid("native Blob size changed during Git export"));
        }
        let mut reader = BodyReader {
            source,
            left: actual,
            ended: false,
            check: Some(NativeSeal {
                hash: crate::object::blob_hasher(actual),
                expected: id,
            }),
        };
        let written = destination
            .objects
            .write_stream(GitKind::Blob, actual, &mut reader)
            .map_err(git_err)?;
        if !reader.ended {
            return Err(invalid(
                "Git writer did not consume the complete verified Blob",
            ));
        }
        Ok(written)
    })
}

trait Seal: Sized {
    fn update(&mut self, bytes: &[u8]);
    fn matches(self) -> io::Result<bool>;
}
struct GitSeal {
    hash: gix::hash::Hasher,
    expected: GitId,
}
impl Seal for GitSeal {
    fn update(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
    }
    fn matches(self) -> io::Result<bool> {
        Ok(self.hash.try_finalize().map_err(git_err)? == self.expected)
    }
}
struct NativeSeal {
    hash: blake3::Hasher,
    expected: ObjectId,
}
impl Seal for NativeSeal {
    fn update(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
    }
    fn matches(self) -> io::Result<bool> {
        Ok(ObjectId(*self.hash.finalize().as_bytes()) == self.expected)
    }
}

struct BodyReader<'a, S> {
    source: &'a mut dyn Read,
    left: u64,
    check: Option<S>,
    ended: bool,
}
impl<S: Seal> Read for BodyReader<'_, S> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() || self.ended {
            return Ok(0);
        }
        if self.left == 0 {
            if self.source.read(&mut [0])? != 0 {
                return Err(invalid("streamed Blob has trailing bytes"));
            }
            let seal = self
                .check
                .take()
                .ok_or_else(|| invalid("streamed Blob seal was already consumed"))?;
            if !seal.matches()? {
                return Err(invalid("streamed Blob does not match its exact object ID"));
            }
            self.ended = true;
            return Ok(0);
        }
        let wanted = self.left.min(output.len() as u64) as usize;
        let n = self.source.read(&mut output[..wanted])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated streamed Blob",
            ));
        }
        self.left -= n as u64;
        self.check
            .as_mut()
            .expect("initial Blob seal")
            .update(&output[..n]);
        Ok(n)
    }
}
