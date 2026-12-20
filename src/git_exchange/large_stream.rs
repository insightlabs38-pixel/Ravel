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
