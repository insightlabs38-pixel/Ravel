use crate::{
    format::{Kind, MetadataObject, payload_id},
    object::{BLOB_KIND, ObjectId, blob_hasher, blob_id},
};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const HEADER: usize = 24;
const PHYSICAL_VERSION: u16 = 1;
const MAX_BLOB: u64 = 1 << 40;
const SMALL_BLOB: usize = 4096;
const MAX_METADATA: u64 = 64 << 20;
const RAW: u8 = 0;
const ZSTD: u8 = 1;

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

    pub(crate) fn open_existing(root: &Path) -> io::Result<Self> {
        let objects = root.join("objects");
        if !fs::symlink_metadata(&objects)?.is_dir() {
            return invalid("pool objects path is not an ordinary directory");
        }
        Ok(Self { objects })
    }

    /// Stream a raw Blob, verify the bytes written, and publish without replacing.
    pub fn put_blob(&self, source: impl Read, len: u64) -> io::Result<ObjectId> {
        self.put_blob_with_id(source, len, None)
    }

    pub(crate) fn put_blob_expected(
        &self,
        source: impl Read,
        len: u64,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.put_blob_with_id(source, len, Some(expected))
    }

    fn put_blob_with_id(
        &self,
        mut source: impl Read,
        len: u64,
        expected: Option<ObjectId>,
    ) -> io::Result<ObjectId> {
        limit(len)?;
        if len <= SMALL_BLOB as u64 {
            return self.put_small_blob(&mut source, len as usize, expected);
        }
        let mut staging = NamedTempFile::new_in(&self.objects)?;
        staging.write_all(&header(BLOB_KIND, RAW, len, len))?;
        let id = copy_hashed(&mut source, staging.as_file_mut(), len)?;
        require_identity(expected, id)?;
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        verify_blob_bytes(staging.as_file_mut(), id, None, &mut io::sink())?;
        self.publish(staging, id, Kind::Blob)?;
        Ok(id)
    }

    fn put_small_blob(
        &self,
        source: &mut impl Read,
        len: usize,
        expected: Option<ObjectId>,
    ) -> io::Result<ObjectId> {
        let mut buffer = [0; SMALL_BLOB];
        let data = &mut buffer[..len];
        source.read_exact(data)?;
        require_eof(source)?;
        let id = blob_id(data);
        require_identity(expected, id)?;
        let (shard, path) = self.location(id);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if !meta.is_file() || !fs::symlink_metadata(&shard)?.is_dir() {
                    return invalid("object location is not an ordinary directory and file");
                }
                verify_blob_bytes(&mut File::open(&path)?, id, None, &mut io::sink())?;
                // A cooperating writer may have linked the verified file
                // but not yet synced its shard. Preserve the durable return
                // contract before letting this caller publish a reference.
                sync_dir(&shard)?;
                return Ok(id);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let len = len as u64;
        let mut staging = NamedTempFile::new_in(&self.objects)?;
        staging.write_all(&header(BLOB_KIND, RAW, len, len))?;
        staging.write_all(data)?;
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        verify_blob_bytes(staging.as_file_mut(), id, None, &mut io::sink())?;
        self.publish_at(staging, id, Kind::Blob, &shard, &path)?;
        Ok(id)
    }

    /// Save a canonically encoded object, choosing Zstd only when it is smaller.
    pub fn put_metadata(&self, object: &MetadataObject) -> io::Result<ObjectId> {
        self.put_metadata_with_id(object, None)
    }

    pub(crate) fn put_metadata_expected(
        &self,
        object: &MetadataObject,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.put_metadata_with_id(object, Some(expected))
    }

    fn put_metadata_with_id(
        &self,
        object: &MetadataObject,
        expected: Option<ObjectId>,
    ) -> io::Result<ObjectId> {
        let payload = object.canonical().map_err(format_error)?;
        let kind = object.kind();
        let id = payload_id(kind, &payload);
        require_identity(expected, id)?;
        let compressed = if payload.len() >= 256 {
            Some(zstd::bulk::compress(&payload, 3)?)
        } else {
            None
        };
        let (codec, stored) = match compressed.as_deref() {
            Some(encoded) if encoded.len() < payload.len() => (ZSTD, encoded),
            _ => (RAW, payload.as_slice()),
        };
        let mut staging = NamedTempFile::new_in(&self.objects)?;
        staging.write_all(&header(
            kind as u8,
            codec,
            payload.len() as u64,
            stored.len() as u64,
        ))?;
        staging.write_all(stored)?;
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        read_metadata(staging.as_file_mut(), id, kind)?;
        self.publish(staging, id, kind)?;
        Ok(id)
    }

    pub fn get_metadata(&self, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
        read_metadata(&mut self.open_object(id)?, id, kind)
    }

    pub(crate) fn get_tag_or_commit(&self, id: ObjectId) -> io::Result<MetadataObject> {
        let mut file = self.open_object(id)?;
        let mut prefix = [0; 7];
        file.read_exact(&mut prefix)?;
        let kind = match Kind::try_from(prefix[6]).map_err(format_error)? {
            kind @ (Kind::Commit | Kind::Tag) => kind,
            _ => return invalid("tag ref does not name a Commit or Tag"),
        };
        file.rewind()?;
        read_metadata(&mut file, id, kind)
    }

    pub(crate) fn blob_envelope(&self, id: ObjectId) -> io::Result<()> {
        self.blob_length(id).map(|_| ())
    }

    pub(crate) fn blob_length(&self, id: ObjectId) -> io::Result<u64> {
        envelope(&mut self.open_object(id)?, Kind::Blob, MAX_BLOB).map(|(_, length, _)| length)
    }

    pub fn verify_blob(&self, id: ObjectId) -> io::Result<()> {
        self.copy_blob(id, io::sink())
    }

    /// Bytes written to dst are provisional until this returns successfully.
    /// A workspace caller should use a staging file, not a visible destination.
    pub fn copy_blob(&self, id: ObjectId, mut dst: impl Write) -> io::Result<()> {
        verify_blob_bytes(&mut self.open_object(id)?, id, None, &mut dst)
    }

    pub(crate) fn copy_blob_sized(
        &self,
        id: ObjectId,
        len: u64,
        mut dst: impl Write,
    ) -> io::Result<()> {
        verify_blob_bytes(&mut self.open_object(id)?, id, Some(len), &mut dst)
    }

    fn publish(&self, staging: NamedTempFile, id: ObjectId, kind: Kind) -> io::Result<()> {
        let (shard, path) = self.location(id);
        self.publish_at(staging, id, kind, &shard, &path)
    }

    fn publish_at(
        &self,
        staging: NamedTempFile,
        id: ObjectId,
        kind: Kind,
        shard: &Path,
        path: &Path,
    ) -> io::Result<()> {
        ensure_directory(shard)?;
        sync_dir(&self.objects)?;
        match staging.persist_noclobber(path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                if kind == Kind::Blob {
                    self.verify_blob(id)?;
                } else {
                    self.get_metadata(id, kind)?;
                }
            }
            Err(e) => return Err(e.error),
        }
        sync_dir(shard)
    }

    fn open_object(&self, id: ObjectId) -> io::Result<File> {
        let (shard, path) = self.location(id);
        if !fs::symlink_metadata(shard)?.is_dir() || !fs::symlink_metadata(&path)?.is_file() {
            return invalid("object location is not an ordinary directory and file");
        }
        File::open(path)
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

fn header(kind: u8, codec: u8, decoded: u64, stored: u64) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..4].copy_from_slice(b"RVOB");
    bytes[4..6].copy_from_slice(&PHYSICAL_VERSION.to_le_bytes());
    bytes[6] = kind;
    bytes[7] = codec;
    bytes[8..16].copy_from_slice(&decoded.to_le_bytes());
    bytes[16..24].copy_from_slice(&stored.to_le_bytes());
    bytes
}

fn limit(size: u64) -> io::Result<()> {
    if size > MAX_BLOB {
        return invalid("blob exceeds the physical v1 reader limit");
    }
    Ok(())
}

fn envelope(file: &mut File, kind: Kind, limit: u64) -> io::Result<(u8, u64, u64)> {
    let mut raw = [0; HEADER];
    file.read_exact(&mut raw)?;
    let mut decoded = [0; 8];
    let mut stored = [0; 8];
    decoded.copy_from_slice(&raw[8..16]);
    stored.copy_from_slice(&raw[16..24]);
    let (decoded, stored) = (u64::from_le_bytes(decoded), u64::from_le_bytes(stored));
    let codec = raw[7];
    if raw != header(kind as u8, codec, decoded, stored) || decoded > limit || stored > limit {
        return invalid("unsupported or oversized loose object envelope");
    }
    match codec {
        RAW if stored == decoded => (),
        ZSTD if kind != Kind::Blob && stored < decoded => (),
        _ => return invalid("unsupported or inconsistent loose object codec"),
    }
    if file.metadata()?.len() != stored + HEADER as u64 {
        return invalid("object envelope length does not match its file");
    }
    Ok((codec, decoded, stored))
}

fn verify_blob_bytes(
    file: &mut File,
    expected: ObjectId,
    length: Option<u64>,
    dst: &mut impl Write,
) -> io::Result<()> {
    let (_, decoded, _) = envelope(file, Kind::Blob, MAX_BLOB)?;
    if length.is_some_and(|want| want != decoded) {
        return invalid("Blob length does not match its declared size");
    }
    if copy_hashed(file, dst, decoded)? != expected {
        return invalid("blob bytes do not match their object identity");
    }
    Ok(())
}

fn read_metadata(file: &mut File, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
    if kind == Kind::Blob {
        return invalid("use the streaming Blob reader for blob content");
    }
    let (codec, decoded, stored) = envelope(file, kind, MAX_METADATA)?;
    let data = crate::io::read_bounded(file, stored)?;
    if data.len() as u64 != stored {
        return invalid("truncated stored object");
    }
    let payload = if codec == ZSTD {
        let frame = zstd::zstd_safe::find_frame_compressed_size(&data)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Zstd frame"))?;
        if frame != data.len() {
            return invalid("trailing Zstd data");
        }
        let mut decoder = zstd::bulk::Decompressor::new()?;
        decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(26))?;
        decoder.decompress(&data, decoded as usize)?
    } else {
        data
    };
    if payload.len() as u64 != decoded || payload_id(kind, &payload) != id {
        return invalid("metadata bytes do not match their object identity");
    }
    MetadataObject::decode(kind, &payload).map_err(format_error)
}

fn format_error(error: crate::format::FormatError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

pub(crate) fn copy_hashed(
    source: &mut impl Read,
    dst: &mut impl Write,
    size: u64,
) -> io::Result<ObjectId> {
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
    require_eof(source)?;
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

fn require_eof(source: &mut impl Read) -> io::Result<()> {
    let mut byte = [0];
    loop {
        match source.read(&mut byte) {
            Ok(0) => return Ok(()),
            Ok(_) => return invalid("blob input contains undeclared trailing bytes"),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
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

fn require_identity(expected: Option<ObjectId>, actual: ObjectId) -> io::Result<()> {
    if expected.is_some_and(|id| id != actual) {
        return invalid("object bytes do not match the declared identity");
    }
    Ok(())
}

#[cfg(test)]
mod expected_publication_tests {
    use super::*;

    #[test]
    fn expected_copy_length_refuses_before_writing_and_preserves_valid_bytes() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("objects")).unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let data = b"exact-sized input";
        let id = pool.put_blob(data.as_slice(), data.len() as u64).unwrap();
        let mut captured = Vec::new();
        assert!(
            pool.copy_blob_sized(id, data.len() as u64 - 1, &mut captured)
                .is_err()
        );
        assert!(captured.is_empty());
        pool.copy_blob_sized(id, data.len() as u64, &mut captured)
            .unwrap();
        assert_eq!(captured, data);
    }

    #[test]
    fn untrusted_declared_identity_never_publishes_alternate_objects() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("objects")).unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let incorrect = blob_id(b"different identity");
        for len in [64, 65_536] {
            let data = vec![0x31; len];
            let actual = blob_id(&data);
            assert!(
                pool.put_blob_expected(data.as_slice(), len as u64, incorrect)
                    .is_err()
            );
            assert!(!pool.location(actual).1.exists());
            assert_eq!(
                pool.put_blob_expected(data.as_slice(), len as u64, actual)
                    .unwrap(),
                actual
            );
            pool.verify_blob(actual).unwrap();
        }
        let tree = MetadataObject::Tree(vec![]);
        let true_id = payload_id(Kind::Tree, &tree.canonical().unwrap());
        assert!(pool.put_metadata_expected(&tree, incorrect).is_err());
        assert!(!pool.location(true_id).1.exists());
        assert_eq!(pool.put_metadata_expected(&tree, true_id).unwrap(), true_id);
        assert_eq!(pool.get_metadata(true_id, Kind::Tree).unwrap(), tree);
    }
}
