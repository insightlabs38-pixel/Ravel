//! Optional immutable, raw Blob packs. A pack never replaces or retires loose data.
use crate::{
    format::Kind,
    object::{ObjectId, blob_hasher},
    pool::LoosePool,
    repository::Repository,
    selector::Revision,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;

const MAGIC: &[u8; 8] = b"RVPK\0\x01\0\0";
const PREFIX: u64 = 12;
const ROW: u64 = 40;
const MAX_ROWS: usize = 1_000_000;
const MAX_BYTES: u64 = 16 << 30;
const MAX_DONORS: usize = 16;

#[derive(Debug, Serialize)]
pub struct PackRecovery {
    pub commit: String,
    pub checked_blobs: usize,
    pub needed_blobs: usize,
    pub installed_blobs: usize,
    pub donor_bytes: u64,
    pub dry_run: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Entry {
    id: ObjectId,
    offset: u64,
}

/// An explicitly opened physical pack. Lookup verifies the selected Blob's logical identity.
pub struct BlobPack {
    file: BufReader<File>,
    entries: Vec<Entry>,
    data_end: u64,
}

impl BlobPack {
    /// Pack the distinct Blob closure of an exact commit, without collecting or changing refs.
    pub fn write_revision(
        repo: &Repository,
        source: &Revision,
        destination: &Path,
    ) -> io::Result<(ObjectId, usize)> {
        let commit = repo.inspect_revision(source)?.id;
        let blobs: Vec<_> = crate::bundle::closure_many(repo, &[commit])?
            .into_iter()
            .filter_map(|(id, kind)| (kind == Kind::Blob).then_some(id))
            .collect();
        let count = blobs.len();
        Self::write(repo.pool(), blobs, destination)?;
        Ok((commit, count))
    }

    /// Publish one sorted, restartable pack without overwriting anything. All loose inputs
    /// remain unchanged, even if the process stops before publication.
    pub fn write(pool: &LoosePool, mut ids: Vec<ObjectId>, destination: &Path) -> io::Result<()> {
        if ids.len() > MAX_ROWS {
            return invalid("too many Blob pack records");
        }
        ids.sort_unstable();
        ids.dedup();
        let directory = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = NamedTempFile::new_in(directory)?;
        {
            let mut writer = BufWriter::new(temp.as_file_mut());
            writer.write_all(MAGIC)?;
            writer.write_all(&(ids.len() as u32).to_le_bytes())?;
            let mut next = PREFIX;
            let mut entries = Vec::with_capacity(ids.len());
            for id in ids {
                let len = pool.blob_length(id)?;
                entries.push(Entry { id, offset: next });
                next = record_end(next, len)?;
                writer.write_all(&id.0)?;
                writer.write_all(&len.to_le_bytes())?;
                let mut output = BlobOutput {
                    writer: &mut writer,
                    remaining: len,
                };
                pool.copy_blob(id, &mut output)?;
                if output.remaining != 0 {
                    return invalid("loose Blob length changed during packing");
                }
            }
            let mut index_digest = index_hasher();
            for entry in entries {
                let mut row = [0; ROW as usize];
                row[..32].copy_from_slice(&entry.id.0);
                row[32..].copy_from_slice(&entry.offset.to_le_bytes());
                index_digest.update(&row);
                writer.write_all(&row)?;
            }
            writer.write_all(index_digest.finalize().as_bytes())?;
            writer.write_all(&next.to_le_bytes())?;
            writer.flush()?;
        }
        temp.as_file().sync_all()?;
        Self::open(temp.path())?.verify_all()?;
        temp.persist_noclobber(destination)
            .map_err(|err| err.error)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_limit(path, MAX_ROWS)
    }

    fn open_limit(path: &Path, limit: usize) -> io::Result<Self> {
        let mut file = BufReader::new(open_pack_file(path)?);
        let count = read_header(&mut file, limit)?;
        let length = file.get_ref().metadata()?.len();
        let footer_len = count as u64 * ROW + 40;
        let Some(data_end) = length
            .checked_sub(footer_len)
            .filter(|n| (PREFIX..=MAX_BYTES).contains(n))
        else {
            return invalid("invalid Blob pack length");
        };
        file.seek(SeekFrom::Start(data_end))?;
        let mut index_digest = index_hasher();
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let row = read::<{ ROW as usize }>(&mut file)?;
            index_digest.update(&row);
            let id = ObjectId(row[..32].try_into().unwrap());
            let offset = u64::from_le_bytes(row[32..].try_into().unwrap());
            let sane = match entries.last() {
                Some(old) => {
                    let old: &Entry = old;
                    old.id < id && offset >= old.offset + ROW
                }
                None => offset == PREFIX,
            };
            if !sane || record_end(offset, 0)? > data_end {
                return invalid("invalid Blob pack index row");
            }
            entries.push(Entry { id, offset });
        }
        if (entries.is_empty() && data_end != PREFIX)
            || read::<32>(&mut file)? != *index_digest.finalize().as_bytes()
            || u64::from_le_bytes(read(&mut file)?) != data_end
        {
            return invalid("invalid Blob pack footer");
        }
        Ok(Self {
            file,
            entries,
            data_end,
        })
    }

    /// Reconstruct an index in memory when the footer is missing or corrupt. No payload
    /// is accepted without checking the full logical Blob hash and strictly ordered IDs.
    pub fn recover_index(path: &Path) -> io::Result<Self> {
        Self::recover_index_limit(path, MAX_ROWS)
    }

    fn recover_index_limit(path: &Path, limit: usize) -> io::Result<Self> {
        let mut file = BufReader::new(open_pack_file(path)?);
        let count = read_header(&mut file, limit)?;
        if file.get_ref().metadata()?.len() < PREFIX + count as u64 * ROW {
            return invalid("Blob pack records are truncated");
        }
        let mut entries = Vec::<Entry>::with_capacity(count);
        let mut offset = PREFIX;
        for _ in 0..count {
            let id = ObjectId(read(&mut file)?);
            if entries.last().is_some_and(|previous| previous.id >= id) {
                return invalid("unordered Blob pack record headers");
            }
            let len = u64::from_le_bytes(read(&mut file)?);
            let end = record_end(offset, len)?;
            copy_checked(&mut file, id, len, &mut io::sink())?;
            entries.push(Entry { id, offset });
            offset = end;
        }
        Ok(Self {
            file,
            entries,
            data_end: offset,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Output bytes are provisional until the identity check succeeds.
    pub fn copy_blob(&mut self, id: ObjectId, mut output: impl Write) -> io::Result<()> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "Blob is absent from pack"))?;
        self.read_entry(index, &mut output)
    }

    pub fn verify_all(&mut self) -> io::Result<()> {
        for index in 0..self.entries.len() {
            self.read_entry(index, &mut io::sink())?;
        }
        Ok(())
    }

    /// Verify the complete pack first, then restore only its exact Blobs.
    /// This never writes refs, indexes, or metadata objects.
    pub fn hydrate(&mut self, pool: &LoosePool) -> io::Result<usize> {
        self.verify_all()?;
        for index in 0..self.entries.len() {
            let (id, len) = self.open_entry(index)?;
            pool.put_blob_expected((&mut self.file).take(len), len, id)?;
        }
        Ok(self.entries.len())
    }

    /// Recover only absent Blobs reachable from one exact commit. Each selected
    /// donor is verified before any writes; corrupted local files are never replaced.
    pub fn recover_revision(
        repo: &Repository,
        source: &Revision,
        paths: &[impl AsRef<Path>],
        rebuild_index: bool,
        dry_run: bool,
    ) -> io::Result<PackRecovery> {
        if !(1..=MAX_DONORS).contains(&paths.len()) {
            return invalid("Blob recovery requires 1–16 donor packs");
        }
        let commit = repo.inspect_revision(source)?.id;
        let mut missing = BTreeSet::new();
        let verified = crate::verify::walk_with_blob_check(
            repo,
            vec![(Kind::Commit, commit)],
            |_, _| Ok(()),
            |id| match repo.pool().verify_blob(id) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    missing.insert(id);
                    Ok(())
                }
                Err(error) => Err(error),
            },
        )?;
        let needed_blobs = missing.len();
        let mut donor_count = 0;
        let mut donor_bytes = 0u64;
        let mut plan = Vec::new();
        // The first named pack containing a needed ID is authoritative for
        // this recovery. Do not silently hide corrupt selected donor bytes.
        for path in paths {
            if missing.is_empty() {
                break;
            }
            let mut pack = if rebuild_index {
                Self::recover_index_limit(path.as_ref(), MAX_ROWS - donor_count)?
            } else {
                Self::open_limit(path.as_ref(), MAX_ROWS - donor_count)?
            };
            donor_count += pack.len();
            let selected: Vec<_> = if missing.len() < pack.len() {
                missing
                    .iter()
                    .filter_map(|id| pack.entries.binary_search_by_key(id, |entry| entry.id).ok())
                    .collect()
            } else {
                pack.entries
                    .iter()
                    .enumerate()
                    .filter_map(|(n, entry)| missing.contains(&entry.id).then_some(n))
                    .collect()
            };
            for &index in &selected {
                let (id, len) = pack.open_entry(index)?;
                donor_bytes = donor_bytes
                    .checked_add(len)
                    .filter(|n| *n <= MAX_BYTES)
                    .ok_or_else(|| {
                        io::Error::other("selected Blob recovery payload exceeds 16 GiB")
                    })?;
                copy_checked(&mut pack.file, id, len, &mut io::sink())?;
                if !missing.remove(&id) {
                    return invalid("Blob recovery plan selected one object more than once");
                }
            }
            if !selected.is_empty() {
                plan.push((pack, selected));
            }
        }
        if !missing.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "donor packs cannot recover {} Blob(s); first missing {}; no objects installed",
                    missing.len(),
                    missing.first().unwrap()
                ),
            ));
        }
        if !dry_run {
            for (mut pack, selected) in plan {
                for index in selected {
                    let (id, len) = pack.open_entry(index)?;
                    repo.pool()
                        .put_blob_expected((&mut pack.file).take(len), len, id)?;
                    #[cfg(test)]
                    if std::env::var_os("RAVEL_TEST_PACK_RECOVER_CUT").is_some() {
                        std::process::exit(90);
                    }
                }
            }
        }
        Ok(PackRecovery {
            commit: commit.to_string(),
            checked_blobs: verified.blobs,
            needed_blobs,
            installed_blobs: if dry_run { 0 } else { needed_blobs },
            donor_bytes,
            dry_run,
        })
    }

    fn read_entry(&mut self, index: usize, output: &mut impl Write) -> io::Result<()> {
        let (id, len) = self.open_entry(index)?;
        copy_checked(&mut self.file, id, len, output)
    }

    fn open_entry(&mut self, index: usize) -> io::Result<(ObjectId, u64)> {
        let entry = self.entries[index];
        let boundary = self
            .entries
            .get(index + 1)
            .map_or(self.data_end, |next| next.offset);
        self.file.seek(SeekFrom::Start(entry.offset))?;
        let id = ObjectId(read(&mut self.file)?);
        let len = u64::from_le_bytes(read(&mut self.file)?);
        if id != entry.id || record_end(entry.offset, len)? != boundary {
            return invalid("Blob pack header does not match its index");
        }
        Ok((id, len))
    }
}

struct BlobOutput<'a, W> {
    writer: &'a mut W,
    remaining: u64,
}

impl<W: Write> Write for BlobOutput<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return invalid("loose Blob length changed during packing");
        }
        let n = self.writer.write(bytes)?;
        self.remaining -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

fn read<const N: usize>(file: &mut impl Read) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn open_pack_file(path: &Path) -> io::Result<File> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = Dir::open_ambient_dir(parent, ambient_authority())?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing Blob pack filename"))?;
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = dir.open_with(name, &opts)?.into_std();
    if !file.metadata()?.is_file() {
        return invalid("Blob pack is not a regular file");
    }
    Ok(file)
}

fn read_header(file: &mut impl Read, limit: usize) -> io::Result<usize> {
    if read::<8>(file)? != *MAGIC {
        return invalid("unsupported Blob pack format");
    }
    let count = u32::from_le_bytes(read(file)?) as usize;
    if count > limit {
        return invalid("Blob pack index exceeds its remaining record budget");
    }
    Ok(count)
}

fn copy_checked(
    input: &mut impl Read,
    id: ObjectId,
    mut len: u64,
    output: &mut impl Write,
) -> io::Result<()> {
    let mut h = blob_hasher(len);
    let mut buf = [0; 16 << 10];
    while len > 0 {
        let n = len.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n])?;
        h.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        len -= n as u64;
    }
    if h.finalize().as_bytes() != &id.0 {
        return invalid("Blob pack payload does not match its logical identity");
    }
    Ok(())
}

fn record_end(offset: u64, len: u64) -> io::Result<u64> {
    offset
        .checked_add(ROW)
        .and_then(|n| n.checked_add(len))
        .filter(|n| *n <= MAX_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Blob pack exceeds data bound"))
}

fn index_hasher() -> blake3::Hasher {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0BLOB-PACK-INDEX\0v1\0");
    h
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}

#[cfg(test)]
mod repair_cut_tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, process::Command};

    #[test]
    fn repair_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_PACK_RECOVER_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let repo = Repository::open(root).unwrap();
        let _ = BlobPack::recover_revision(
            &repo,
            &Revision::Current,
            &[root.join("donor.pack")],
            false,
            false,
        );
        panic!("Blob recovery process cut did not run");
    }

    #[test]
    fn packed_blob_cut_keeps_only_verified_progress_then_retries() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let repo = Repository::initialize(root).unwrap();
        let blobs = [b"alpha".as_slice(), b"omega".as_slice()];
        let ids = blobs.map(crate::object::blob_id);
        for (name, bytes) in [("a", blobs[0]), ("z", blobs[1])] {
            fs::write(root.join(name), bytes).unwrap();
        }
        repo.stage_files(vec!["a".parse().unwrap(), "z".parse().unwrap()])
            .unwrap();
        let main = "main".parse().unwrap();
        let tip = repo
            .commit_staged(
                &main,
                Identity {
                    name: b"cut".to_vec(),
                    email: b"cut@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"pack cut".to_vec(),
            )
            .unwrap();
        let pack = root.join("donor.pack");
        BlobPack::write(repo.pool(), ids.to_vec(), &pack).unwrap();
        for id in ids {
            let hex = id.to_string();
            let source = root
                .join(".ravel/pool/objects")
                .join(&hex[..2])
                .join(&hex[2..]);
            fs::rename(source, root.join(format!("{id}.away"))).unwrap();
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "blob_pack::repair_cut_tests::repair_child"])
            .env("RAVEL_TEST_PACK_RECOVER_ROOT", root)
            .env("RAVEL_TEST_PACK_RECOVER_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(90), "{child:?}");
        let reopened = Repository::open(root).unwrap();
        assert_eq!(reopened.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(
            ids.iter()
                .filter(|&&id| reopened.pool().verify_blob(id).is_ok())
                .count(),
            1
        );
        let retry =
            BlobPack::recover_revision(&reopened, &Revision::Current, &[pack], false, false)
                .unwrap();
        assert_eq!(retry.installed_blobs, 1);
        reopened.verify(true).unwrap();
    }
}
