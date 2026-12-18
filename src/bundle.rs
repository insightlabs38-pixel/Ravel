//! Exact single-revision native exchange. The envelope is bounded and checks
//! both stream integrity and every logical object before installing a ref.
use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-BUNDLE\x01";
const MAX_COUNT: usize = 1_000_000;
const MAX_BYTES: u64 = 2 << 30;
const MAX_METADATA: u64 = 64 << 20;

#[derive(Debug, Serialize)]
pub struct BundleReceipt {
    pub commit: String,
    pub source_repository: Uuid,
    pub objects: usize,
    pub payload_bytes: u64,
}

impl Repository {
    pub fn write_bundle(&self, revision: &Revision, into: &Path) -> io::Result<BundleReceipt> {
        let root = self.inspect_revision(revision)?.id;
        let objects = closure(self, root)?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut staging = tempfile::NamedTempFile::new_in(parent)?;
        let mut output = HashWriter::new(staging.as_file_mut());
        output.write_all(MAGIC)?;
        output.write_all(self.info().id.as_bytes())?;
        output.write_all(&root.0)?;
        output.write_all(&(objects.len() as u32).to_le_bytes())?;
        let mut total = 0u64;
        for (id, kind) in &objects {
            if *kind == Kind::Blob {
                let len = self.pool().blob_length(*id)?;
                add_budget(&mut total, len)?;
                record(&mut output, *id, *kind, len)?;
                self.pool().copy_blob(*id, &mut output)?;
            } else {
                let bytes = self
                    .pool()
                    .get_metadata(*id, *kind)?
                    .canonical()
                    .map_err(io::Error::other)?;
                let len = bytes.len() as u64;
                add_budget(&mut total, len)?;
                record(&mut output, *id, *kind, len)?;
                output.write_all(&bytes)?;
            }
        }
        let checksum = output.hash.finalize();
        staging.as_file_mut().write_all(checksum.as_bytes())?;
        staging.as_file().sync_all()?;
        staging.persist_noclobber(into).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(BundleReceipt {
            commit: root.to_string(),
            source_repository: self.info().id,
            objects: objects.len(),
            payload_bytes: total,
        })
    }
}

pub fn restore(input: &Path, into: &Path) -> io::Result<BundleReceipt> {
    if !fs::symlink_metadata(input)?.is_file() {
        return Err(invalid("bundle input must be an ordinary file"));
    }
    let mut reader = HashReader::new(File::open(input)?);
    let mut magic = vec![0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(invalid("unsupported native bundle version"));
    }
    let source = Uuid::from_bytes(read(&mut reader)?);
    if source.is_nil() {
        return Err(invalid("invalid bundle source identity"));
    }
    let root = ObjectId(read(&mut reader)?);
    let count = u32::from_le_bytes(read(&mut reader)?) as usize;
    if count == 0 || count > MAX_COUNT {
        return Err(invalid("bundle object count exceeds bounds"));
    }
    fs::create_dir(into)?;
    let repo = Repository::initialize(into)?;
    let mut last = None;
    let mut total = 0;
    for _ in 0..count {
        let id = ObjectId(read(&mut reader)?);
        let kind = Kind::try_from(read::<1>(&mut reader)?[0]).map_err(io::Error::other)?;
        let len = u64::from_le_bytes(read(&mut reader)?);
        if last.is_some_and(|before| id <= before) {
            return Err(invalid("bundle object order is not strictly canonical"));
        }
        last = Some(id);
        add_budget(&mut total, len)?;
        let stored = if kind == Kind::Blob {
            repo.pool().put_blob((&mut reader).take(len), len)?
        } else {
            if len > MAX_METADATA {
                return Err(invalid("bundle metadata exceeds decoded limit"));
            }
            let mut data = vec![0; len as usize];
            reader.read_exact(&mut data)?;
            let item = MetadataObject::decode(kind, &data).map_err(io::Error::other)?;
            if item.canonical().map_err(io::Error::other)? != data {
                return Err(invalid("bundle metadata is not canonical"));
            }
            repo.pool().put_metadata(&item)?
        };
        if stored != id {
            return Err(invalid(
                "bundle object bytes do not match the declared identity",
            ));
        }
    }
    let expected = reader.hash.finalize();
    let footer = read::<32>(&mut reader.source)?;
    let mut trailing = [0];
    if expected.as_bytes() != &footer || reader.source.read(&mut trailing)? != 0 {
        return Err(invalid("bundle checksum mismatch or trailing bytes"));
    }
    let found = crate::verify::walk(&repo, vec![(Kind::Commit, root)], true)?;
    if found.blobs + found.trees + found.commits + found.tags != count {
        return Err(invalid(
            "bundle contains objects outside the exact root closure",
        ));
    }
    if repo.compare_and_set_branch(&"main".parse().map_err(io::Error::other)?, None, root)?
        != crate::refs::RefUpdate::Applied
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "bundle destination ref already exists",
        ));
    }
    Ok(BundleReceipt {
        commit: root.to_string(),
        source_repository: source,
        objects: count,
        payload_bytes: total,
    })
}
fn closure(repo: &Repository, start: ObjectId) -> io::Result<BTreeMap<ObjectId, Kind>> {
    let mut seen = HashSet::new();
    let mut pending = vec![(start, Kind::Commit)];
    let mut values = BTreeMap::new();
    while let Some((id, kind)) = pending.pop() {
        if !seen.insert((id, kind)) {
            continue;
        }
        if seen.len() > MAX_COUNT || pending.len() > MAX_COUNT {
            return Err(invalid("bundle closure exceeds work limit"));
        }
        if values.insert(id, kind).is_some() {
            return Err(invalid("bundle contains inconsistent object kinds"));
        }
        if kind == Kind::Blob {
            continue;
        }
        let children: Vec<_> = match repo.pool().get_metadata(id, kind)? {
            MetadataObject::Commit(commit) => std::iter::once((commit.root, Kind::Tree))
                .chain(commit.parents.into_iter().map(|id| (id, Kind::Commit)))
                .collect(),
            MetadataObject::Tree(entries) => entries
                .into_iter()
                .map(|e| {
                    (
                        e.child,
                        if e.mode == Mode::Directory {
                            Kind::Tree
                        } else {
                            Kind::Blob
                        },
                    )
                })
                .collect(),
            MetadataObject::Tag(tag) => vec![(tag.target, tag.target_kind)],
        };
        if pending.len() + children.len() > MAX_COUNT {
            return Err(invalid("bundle reference queue exceeds work limit"));
        }
        pending.extend(children);
    }
    // Check tree depth and reachability using the same verification gate as refs.
    crate::verify::walk(repo, vec![(Kind::Commit, start)], false)?;
    Ok(values)
}
fn record(w: &mut impl Write, id: ObjectId, kind: Kind, len: u64) -> io::Result<()> {
    w.write_all(&id.0)?;
    w.write_all(&[kind as u8])?;
    w.write_all(&len.to_le_bytes())
}
fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn add_budget(total: &mut u64, bytes: u64) -> io::Result<()> {
    *total = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("bundle byte count overflow"))?;
    if *total > MAX_BYTES {
        return Err(invalid("bundle payload exceeds 2 GiB budget"));
    }
    Ok(())
}
struct HashWriter<W> {
    target: W,
    hash: blake3::Hasher,
}
impl<W> HashWriter<W> {
    fn new(target: W) -> Self {
        Self {
            target,
            hash: blake3::Hasher::new(),
        }
    }
}
impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.target.write(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.target.flush()
    }
}
struct HashReader<R> {
    source: R,
    hash: blake3::Hasher,
}
impl<R> HashReader<R> {
    fn new(source: R) -> Self {
        Self {
            source,
            hash: blake3::Hasher::new(),
        }
    }
}
impl<R: Read> Read for HashReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
