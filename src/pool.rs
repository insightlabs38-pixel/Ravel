use crate::object::{BLOB_KIND, ObjectId, blob_hasher};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const HEADER: usize = 24;
const PHYSICAL_VERSION: u16 = 1;
const MAX_BLOB: u64 = 1 << 40;

/// An independently located, trusted local loose-object directory.
/// No mutation of a published object and no destructive collection are provided.
pub struct LoosePool {
    objects: PathBuf,
}

impl LoosePool {
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        let objects = root.join("objects");
        ensure_directory(&objects)?;
        sync_dir(&root)?;
        Ok(Self { objects })
    }

    /// Stream a raw Blob, verify the bytes written, and publish without replacing.
    pub fn put_blob(&self, mut source: impl Read, len: u64) -> io::Result<ObjectId> {
        limit(len)?;
        let mut staging = NamedTempFile::new_in(&self.objects)?;
        staging.write_all(&header(len))?;
        let id = transfer(&mut source, staging.as_file_mut(), len)?;
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        verify(staging.as_file_mut(), id)?;
        let (shard, path) = self.location(id);
        ensure_directory(&shard)?;
        sync_dir(&self.objects)?;
        match staging.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                self.verify_blob(id)?;
            }
            Err(e) => return Err(e.error),
        }
        sync_dir(&shard)?;
        Ok(id)
    }

    /// Verify a published raw blob without buffering its content.
    pub fn verify_blob(&self, id: ObjectId) -> io::Result<()> {
        let (shard, path) = self.location(id);
        if !fs::symlink_metadata(shard)?.is_dir() || !fs::symlink_metadata(&path)?.is_file() {
            return invalid("object location is not an ordinary directory and file");
        }
        verify(&mut File::open(path)?, id)
    }

    fn location(&self, id: ObjectId) -> (PathBuf, PathBuf) {
        let hex = id.to_string();
        let shard = self.objects.join(&hex[..2]);
        let location = shard.join(&hex[2..]);
        (shard, location)
    }
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path)?.is_dir() {
                Ok(())
            } else {
                invalid("pool path is not an ordinary directory")
            }
        }
        Err(e) => Err(e),
    }
}

fn header(size: u64) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..4].copy_from_slice(b"RVOB");
    bytes[4..6].copy_from_slice(&PHYSICAL_VERSION.to_le_bytes());
    bytes[6] = BLOB_KIND;
    bytes[8..16].copy_from_slice(&size.to_le_bytes());
    bytes[16..24].copy_from_slice(&size.to_le_bytes());
    bytes
}

fn limit(size: u64) -> io::Result<()> {
    if size > MAX_BLOB {
        return invalid("blob exceeds the physical v1 reader limit");
    }
    Ok(())
}

fn verify(file: &mut File, expected: ObjectId) -> io::Result<()> {
    let mut raw = [0; HEADER];
    file.read_exact(&mut raw)?;
    let mut len = [0; 8];
    len.copy_from_slice(&raw[8..16]);
    let len = u64::from_le_bytes(len);
    if raw != header(len) {
        return invalid("unsupported or inconsistent raw blob envelope");
    }
    if limit(len).is_err() || file.metadata()?.len() != len + HEADER as u64 {
        return invalid("blob envelope length does not match its file");
    }
    if transfer(file, &mut io::sink(), len)? != expected {
        return invalid("blob bytes do not match their object identity");
    }
    Ok(())
}

fn transfer(source: &mut impl Read, dst: &mut impl Write, size: u64) -> io::Result<ObjectId> {
    let mut hash = blob_hasher(size);
    let mut buffer = [0; 64 * 1024];
    let mut left = size;
    while left != 0 {
        let take = left.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..take])?;
        hash.update(&buffer[..take]);
        dst.write_all(&buffer[..take])?;
        left -= take as u64;
    }
    loop {
        match source.read(&mut buffer[..1]) {
            Ok(0) => break,
            Ok(_) => return invalid("blob input contains undeclared trailing bytes"),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
