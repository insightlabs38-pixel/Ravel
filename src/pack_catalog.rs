//! An explicit immutable Blob catalog. Packs are installed before index publication.
use crate::{
    blob_pack::{BlobPack, open_pack_file},
    object::ObjectId,
    repository::{database, sql_error},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const DEFINITIONS: &str = "
CREATE TABLE IF NOT EXISTS packs(
    seq INTEGER PRIMARY KEY,
    identity BLOB NOT NULL UNIQUE CHECK(length(identity)=32),
    bytes INTEGER NOT NULL CHECK(bytes>0),
    entries INTEGER NOT NULL CHECK(entries BETWEEN 1 AND 1000000)
) STRICT;
CREATE TABLE IF NOT EXISTS packed_blobs(
    blob BLOB PRIMARY KEY CHECK(length(blob)=32),
    pack INTEGER NOT NULL REFERENCES packs(seq)
) WITHOUT ROWID, STRICT;
PRAGMA user_version=1;
";
const MAX_FILES: usize = 4;
const MAX_CACHED_ROWS: usize = 1_000_000;
// Bounded even for untrusted input/nonregular sources. The reader separately
// enforces its frame, decoded length, record and data-end limits.
const MAX_PHYSICAL_PACK: u64 = (16 << 30) + 41_000_000;

#[derive(Debug, Serialize)]
pub struct Attachment {
    pub pack: String,
    pub bytes: u64,
    pub entries: usize,
    pub newly_registered: usize,
    pub new_pack: bool,
}

type Reader = Arc<Mutex<BlobPack>>;

#[derive(Default)]
pub(crate) struct Catalog {
    state: Mutex<Readers>,
}

#[derive(Default)]
struct Readers {
    database: Option<Connection>,
    handles: VecDeque<(ObjectId, usize, Reader)>,
    rows: usize,
}

pub(crate) fn install(root: &Path, source: &Path) -> io::Result<Attachment> {
    let mut input = open_pack_file(source)?;
    let expected = input.metadata()?.len();
    if expected == 0 || expected > MAX_PHYSICAL_PACK {
        return invalid("Blob pack exceeds physical publication budget");
    }
    let root =
        directory(root, true)?.ok_or_else(|| io::Error::other("cannot create pack directory"))?;
    let mut stage = tempfile::NamedTempFile::new_in(&root)?;
    let mut hash = blake3::Hasher::new();
    let mut left = expected;
    let mut buffer = vec![0; 256 << 10];
    while left > 0 {
        let chunk = buffer.len().min(left.try_into().unwrap_or(usize::MAX));
        let bytes = &mut buffer[..chunk];
        input.read_exact(bytes)?;
        hash.update(bytes);
        stage.write_all(bytes)?;
        left -= bytes.len() as u64;
    }
    if input.read(&mut buffer[..1])? != 0 {
        return invalid("Blob pack changed length while staging");
    }
    let pack = ObjectId(*hash.finalize().as_bytes());
    let mut verified = BlobPack::open(stage.path())?;
    if verified.is_empty() {
        return invalid("empty Blob packs cannot be published to a live catalog");
    }
    verified.verify_all()?;
    let count = verified.len();
    let ids = verified.into_ids(); // Drop the verifying file handle before publication.
    stage.as_file().sync_all()?;
    let target = file(&root, pack);
    match stage.persist_noclobber(&target) {
        Ok(_) => (),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            let mut existing = open_pack_file(&target)?;
            let mut hash = blake3::Hasher::new();
            if io::copy(&mut (&mut existing).take(expected + 1), &mut hash)? != expected
                || hash.finalize().as_bytes() != &pack.0
            {
                return invalid("existing immutable catalog pack does not match staged identity");
            }
        }
        Err(error) => return Err(error.error),
    }
    #[cfg(unix)]
    crate::pool::sync_dir(&root)?;
    cut("before-registration");
    let mut db = database(&root, true)?;
    // Keep the catalog journal policy fixed. Switching SQLite journal mode
    // in competing first writers can return BUSY before the normal busy
    // handler serializes the publication transaction.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    match version(&tx)? {
        0 => tx.execute_batch(DEFINITIONS).map_err(sql_error)?,
        1 => (),
        _ => return invalid("unknown packed Blob catalog version"),
    }
    let new_pack = tx.execute(
        "INSERT INTO packs(identity,bytes,entries) VALUES(?1,?2,?3) ON CONFLICT(identity) DO NOTHING",
        params![&pack.0[..],expected,count],
    ).map_err(sql_error)? == 1;
    let mut newly_registered = 0;
    if new_pack {
        let seq = tx.last_insert_rowid();
        let mut insert = tx
            .prepare(
                "INSERT INTO packed_blobs(blob,pack) VALUES(?1,?2) ON CONFLICT(blob) DO NOTHING",
            )
            .map_err(sql_error)?;
        for id in ids {
            newly_registered += insert.execute(params![&id.0[..], seq]).map_err(sql_error)?;
        }
    }
    cut("before-catalog-commit");
    tx.commit().map_err(sql_error)?;
    cut("after-catalog-commit");
    crate::pool::sync_dir(&root)?;
    Ok(Attachment {
        pack: pack.to_string(),
        bytes: expected,
        entries: count,
        newly_registered,
        new_pack,
    })
}

impl Catalog {
    pub(crate) fn lookup(&self, root: &Path, id: ObjectId) -> io::Result<Option<Reader>> {
        let mut cache = self
            .state
            .lock()
            .map_err(|_| io::Error::other("Blob catalog lock poisoned"))?;
        if cache.database.is_none() {
            let Some(root) = directory(root, false)? else {
                return Ok(None);
            };
            match fs::symlink_metadata(root.join("state.sqlite")) {
                Ok(meta) if meta.is_file() => (),
                Ok(_) => return invalid("live Blob catalog index is not ordinary"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
            let db = database(&root, false)?;
            match version(&db)? {
                0 => return Ok(None), // first writer has not committed a catalog
                1 => cache.database = Some(db),
                _ => return invalid("unknown packed Blob catalog version"),
            }
        }
        let db = cache.database.as_ref().expect("catalog opened");
        let selected = db
            .prepare_cached(
                "SELECT packs.identity,packs.bytes,packs.entries FROM packed_blobs
             JOIN packs ON packs.seq=packed_blobs.pack WHERE packed_blobs.blob=?1",
            )
            .map_err(sql_error)?
            .query_row([&id.0[..]], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, usize>(2)?,
                ))
            })
            .optional()
            .map_err(sql_error)?;
        let Some((raw, bytes, count)) = selected else {
            return Ok(None);
        };
        let pack = ObjectId(
            raw.try_into()
                .map_err(|_| io::Error::other("invalid catalog pack identity"))?,
        );
        if let Some(position) = cache.handles.iter().position(|(key, _, _)| *key == pack) {
            let item = cache.handles.remove(position).expect("position found");
            let output = Arc::clone(&item.2);
            cache.handles.push_front(item);
            return Ok(Some(output));
        }
        let path = file(&root.join("packs"), pack);
        let opened = BlobPack::open(&path).map_err(authority_error)?;
        if opened.physical_len()? != bytes || opened.len() != count {
            return invalid("catalog pack does not match committed record");
        }
        let reader = Arc::new(Mutex::new(opened));
        while cache.handles.len() >= MAX_FILES || cache.rows.saturating_add(count) > MAX_CACHED_ROWS
        {
            let Some((_, count, _)) = cache.handles.pop_back() else {
                return invalid("live catalog index exceeds memory budget");
            };
            cache.rows -= count;
        }
        cache.handles.push_front((pack, count, Arc::clone(&reader)));
        cache.rows += count;
        Ok(Some(reader))
    }
}

pub(crate) fn authority_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("catalog record lost its committed pack or index entry: {error}"),
        )
    } else {
        error
    }
}

fn file(root: &Path, id: ObjectId) -> PathBuf {
    root.join(format!("{id}.pack"))
}

fn directory(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let path = root.join("packs");
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => return Ok(Some(path)),
        Ok(_) => return invalid("live Blob pack directory is not ordinary"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    if !create {
        return Ok(None);
    }
    match fs::create_dir(&path) {
        Ok(()) => (),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(&path)?.is_dir() => {}
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    crate::pool::sync_dir(root)?;
    Ok(Some(path))
}

fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(sql_error)
}
fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
fn cut(_boundary: &str) {
    #[cfg(test)]
    if std::env::var("RAVEL_TEST_LIVE_PACK_CUT").ok().as_deref() == Some(_boundary) {
        std::process::exit(77);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{object::blob_id, pool::LoosePool};
    use std::process::Command;

    #[test]
    fn catalog_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_LIVE_PACK_ROOT") else {
            return;
        };
        install(Path::new(&root), &Path::new(&root).join("donor.pack")).unwrap();
        panic!("expected a catalog process cut");
    }

    #[test]
    fn process_cuts_publish_only_a_complete_index_and_retry_exactly() {
        for boundary in [
            "before-registration",
            "before-catalog-commit",
            "after-catalog-commit",
        ] {
            let root = tempfile::tempdir().unwrap();
            let pool = LoosePool::open(root.path()).unwrap();
            let first = pool.put_blob(&b"present one"[..], 11).unwrap();
            let second = pool.put_blob(&b"present two"[..], 11).unwrap();
            BlobPack::write(&pool, vec![first, second], &root.path().join("donor.pack")).unwrap();
            let outcome = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "pack_catalog::tests::catalog_cut_child"])
                .env("RAVEL_TEST_LIVE_PACK_ROOT", root.path())
                .env("RAVEL_TEST_LIVE_PACK_CUT", boundary)
                .status()
                .unwrap();
            assert_eq!(outcome.code(), Some(77));
            // Existing loose data keeps serving on both sides of all cuts.
            assert!(pool.verify_blob(first).is_ok());
            assert!(pool.verify_blob(second).is_ok());
            let published = boundary == "after-catalog-commit";
            for id in [first, second] {
                assert_eq!(
                    pool.catalog_for_tests()
                        .lookup(root.path(), id)
                        .unwrap()
                        .is_some(),
                    published
                );
            }
            let retry = pool
                .attach_blob_pack(&root.path().join("donor.pack"))
                .unwrap();
            assert_eq!(retry.newly_registered, if published { 0 } else { 2 });
            assert_eq!(retry.entries, 2);
            let unknown = blob_id(b"not a member");
            assert_eq!(
                pool.verify_blob(unknown).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }
}
