//! An explicit immutable Blob catalog. Packs are installed before index publication.
use crate::{
    blob_pack::{BlobPack, LivePack, PackEncoding, StreamingPack, open_pack_file},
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

#[cfg(unix)]
pub(crate) mod quarantine;
mod relayout;
pub(crate) mod staging;
#[cfg(unix)]
pub(crate) mod unseen;
pub use relayout::{PackRelayout, PackRelayoutLimits, PackRelayoutPreview};
pub(crate) use relayout::{preview as preview_repack, relocate};
pub use staging::StagedPacks;
pub(crate) use staging::inspect as inspect_staging;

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

type Reader = Arc<LivePack>;

#[derive(Default)]
pub(crate) struct Catalog {
    state: Mutex<Readers>,
    // Only a cold reader takes this gate. Keep one transient index load (as
    // before) without blocking unrelated lookups that already have a reader.
    opening: Mutex<()>,
}

#[derive(Default)]
struct Readers {
    database: Option<Connection>,
    routes: bool,
    handles: VecDeque<CachedReader>,
    rows: usize,
    lookup_clock: u64,
}

struct CachedReader {
    pack: ObjectId,
    bytes: u64,
    count: usize,
    reader: Reader,
    last_used: u64,
}

impl Readers {
    /// Admit ordinary cohorts as before. Do not drop an expensive warm
    /// index just to cache one much smaller index that can serve transiently.
    /// Simulate the exact eviction order before touching any retained reader.
    fn can_retain_without_large_displacement(&self, incoming: usize, limit: usize) -> bool {
        const MAX_DISPLACEMENT: usize = 8;
        const RECENT_LOOKUPS: u64 = 2;
        if self.rows.saturating_add(incoming) <= limit {
            return true;
        }
        let mut rows = self.rows;
        let mut files = self.handles.len();
        for item in self.handles.iter().rev() {
            if files < MAX_FILES && rows.saturating_add(incoming) <= limit {
                break;
            }
            if item.count > incoming.saturating_mul(MAX_DISPLACEMENT)
                && self.lookup_clock.wrapping_sub(item.last_used) <= RECENT_LOOKUPS
            {
                return false;
            }
            files -= 1;
            rows -= item.count;
        }
        true
    }

    fn touch(&mut self, pack: ObjectId, bytes: u64, count: usize) -> io::Result<Option<Reader>> {
        let Some(position) = self.handles.iter().position(|item| item.pack == pack) else {
            return Ok(None);
        };
        let item = &self.handles[position];
        if item.bytes != bytes || item.count != count {
            return invalid("cached pack does not match committed record");
        }
        let mut item = self.handles.remove(position).expect("position found");
        item.last_used = self.lookup_clock;
        let output = Arc::clone(&item.reader);
        self.handles.push_front(item);
        Ok(Some(output))
    }
}

pub(crate) fn install(root: &Path, source: &Path) -> io::Result<Attachment> {
    let mut input = open_pack_file(source)?;
    let expected = physical_size(&input)?;
    let root = writable_directory(root)?;
    let (_staging_lease, mut stage) = staging::writer(&root)?;
    let identity = hash_physical(&mut input, expected, &mut stage)?;
    publish_stage(&root, stage, expected, identity)
}

/// An exact committed compact pack. It is reopened one at a time on install:
/// a source with many packs does not cost one live descriptor per pack.
pub(crate) struct ExactClonePack {
    path: PathBuf,
    identity: ObjectId,
    bytes: u64,
    entries: usize,
}

pub(crate) struct ExactClonePacks {
    first: ExactClonePack,
    rest: Vec<ExactClonePack>,
    pub(crate) decoded_bytes: Option<u64>,
}

impl From<ExactClonePack> for ExactClonePacks {
    fn from(first: ExactClonePack) -> Self {
        Self {
            first,
            rest: Vec::new(),
            decoded_bytes: None,
        }
    }
}

impl ExactClonePacks {
    pub(crate) fn install(self, target_pool: &Path) -> io::Result<(Attachment, Vec<Attachment>)> {
        let first = self.first.install(target_pool)?;
        let mut rest = Vec::with_capacity(self.rest.len());
        for pack in self.rest {
            crate::bundle::restore_cut("packed-clone-between-reused-packs");
            rest.push(pack.install(target_pool)?);
        }
        Ok((first, rest))
    }
}

fn clone_catalog(pool: &Path) -> io::Result<Option<(PathBuf, Connection)>> {
    let Some(root) = directory(pool, false)? else {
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
        0 => Ok(None),
        1 => Ok(Some((root, db))),
        _ => invalid("unknown packed Blob catalog version"),
    }
}

fn claim(root: &Path, row: &rusqlite::Row<'_>) -> rusqlite::Result<ExactClonePack> {
    let identity = ObjectId(row.get::<_, [u8; 32]>(0)?);
    Ok(ExactClonePack {
        path: file(root, identity),
        identity,
        bytes: row.get(1)?,
        entries: row.get(2)?,
    })
}

fn first_pack(root: &Path, db: &Connection) -> io::Result<Option<(ExactClonePack, bool)>> {
    let mut query = db
        .prepare("SELECT identity,bytes,entries FROM packs ORDER BY seq LIMIT 2")
        .map_err(sql_error)?;
    let mut rows = query.query([]).map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(None);
    };
    let pack = claim(root, row).map_err(sql_error)?;
    Ok(Some((pack, rows.next().map_err(sql_error)?.is_some())))
}

/// Select a complete reusable pack, not a superset or an unlisted file.
pub(crate) fn exact_clone_pack(
    pool: &Path,
    wanted: impl IntoIterator<Item = ObjectId>,
    count: usize,
) -> io::Result<Option<ExactClonePack>> {
    let Some((root, db)) = clone_catalog(pool)? else {
        return Ok(None);
    };
    let Some((pack, false)) = first_pack(&root, &db)? else {
        return Ok(None);
    };
    if pack.entries != count {
        return Ok(None);
    }
    let index = pack.inventory()?;
    Ok((index.encoding() == PackEncoding::Compact && index.matches_ids(wanted)).then_some(pack))
}

/// Reuse only a disjoint cover of complete compact packs. Discover each
/// candidate from one selected Blob's primary locator instead of opening or
/// enumerating the other packs in a shared bank.
pub(crate) fn adaptive_clone_packs(
    pool: &Path,
    wanted: impl IntoIterator<Item = ObjectId>,
    count: usize,
) -> io::Result<Option<ExactClonePacks>> {
    let Some((root, mut db)) = clone_catalog(pool)? else {
        return Ok(None);
    };
    let tx = db.transaction().map_err(sql_error)?;
    let Some((first, many)) = first_pack(&root, &tx)? else {
        return Ok(None);
    };
    if !many {
        if first.entries != count {
            return Ok(None);
        }
        let mut index = first.inventory()?;
        if index.encoding() != PackEncoding::Compact || !index.matches_ids(wanted) {
            return Ok(None);
        }
        let decoded = index.decoded_bytes()?;
        return Ok(
            material_packed_gain(decoded, first.bytes).then_some(ExactClonePacks {
                first,
                rest: Vec::new(),
                decoded_bytes: Some(decoded),
            }),
        );
    }

    let mut remaining: std::collections::BTreeSet<_> = wanted.into_iter().collect();
    if remaining.len() != count {
        return invalid("adaptive clone Blob inventory is not distinct");
    }
    let (locator, primary) = if relayout::has_routes(&tx)? {
        (
            "SELECT p.identity,p.bytes,p.entries,p.seq FROM packed_blobs b
             LEFT JOIN packed_routes r USING(blob)
             JOIN packs p ON p.seq=COALESCE(r.pack,b.pack) WHERE b.blob=?1",
            "SELECT COALESCE(r.pack,b.pack) FROM packed_blobs b
             LEFT JOIN packed_routes r USING(blob) WHERE b.blob=?1",
        )
    } else {
        (
            "SELECT p.identity,p.bytes,p.entries,p.seq FROM packed_blobs b
             JOIN packs p ON p.seq=b.pack WHERE b.blob=?1",
            "SELECT pack FROM packed_blobs WHERE blob=?1",
        )
    };
    let mut locate = tx.prepare(locator).map_err(sql_error)?;
    let mut owner = tx.prepare(primary).map_err(sql_error)?;
    let mut packs = Vec::new();
    let mut decoded = 0u64;
    let mut encoded = 0u64;
    while let Some(&pivot) = remaining.first() {
        let Some((pack, sequence)) = locate
            .query_row([&pivot.0[..]], |row| {
                Ok((claim(&root, row)?, row.get::<_, i64>(3)?))
            })
            .optional()
            .map_err(sql_error)?
        else {
            return Ok(None);
        };
        if pack.entries > remaining.len() {
            return Ok(None);
        }
        let mut index = pack.inventory()?;
        if index.encoding() != PackEncoding::Compact {
            return Ok(None);
        }
        for (id, _) in index.indexed_spans() {
            if !remaining.remove(&id)
                || owner
                    .query_row([&id.0[..]], |row| row.get::<_, i64>(0))
                    .optional()
                    .map_err(sql_error)?
                    != Some(sequence)
            {
                // This pack contains unselected or overlapping records, or
                // one selected record ordinarily resolves to a different pack.
                return Ok(None);
            }
        }
        if remaining.contains(&pivot) {
            return invalid("adaptive clone locator does not name its indexed Blob");
        }
        decoded = decoded
            .checked_add(index.decoded_bytes()?)
            .ok_or_else(|| io::Error::other("adaptive clone decoded bytes overflow"))?;
        encoded = encoded
            .checked_add(pack.bytes)
            .ok_or_else(|| io::Error::other("adaptive clone encoded bytes overflow"))?;
        packs.push(pack);
    }
    if !material_packed_gain(decoded, encoded) {
        return Ok(None);
    }
    let mut packs = packs.into_iter();
    let first = packs
        .next()
        .ok_or_else(|| io::Error::other("adaptive clone lost its pack cover"))?;
    Ok(Some(ExactClonePacks {
        first,
        rest: packs.collect(),
        decoded_bytes: Some(decoded),
    }))
}

fn material_packed_gain(decoded: u64, encoded: u64) -> bool {
    // Ignore filesystem block overhead and metadata savings. Require both a
    // 20% win and at least 4 MiB against the loose receiver's raw Blob bodies.
    decoded.saturating_sub(encoded) >= (4 << 20) && encoded <= decoded - decoded.div_ceil(5)
}

impl ExactClonePack {
    fn inventory(&self) -> io::Result<BlobPack> {
        let input = open_pack_file(&self.path)?;
        if physical_size(&input)? != self.bytes {
            return invalid("reusable pack differs from the committed length");
        }
        let pack = BlobPack::open_inventory(input)?;
        if pack.len() != self.entries {
            return invalid("reusable pack differs from the committed count");
        }
        Ok(pack)
    }

    pub(crate) fn install(self, target_pool: &Path) -> io::Result<Attachment> {
        let mut input = open_pack_file(&self.path)?;
        if physical_size(&input)? != self.bytes {
            return invalid("reusable pack differs from the committed length");
        }
        let root = writable_directory(target_pool)?;
        let (_lease, mut stage) = staging::writer(&root)?;
        let identity = hash_physical(&mut input, self.bytes, &mut stage)?;
        if self.identity != identity {
            return invalid("reusable pack differs from its committed physical identity");
        }
        let installed = publish_stage(&root, stage, self.bytes, identity)?;
        if !installed.new_pack
            || installed.entries != self.entries
            || installed.newly_registered != self.entries
        {
            return invalid("reused pack did not install its complete checked inventory");
        }
        Ok(installed)
    }
}

/// Construct exactly one replacement stage on the pack shelf. Attached
/// external files still take the copy-and-verify path above.
fn install_generated(
    root: &Path,
    build: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<Attachment> {
    let root = writable_directory(root)?;
    let (_lease, mut stage) = staging::writer(&root)?;
    build(stage.as_file_mut())?;
    let expected = physical_size(stage.as_file())?;
    let identity = hash_physical(&mut stage.reopen()?, expected, &mut io::sink())?;
    publish_stage(&root, stage, expected, identity)
}

/// Only this module can supply a stage for this catalog. A fresh private
/// repository streams into the normal unpublished namespace directly.
pub(crate) struct RestorePack {
    root: PathBuf,
    writer: StreamingPack,
    _lease: staging::HeldLease,
}

impl RestorePack {
    pub(crate) fn begin(root: &Path) -> io::Result<Self> {
        let root = writable_directory(root)?;
        let (lease, stage) = staging::writer(&root)?;
        Ok(Self {
            root,
            writer: StreamingPack::from_stage(stage)?,
            _lease: lease,
        })
    }

    pub(crate) fn admits_uncompressed(&self, len: u64, data_limit: u64) -> bool {
        self.writer.admits_uncompressed(len, data_limit)
    }

    pub(crate) fn push(&mut self, input: &mut impl Read, id: ObjectId, len: u64) -> io::Result<()> {
        self.writer.push(input, id, len)
    }

    pub(crate) fn push_preframed(
        &mut self,
        input: &mut impl Read,
        id: ObjectId,
        len: u64,
    ) -> io::Result<()> {
        self.writer.push_preframed(input, id, len)
    }

    pub(crate) fn publish(self) -> io::Result<Attachment> {
        self.publish_with_existing(false)
    }

    pub(crate) fn publish_additive(self) -> io::Result<Attachment> {
        self.publish_with_existing(true)
    }

    fn publish_with_existing(self, allow_existing: bool) -> io::Result<Attachment> {
        let (stage, count) = self.writer.finish()?;
        let expected = physical_size(stage.as_file())?;
        // The actual frame count was backpatched. Independently hash the
        // completed physical bytes from the owned inode, without a second copy.
        let identity = hash_physical(&mut stage.reopen()?, expected, &mut io::sink())?;
        let attached = publish_stage(&self.root, stage, expected, identity)?;
        if attached.entries != count
            || !allow_existing && (!attached.new_pack || attached.newly_registered != count)
        {
            return invalid("packed restore catalog differs from the checked Blob set");
        }
        Ok(attached)
    }
}

/// A private restore may span pack-format limits without segmenting a Blob.
#[cfg(feature = "s3")]
pub(crate) struct RestorePackSeries<'a> {
    root: &'a Path,
    data_target: u64,
    prior: Option<ObjectId>,
    current: Option<RestorePack>,
    sealed: Vec<Attachment>,
}

#[cfg(feature = "s3")]
impl<'a> RestorePackSeries<'a> {
    pub(crate) fn new(root: &'a Path, data_target: Option<u64>) -> io::Result<Self> {
        let data_target = data_target.unwrap_or(crate::blob_pack::MAX_BYTES);
        if !(1..=crate::blob_pack::MAX_BYTES).contains(&data_target) {
            return invalid("packed Project data target must be positive and at most 16 GiB");
        }
        Ok(Self {
            root,
            data_target,
            prior: None,
            current: None,
            sealed: Vec::new(),
        })
    }

    pub(crate) fn push(&mut self, input: &mut impl Read, id: ObjectId, len: u64) -> io::Result<()> {
        if self.prior.is_some_and(|prior| prior >= id) {
            return invalid("packed Project Blob records are not strictly sorted");
        }
        if self
            .current
            .as_ref()
            .is_some_and(|current| !current.admits_uncompressed(len, self.data_target))
        {
            self.seal_current()?;
        }
        if self.current.is_none() {
            let writer = RestorePack::begin(self.root)?;
            // The target is advisory. A single wide Blob may get its own
            // pack as long as it still fits the physical format.
            if !writer.admits_uncompressed(len, crate::blob_pack::MAX_BYTES) {
                return invalid("Project Blob cannot fit one physical pack; use ordinary clone");
            }
            self.current = Some(writer);
        }
        self.current
            .as_mut()
            .ok_or_else(|| io::Error::other("packed Project lost its active pack"))?
            .push(input, id, len)?;
        self.prior = Some(id);
        Ok(())
    }

    fn seal_current(&mut self) -> io::Result<()> {
        if let Some(current) = self.current.take() {
            self.sealed.push(current.publish()?);
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> io::Result<Vec<Attachment>> {
        self.seal_current()?;
        Ok(self.sealed)
    }
}

fn hash_physical(
    input: &mut impl Read,
    expected: u64,
    copy: &mut impl Write,
) -> io::Result<ObjectId> {
    let mut hash = blake3::Hasher::new();
    let mut left = expected;
    let mut buffer = vec![0; 256 << 10];
    while left > 0 {
        let chunk = buffer.len().min(left.try_into().unwrap_or(usize::MAX));
        let bytes = &mut buffer[..chunk];
        input.read_exact(bytes)?;
        hash.update(bytes);
        copy.write_all(bytes)?;
        left -= bytes.len() as u64;
    }
    if input.read(&mut buffer[..1])? != 0 {
        return invalid("Blob pack changed length while staging");
    }
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

fn physical_size(input: &fs::File) -> io::Result<u64> {
    let bytes = input.metadata()?.len();
    if bytes == 0 || bytes > MAX_PHYSICAL_PACK {
        return invalid("Blob pack exceeds physical publication budget");
    }
    Ok(bytes)
}

fn writable_directory(root: &Path) -> io::Result<PathBuf> {
    directory(root, true)?.ok_or_else(|| io::Error::other("cannot create pack directory"))
}

fn publish_stage(
    root: &Path,
    stage: tempfile::NamedTempFile,
    expected: u64,
    pack: ObjectId,
) -> io::Result<Attachment> {
    cut("staged-payload");
    let mut verified = BlobPack::open_inventory(stage.reopen()?)?;
    if verified.is_empty() {
        return invalid("empty Blob packs cannot be published to a live catalog");
    }
    verified.verify_all()?;
    let count = verified.len();
    let ids = verified.into_ids(); // Drop the verifying file handle before publication.
    stage.as_file().sync_all()?;
    let target = file(root, pack);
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
    crate::pool::sync_dir(root)?;
    cut("before-registration");
    let mut db = database(root, true)?;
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
    crate::pool::sync_dir(root)?;
    Ok(Attachment {
        pack: pack.to_string(),
        bytes: expected,
        entries: count,
        newly_registered,
        new_pack,
    })
}

impl Catalog {
    pub(crate) fn reopen_locator(&self) -> io::Result<()> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("Blob catalog lock poisoned"))?
            .database = None;
        Ok(())
    }

    pub(crate) fn lookup(&self, root: &Path, id: ObjectId) -> io::Result<Option<Reader>> {
        self.lookup_with(root, id, || {})
    }

    fn lookup_with(
        &self,
        root: &Path,
        id: ObjectId,
        before_open: impl FnOnce(),
    ) -> io::Result<Option<Reader>> {
        self.lookup_with_row_limit(root, id, MAX_CACHED_ROWS, before_open)
    }

    fn lookup_with_row_limit(
        &self,
        root: &Path,
        id: ObjectId,
        row_limit: usize,
        before_open: impl FnOnce(),
    ) -> io::Result<Option<Reader>> {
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
                1 => {
                    cache.routes = relayout::has_routes(&db)?;
                    cache.database = Some(db);
                }
                _ => return invalid("unknown packed Blob catalog version"),
            }
        }
        let db = cache.database.as_ref().expect("catalog opened");
        let locator = if cache.routes {
            "SELECT p.identity,p.bytes,p.entries FROM packed_blobs b
             LEFT JOIN packed_routes r USING(blob)
             JOIN packs p ON p.seq=COALESCE(r.pack,b.pack) WHERE b.blob=?1"
        } else {
            "SELECT packs.identity,packs.bytes,packs.entries FROM packed_blobs
             JOIN packs ON packs.seq=packed_blobs.pack WHERE packed_blobs.blob=?1"
        };
        let selected = db
            .prepare_cached(locator)
            .map_err(sql_error)?
            .query_row([&id.0[..]], |row| {
                Ok((
                    ObjectId(row.get::<_, [u8; 32]>(0)?),
                    row.get::<_, u64>(1)?,
                    row.get::<_, usize>(2)?,
                ))
            })
            .optional()
            .map_err(sql_error)?;
        let Some((pack, bytes, count)) = selected else {
            return Ok(None);
        };
        cache.lookup_clock = cache.lookup_clock.wrapping_add(1);
        if let Some(hit) = cache.touch(pack, bytes, count)? {
            return Ok(Some(hit));
        }
        // The row names an immutable, independently retained file. Release
        // SQLite and the LRU before loading its potentially large index.
        drop(cache);
        let _opening = self
            .opening
            .lock()
            .map_err(|_| io::Error::other("Blob catalog opening lock poisoned"))?;
        {
            let mut cache = self
                .state
                .lock()
                .map_err(|_| io::Error::other("Blob catalog lock poisoned"))?;
            if let Some(hit) = cache.touch(pack, bytes, count)? {
                return Ok(Some(hit));
            }
        }
        let path = file(&root.join("packs"), pack);
        before_open();
        let opened = BlobPack::open(&path).map_err(authority_error)?;
        if opened.physical_len()? != bytes || opened.len() != count {
            return invalid("catalog pack does not match committed record");
        }
        let reader = Arc::new(LivePack::new(opened));
        let mut cache = self
            .state
            .lock()
            .map_err(|_| io::Error::other("Blob catalog lock poisoned"))?;
        if !cache.can_retain_without_large_displacement(count, row_limit) {
            return Ok(Some(reader));
        }
        while cache.handles.len() >= MAX_FILES || cache.rows.saturating_add(count) > row_limit {
            let Some(item) = cache.handles.pop_back() else {
                return invalid("live catalog index exceeds memory budget");
            };
            cache.rows -= item.count;
        }
        let last_used = cache.lookup_clock;
        cache.handles.push_front(CachedReader {
            pack,
            bytes,
            count,
            reader: Arc::clone(&reader),
            last_used,
        });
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

/// Require both the original and effective reader to resolve these Blobs
/// to the same already-verified pack. Only used under guarded maintenance.
#[cfg(unix)]
pub(crate) fn require_shared_compaction_routes(
    pool: &Path,
    expected: ObjectId,
    blobs: &[ObjectId],
) -> io::Result<()> {
    let root = directory(pool, false)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Blob catalog is absent"))?;
    if !fs::symlink_metadata(root.join("state.sqlite"))?.is_file() {
        return invalid("live Blob catalog index is not ordinary");
    }
    let db = database(&root, false)?;
    if version(&db)? != 1 {
        return invalid("unknown packed Blob catalog version");
    }
    let locator = if relayout::has_routes(&db)? {
        "SELECT p.identity, a.identity FROM packed_blobs b
         LEFT JOIN packed_routes r USING(blob)
         JOIN packs p ON p.seq=b.pack
         JOIN packs a ON a.seq=COALESCE(r.pack,b.pack) WHERE b.blob=?1"
    } else {
        "SELECT p.identity,p.identity FROM packed_blobs b
         JOIN packs p ON p.seq=b.pack WHERE b.blob=?1"
    };
    let mut statement = db.prepare(locator).map_err(sql_error)?;
    for blob in blobs {
        let found = statement
            .query_row([&blob.0[..]], |row| {
                Ok((ObjectId(row.get(0)?), ObjectId(row.get(1)?)))
            })
            .optional()
            .map_err(sql_error)?;
        if found != Some((expected, expected)) {
            return invalid("selected Blob does not have the expected legacy and active pack");
        }
    }
    Ok(())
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
    fn private_restore_publishes_the_same_owned_pack_file() {
        let scratch = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(scratch.path()).unwrap();
        let mut restore = RestorePack::begin(scratch.path()).unwrap();
        let bytes = b"private restore Blob";
        let id = blob_id(bytes);
        restore
            .push(&mut bytes.as_slice(), id, bytes.len() as u64)
            .unwrap();
        let packs = scratch.path().join("packs");
        let staged = fs::read_dir(packs.join(staging::SHELF))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap() != "writers.lock")
            .unwrap();
        let identity = same_file::Handle::from_path(&staged).unwrap();
        let attachment = restore.publish().unwrap();
        let installed = file(&packs, attachment.pack.parse().unwrap());
        assert!(!staged.exists());
        assert!(same_file::Handle::from_path(&installed).unwrap() == identity);
        assert_eq!(attachment.entries, 1);
        assert_eq!(attachment.newly_registered, 1);
        pool.verify_blob(id).unwrap();
    }

    #[test]
    fn cold_pack_open_does_not_hold_warm_reader_or_duplicate_cold_work() {
        use std::{sync::mpsc, time::Duration};
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let pool = LoosePool::open(root).unwrap();
        let warm = pool.put_blob(&b"warm bytes"[..], 10).unwrap();
        let cold = pool.put_blob(&b"cold bytes"[..], 10).unwrap();
        for (label, id) in [("warm", warm), ("cold", cold)] {
            let path = root.join(format!("{label}.pack"));
            BlobPack::write(&pool, vec![id], &path).unwrap();
            install(root, &path).unwrap();
        }
        let catalog = Catalog::default();
        let existing = catalog.lookup(root, warm).unwrap().unwrap();
        let timeout = Duration::from_secs(5);
        std::thread::scope(|threads| {
            let (started, starting) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let (sent, received) = mpsc::channel();
            let cold_open = threads.spawn(|| {
                catalog
                    .lookup_with(root, cold, move || {
                        started.send(()).unwrap();
                        wait.recv().unwrap();
                    })
                    .unwrap()
                    .unwrap()
            });
            starting.recv_timeout(timeout).unwrap();
            let catalog = &catalog;
            threads.spawn(move || {
                let reader = catalog.lookup(root, warm).unwrap().unwrap();
                sent.send(reader).unwrap();
            });
            let second = threads.spawn(|| {
                catalog
                    .lookup_with(root, cold, || panic!("duplicate cold index open"))
                    .unwrap()
                    .unwrap()
            });
            let finished_warm = received.recv_timeout(timeout);
            release.send(()).unwrap();
            assert!(Arc::ptr_eq(&finished_warm.unwrap(), &existing));
            let opened = cold_open.join().unwrap();
            assert!(Arc::ptr_eq(&opened, &second.join().unwrap()));
            let mut actual = Vec::new();
            opened.copy_blob(cold, &mut actual).unwrap();
            assert_eq!(actual, b"cold bytes");
        });
    }

    #[test]
    fn alternating_tiny_index_preserves_the_recent_large_index_but_not_a_stale_one() {
        use std::cell::Cell;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let pool = LoosePool::open(root).unwrap();
        let large = (0u8..64)
            .map(|n| {
                let bytes = [b'L', n];
                pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap()
            })
            .collect::<Vec<_>>();
        let tiny = pool.put_blob(b"small carryover".as_slice(), 15).unwrap();
        for (name, ids) in [("large", large.clone()), ("tiny", vec![tiny])] {
            let destination = root.join(format!("{name}.pack"));
            BlobPack::write(&pool, ids, &destination).unwrap();
            install(root, &destination).unwrap();
        }
        let catalog = Catalog::default();
        let large_opens = Cell::new(0);
        let tiny_opens = Cell::new(0);
        let read = |id, expected: &[u8], opens: &Cell<usize>| {
            let mut bytes = Vec::new();
            catalog
                .lookup_with_row_limit(root, id, 64, || opens.set(opens.get() + 1))
                .unwrap()
                .unwrap()
                .copy_blob(id, &mut bytes)
                .unwrap();
            assert_eq!(bytes, expected);
            assert!(catalog.state.lock().unwrap().rows <= 64);
        };
        for (n, &id) in large.iter().enumerate() {
            read(id, &[b'L', n as u8], &large_opens);
            read(tiny, b"small carryover", &tiny_opens);
        }
        assert_eq!(large_opens.get(), 1);
        assert_eq!(tiny_opens.get(), 64);
        for _ in 0..6 {
            read(tiny, b"small carryover", &tiny_opens);
        }
        assert_eq!(catalog.state.lock().unwrap().rows, 1);
        assert_eq!(tiny_opens.get(), 66);
        read(large[0], &[b'L', 0], &large_opens);
        assert_eq!(large_opens.get(), 2);
    }

    #[test]
    fn cached_pack_still_checks_newly_observed_locator_shape() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let pool = LoosePool::open(root).unwrap();
        let id = pool.put_blob(&b"bytes"[..], 5).unwrap();
        let path = root.join("fixture.pack");
        BlobPack::write(&pool, vec![id], &path).unwrap();
        install(root, &path).unwrap();
        let catalog = Catalog::default();
        assert!(catalog.lookup(root, id).unwrap().is_some());
        let db = database(&root.join("packs"), false).unwrap();
        db.execute("UPDATE packs SET bytes=bytes+1", []).unwrap();
        let err = catalog
            .lookup(root, id)
            .err()
            .expect("inconsistent row must not reuse a cached handle");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    #[ignore = "physical contention holdout; run in an optimized local build"]
    fn warm_locator_during_cold_index_holdout() {
        use std::{
            sync::Barrier,
            time::{Duration, Instant},
        };
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let mut ids = Vec::new();
        for n in 0u8..9 {
            let donor = tempfile::tempdir().unwrap();
            let pool = LoosePool::open(donor.path()).unwrap();
            let width = if n == 0 { 16 } else { 8192 };
            let mut rows = Vec::with_capacity(width);
            for i in 0..width {
                let mut body = [n; 24];
                body[1..9].copy_from_slice(&(i as u64).to_be_bytes());
                rows.push(pool.put_blob(body.as_slice(), body.len() as u64).unwrap());
            }
            let path = donor.path().join("fixture.pack");
            BlobPack::write(&pool, rows.clone(), &path).unwrap();
            install(root, &path).unwrap();
            ids.push(rows[0]);
        }
        const BATCHES: usize = 64;
        const HOT_PER_BATCH: usize = 128;
        fn quantile(sorted: &[Duration], in_thousand: usize) -> u128 {
            sorted[(sorted.len() - 1) * in_thousand / 1000].as_nanos()
        }
        println!("pair,load,variant,p50_ns,p99_ns,p999_ns,max_ns,elapsed_ms");
        for pair in 1..=8 {
            for mixed in [false, true] {
                for model_serial in if pair % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    // This recreates the previous blocking boundary, not a
                    // comparison between two unrelated optimized executables.
                    let guard = Mutex::new(());
                    let catalog = Catalog::default();
                    let locate = |id| {
                        let _serialized = model_serial.then(|| guard.lock().unwrap());
                        catalog.lookup(root, id).unwrap().unwrap()
                    };
                    let first = locate(ids[0]);
                    let barrier = Barrier::new(2);
                    let mut samples = Vec::with_capacity(BATCHES * HOT_PER_BATCH);
                    let start = Instant::now();
                    std::thread::scope(|scope| {
                        scope.spawn(|| {
                            for i in 0..BATCHES {
                                barrier.wait();
                                if mixed {
                                    let id = ids[1 + i % (ids.len() - 1)];
                                    let reader = locate(id);
                                    let mut actual = Vec::new();
                                    reader.copy_blob(id, &mut actual).unwrap();
                                    assert_eq!(actual.len(), 24);
                                    assert_eq!(usize::from(actual[0]), 1 + i % (ids.len() - 1));
                                }
                                barrier.wait();
                            }
                        });
                        for _ in 0..BATCHES {
                            barrier.wait();
                            for _ in 0..HOT_PER_BATCH {
                                let now = Instant::now();
                                let reader = locate(ids[0]);
                                samples.push(now.elapsed());
                                assert!(Arc::ptr_eq(&reader, &first));
                            }
                            barrier.wait();
                        }
                    });
                    let elapsed = start.elapsed().as_millis();
                    samples.sort_unstable();
                    println!(
                        "{pair},{},{},{},{},{},{},{elapsed}",
                        if mixed { "mixed" } else { "warm" },
                        if model_serial { "serialized" } else { "split" },
                        quantile(&samples, 500),
                        quantile(&samples, 990),
                        quantile(&samples, 999),
                        samples.last().unwrap().as_nanos()
                    );
                }
            }
        }
    }

    #[test]
    fn catalog_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_LIVE_PACK_ROOT") else {
            return;
        };
        install(Path::new(&root), &Path::new(&root).join("donor.pack")).unwrap();
        panic!("expected a catalog process cut");
    }

    #[test]
    fn abandoned_attachment_cleanup_never_touches_verified_or_active_packs() {
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let body = vec![137; 1 << 20];
        let blob = pool.put_blob(body.as_slice(), body.len() as u64).unwrap();
        let donor = root.path().join("donor.pack");
        BlobPack::write(&pool, vec![blob], &donor).unwrap();
        let expected = fs::metadata(&donor).unwrap().len();
        let exit = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pack_catalog::tests::catalog_cut_child"])
            .env("RAVEL_TEST_LIVE_PACK_ROOT", root.path())
            .env("RAVEL_TEST_LIVE_PACK_CUT", "staged-payload")
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(77));
        assert!(
            pool.catalog_for_tests()
                .lookup(root.path(), blob)
                .unwrap()
                .is_none()
        );

        let pack_root = root.path().join("packs");
        let unexpected = pack_root.join(staging::SHELF).join("leave-owner-note");
        fs::write(&unexpected, b"not managed").unwrap();
        let preview = pool.inspect_pack_staging(false).unwrap();
        assert_eq!((preview.staged_files, preview.staged_bytes), (1, expected));
        assert_eq!(preview.unrecognized_entries, 1);
        assert_eq!(preview.removed_files, 0);
        assert!(pool.inspect_pack_staging(true).is_err());
        assert_eq!(
            pool.inspect_pack_staging(false).unwrap().staged_bytes,
            expected
        );
        fs::remove_file(&unexpected).unwrap();

        let (lease, stage) = staging::writer(&pack_root).unwrap();
        let locked = pool.inspect_pack_staging(true).unwrap_err();
        assert_eq!(locked.kind(), io::ErrorKind::WouldBlock);
        drop(stage);
        drop(lease);
        let cleaned = pool.inspect_pack_staging(true).unwrap();
        assert_eq!(
            (cleaned.removed_files, cleaned.removed_bytes),
            (1, expected)
        );
        assert_eq!(pool.inspect_pack_staging(false).unwrap().staged_files, 0);
        assert!(donor.exists());
        let pack = pool.attach_blob_pack(&donor).unwrap().pack;
        let observed = pack_root.join(format!("{pack}.pack"));
        assert!(observed.exists());
        assert_eq!(pool.inspect_pack_staging(true).unwrap().removed_files, 0);
        assert!(observed.exists());
        let reader = pool
            .catalog_for_tests()
            .lookup(root.path(), blob)
            .unwrap()
            .unwrap();
        let mut bytes = Vec::new();
        reader.copy_blob(blob, &mut bytes).unwrap();
        assert_eq!(bytes, body);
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

/// Physical metrics and the exact committed index census, never a removal plan.
#[derive(Debug, Default, Serialize)]
pub struct PackedInventory {
    pub committed_files: usize,
    pub record_copies: usize,
    pub distinct_blobs: usize,
    pub committed_pack_file_bytes: u64,
    pub catalog_file_bytes: u64,
    pub allocated_committed_and_catalog_bytes: Option<u64>,
    pub unregistered_entries: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlisted_named_packs: Option<UnlistedNamedPacks>,
    #[serde(skip_serializing_if = "is_zero")]
    pub relocated_blobs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_route_roles: Option<PackedRouteRoles>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_pack_routes: Option<InactivePackRoutes>,
}

/// Registered packs with no effective route during a deep guarded scan.
/// Legacy locators can still name these files. This is not an apply list.
#[derive(Debug, Default, Serialize)]
pub struct InactivePackRoutes {
    pub whole_packs: usize,
    pub file_bytes: u64,
    pub legacy_locators: usize,
    pub largest: Vec<InactivePack>,
}

#[derive(Debug, Serialize)]
pub struct InactivePack {
    pub id: String,
    pub file_bytes: u64,
    pub legacy_locators: usize,
}

/// Physical stat observations outside the captured catalog, not pack validity
/// or permission to retire a file. A publication can race the observation.
#[derive(Debug, Serialize)]
pub struct UnlistedNamedPacks {
    pub ordinary_files: usize,
    pub unavailable_entries: usize,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub largest: Option<UnlistedPackFile>,
}

#[derive(Debug, Serialize)]
pub struct UnlistedPackFile {
    pub name: String,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

impl UnlistedPackFile {
    fn size_for_rank(&self) -> u64 {
        self.allocated_bytes.unwrap_or(self.file_bytes)
    }
}

impl UnlistedNamedPacks {
    fn new() -> Self {
        Self {
            ordinary_files: 0,
            unavailable_entries: 0,
            file_bytes: 0,
            allocated_bytes: cfg!(unix).then_some(0),
            largest: None,
        }
    }

    fn observe(&mut self, directory: &cap_std::fs::Dir, name: &str) -> io::Result<()> {
        let ordinary = directory
            .symlink_metadata(name)
            .ok()
            .filter(|meta| meta.is_file());
        let Some(meta) = ordinary else {
            // Nothing outside the committed catalog authorizes us to
            // follow a link, open a payload, or claim its actual bytes.
            self.unavailable_entries += 1;
            return Ok(());
        };
        #[cfg(unix)]
        let allocated = {
            use cap_std::fs::MetadataExt;
            meta.blocks().checked_mul(512)
        };
        #[cfg(not(unix))]
        let allocated = None;
        self.ordinary_files += 1;
        self.file_bytes = add_bytes(self.file_bytes, meta.len())?;
        self.allocated_bytes = self
            .allocated_bytes
            .zip(allocated)
            .and_then(|(a, b)| a.checked_add(b));
        #[cfg(unix)]
        let size = allocated.unwrap_or(meta.len());
        #[cfg(not(unix))]
        let size = meta.len();
        if self.largest.as_ref().is_none_or(|current| {
            size > current.size_for_rank()
                || (size == current.size_for_rank() && name < current.name.as_str())
        }) {
            self.largest = Some(UnlistedPackFile {
                name: name.to_owned(),
                file_bytes: meta.len(),
                allocated_bytes: allocated,
            });
        }
        Ok(())
    }
}

/// Exact record spans for one observed locator snapshot, not removal eligibility.
#[derive(Debug, Default, Eq, PartialEq, Serialize)]
pub struct PackedRouteRoles {
    pub active_and_legacy: PackedRole,
    pub active_only: PackedRole,
    pub legacy_only: PackedRole,
    pub neither: PackedRole,
}
#[derive(Debug, Default, Eq, PartialEq, Serialize)]
pub struct PackedRole {
    pub records: usize,
    pub framed_bytes: u64,
}
impl PackedRouteRoles {
    fn add(&mut self, legacy: bool, active: bool, bytes: u64) -> io::Result<()> {
        let role = match (legacy, active) {
            (true, true) => &mut self.active_and_legacy,
            (false, true) => &mut self.active_only,
            (true, false) => &mut self.legacy_only,
            (false, false) => &mut self.neither,
        };
        role.records += 1;
        role.framed_bytes = add_bytes(role.framed_bytes, bytes)?;
        Ok(())
    }
}
fn is_zero(value: &usize) -> bool {
    *value == 0
}

const INVENTORY_FILE_LIMIT: usize = 4096;
const INVENTORY_ROW_LIMIT: usize = 1_000_000;

pub(crate) fn inventory(
    directory: &cap_std::fs::Dir,
    root: &Path,
    deep: bool,
    retained_but_not_loose: &std::collections::HashSet<ObjectId>,
) -> io::Result<(PackedInventory, usize)> {
    inventory_with(directory, root, deep, retained_but_not_loose, false, || {})
}

pub(crate) fn inventory_guarded(
    directory: &cap_std::fs::Dir,
    root: &Path,
    retained_but_not_loose: &std::collections::HashSet<ObjectId>,
) -> io::Result<(PackedInventory, usize)> {
    inventory_with(directory, root, true, retained_but_not_loose, true, || {})
}

#[derive(Clone, Copy)]
struct SurveyPack {
    seq: i64,
    id: ObjectId,
    bytes: u64,
    count: usize,
}

#[derive(Default)]
struct Survey {
    packs: Vec<SurveyPack>,
    locators: std::collections::BTreeMap<ObjectId, (i64, bool)>,
    routes: std::collections::BTreeMap<ObjectId, (i64, bool)>,
}

fn catalog_snapshot(directory: &cap_std::fs::Dir, root: &Path) -> io::Result<Survey> {
    use rusqlite::OpenFlags;
    match directory.symlink_metadata("state.sqlite") {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => return invalid("packed inventory index is not an ordinary file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Survey::default()),
        Err(error) => return Err(error),
    }
    let mut db =
        Connection::open_with_flags(root.join("state.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql_error)?;
    db.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(sql_error)?;
    let tx = db.transaction().map_err(sql_error)?;
    let schema = version(&tx)?;
    if schema == 0 {
        return Ok(Survey::default());
    }
    if schema != 1 {
        return invalid("packed inventory found an unknown catalog version");
    }
    let mut snapshot = Survey::default();
    let mut record_budget = 0usize;
    {
        let mut statement = tx
            .prepare("SELECT seq,identity,bytes,entries FROM packs ORDER BY seq LIMIT ?1")
            .map_err(sql_error)?;
        let mut rows = statement
            .query([INVENTORY_FILE_LIMIT + 1])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if snapshot.packs.len() == INVENTORY_FILE_LIMIT {
                return invalid("packed inventory has too many committed files");
            }
            let seq = row.get(0).map_err(sql_error)?;
            let id = ObjectId(row.get::<_, [u8; 32]>(1).map_err(sql_error)?);
            let bytes = row.get(2).map_err(sql_error)?;
            let count = row.get(3).map_err(sql_error)?;
            if seq <= 0 || count == 0 || count > INVENTORY_ROW_LIMIT.saturating_sub(record_budget) {
                return invalid("packed inventory exceeds its record limit");
            }
            snapshot.packs.push(SurveyPack {
                seq,
                id,
                bytes,
                count,
            });
            record_budget += count;
        }
    }
    {
        let mut statement = tx
            .prepare("SELECT blob,pack FROM packed_blobs ORDER BY blob LIMIT ?1")
            .map_err(sql_error)?;
        let mut rows = statement.query([record_budget + 1]).map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if snapshot.locators.len() == record_budget {
                return invalid("packed locator exceeds committed record budget");
            }
            let id = ObjectId(row.get::<_, [u8; 32]>(0).map_err(sql_error)?);
            let owner = row.get(1).map_err(sql_error)?;
            snapshot.locators.insert(id, (owner, false));
        }
    }
    if relayout::has_routes(&tx)? {
        let mut statement = tx
            .prepare("SELECT blob,pack FROM packed_routes ORDER BY blob LIMIT ?1")
            .map_err(sql_error)?;
        let mut rows = statement
            .query([snapshot.locators.len() + 1])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let id = ObjectId(row.get::<_, [u8; 32]>(0).map_err(sql_error)?);
            if !snapshot.locators.contains_key(&id) {
                return invalid("active packed route has no legacy locator");
            }
            snapshot
                .routes
                .insert(id, (row.get(1).map_err(sql_error)?, false));
        }
    }
    // Release the SQLite snapshot before scanning physical payloads. The
    // catalog can attach files or switch routes concurrently. The captured
    // locator snapshot still names immutable packs that remain available.
    tx.commit().map_err(sql_error)?;
    Ok(snapshot)
}

fn inventory_with(
    directory: &cap_std::fs::Dir,
    root: &Path,
    deep: bool,
    retained_but_not_loose: &std::collections::HashSet<ObjectId>,
    whole_route_census: bool,
    after_snapshot: impl FnOnce(),
) -> io::Result<(PackedInventory, usize)> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::OpenOptions;
    use std::collections::BTreeSet;
    let mut snapshot = catalog_snapshot(directory, root)?;
    after_snapshot();
    let mut totals = PackedInventory {
        allocated_committed_and_catalog_bytes: cfg!(unix).then_some(0),
        ..PackedInventory::default()
    };
    let record_count: usize = snapshot.packs.iter().map(|pack| pack.count).sum();
    if record_count != snapshot.locators.len() || !snapshot.routes.is_empty() {
        totals.packed_route_roles = Some(PackedRouteRoles::default());
    }
    if whole_route_census {
        totals.inactive_pack_routes = Some(InactivePackRoutes::default());
    }
    let mut registered = BTreeSet::new();
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    for SurveyPack {
        seq,
        id,
        bytes,
        count,
    } in snapshot.packs
    {
        let name = format!("{id}.pack");
        let file = directory.open_with(&name, &options)?;
        let meta = file.metadata()?;
        let mut pack = BlobPack::open_inventory(file.into_std())?;
        if !meta.is_file() || meta.len() != bytes || pack.len() != count {
            return invalid("packed inventory file disagrees with its committed row");
        }
        if deep {
            pack.verify_catalog_identity(id)?;
        }
        let mut active_records = 0;
        let mut legacy_records = 0;
        for (object, span) in pack.indexed_spans() {
            let Some((owner, seen)) = snapshot.locators.get_mut(&object) else {
                return invalid("packed locator omits an indexed Blob");
            };
            if !*seen && *owner != seq {
                return invalid("packed locator disagrees with first registered pack contents");
            }
            *seen = true;
            let legacy = *owner == seq;
            let active = if let Some((target, seen)) = snapshot.routes.get_mut(&object) {
                if *target == seq {
                    *seen = true;
                    true
                } else {
                    false
                }
            } else {
                legacy
            };
            if whole_route_census {
                active_records += usize::from(active);
                legacy_records += usize::from(legacy);
            }
            if let Some(roles) = &mut totals.packed_route_roles {
                roles.add(legacy, active, span)?;
            }
        }
        if let Some(census) = totals
            .inactive_pack_routes
            .as_mut()
            .filter(|_| active_records == 0)
        {
            census.whole_packs += 1;
            census.file_bytes = add_bytes(census.file_bytes, bytes)?;
            census.legacy_locators += legacy_records;
            census.largest.push(InactivePack {
                id: id.to_string(),
                file_bytes: bytes,
                legacy_locators: legacy_records,
            });
        }
        add_blocks(&mut totals, &meta);
        totals.committed_files += 1;
        totals.record_copies += count;
        totals.committed_pack_file_bytes = add_bytes(totals.committed_pack_file_bytes, bytes)?;
        registered.insert(name);
    }
    if snapshot.locators.values().any(|(_, seen)| !seen) {
        return invalid("packed locator names an object outside its registered packs");
    }
    if snapshot.routes.values().any(|(_, seen)| !seen) {
        return invalid("active packed route disagrees with target pack contents");
    }
    totals.relocated_blobs = snapshot.routes.len();
    if let Some(census) = &mut totals.inactive_pack_routes {
        census.largest.sort_unstable_by(|a, b| {
            b.file_bytes
                .cmp(&a.file_bytes)
                .then_with(|| a.id.cmp(&b.id))
        });
        census.largest.truncate(16);
    }

    for (n, entry) in directory.entries()?.enumerate() {
        if n >= INVENTORY_FILE_LIMIT * 2 {
            return invalid("packed inventory directory exceeds its scan budget");
        }
        let entry = entry?;
        let name = entry.file_name();
        match name.to_str() {
            Some(
                "state.sqlite" | "state.sqlite-journal" | "state.sqlite-wal" | "state.sqlite-shm",
            ) => {
                let meta = directory.symlink_metadata(&name)?;
                if !meta.is_file() {
                    return invalid("packed inventory catalog side file is not ordinary");
                }
                totals.catalog_file_bytes = add_bytes(totals.catalog_file_bytes, meta.len())?;
                add_blocks(&mut totals, &meta);
            }
            Some(name) if registered.contains(name) => (),
            Some(staging::SHELF) if entry.file_type()?.is_dir() => (),
            observed => {
                totals.unregistered_entries += 1;
                if let Some(name) = observed.filter(|name| {
                    name.strip_suffix(".pack")
                        .is_some_and(|stem| stem.parse::<ObjectId>().is_ok())
                }) {
                    totals
                        .unlisted_named_packs
                        .get_or_insert_with(UnlistedNamedPacks::new)
                        .observe(directory, name)?;
                }
            }
        }
    }
    totals.distinct_blobs = snapshot.locators.len();
    let retained = snapshot
        .locators
        .keys()
        .filter(|id| retained_but_not_loose.contains(id))
        .count();
    Ok((totals, retained))
}

fn add_bytes(total: u64, next: u64) -> io::Result<u64> {
    total.checked_add(next).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "packed inventory byte count overflow",
        )
    })
}

fn add_blocks(_totals: &mut PackedInventory, _meta: &cap_std::fs::Metadata) {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        _totals.allocated_committed_and_catalog_bytes = _totals
            .allocated_committed_and_catalog_bytes
            .and_then(|bytes| {
                _meta
                    .blocks()
                    .checked_mul(512)
                    .and_then(|n| bytes.checked_add(n))
            });
    }
}

#[cfg(test)]
mod survey_tests {
    use super::*;
    use crate::pool::LoosePool;

    #[test]
    fn deep_inventory_checks_committed_pack_identity_in_both_encodings() {
        use crate::blob_pack::PackEncoding;
        for encoding in [PackEncoding::Raw, PackEncoding::Compact] {
            let root = tempfile::tempdir().unwrap();
            let pool = LoosePool::open(root.path()).unwrap();
            let data = vec![19u8; 77_297];
            let first = pool.put_blob(&data[..], data.len() as u64).unwrap();
            let other = pool.put_blob(&b"other payload"[..], 13).unwrap();
            let source = root.path().join("source.pack");
            BlobPack::write_encoded(&pool, vec![first, other], &source, encoding).unwrap();
            let receipt = pool.attach_blob_pack(&source).unwrap();
            let path = root.path().join("packs");
            let directory =
                cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
            let retained = [first, other].into_iter().collect();
            assert_eq!(inventory(&directory, &path, true, &retained).unwrap().1, 2);

            // A syntactically valid catalog can claim the wrong physical name
            // even if both logical payloads and the locator are still intact.
            let claimed = ObjectId([5; 32]);
            fs::rename(
                file(&path, receipt.pack.parse().unwrap()),
                file(&path, claimed),
            )
            .unwrap();
            let db = database(&path, false).unwrap();
            db.execute("UPDATE packs SET identity=?1", [&claimed.0[..]])
                .unwrap();
            assert_eq!(inventory(&directory, &path, false, &retained).unwrap().1, 2);
            let e = inventory(&directory, &path, true, &retained).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            assert!(e.to_string().contains("committed physical identity"), "{e}");
        }
    }

    #[test]
    fn deep_inventory_releases_catalog_snapshot_before_scanning_physical_packs() {
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let first = pool.put_blob(&b"retained one"[..], 12).unwrap();
        let second = pool.put_blob(&b"retained two"[..], 12).unwrap();
        let old = root.path().join("first.pack");
        let new = root.path().join("second.pack");
        BlobPack::write(&pool, vec![first], &old).unwrap();
        BlobPack::write(&pool, vec![first, second], &new).unwrap();
        pool.attach_blob_pack(&old).unwrap();
        let path = root.path().join("packs");
        let directory =
            cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
        let retained = [first, second].into_iter().collect();
        let mut late = None;
        let (at_snapshot, count) =
            inventory_with(&directory, &path, true, &retained, false, || {
                // Still in the scan call, but no SQLite read transaction may
                // block this distinct writer from committing its new generation.
                let admitted = pool.attach_blob_pack(&new).unwrap();
                assert_eq!(admitted.newly_registered, 1);
                late = Some(admitted);
            })
            .unwrap();
        assert_eq!(at_snapshot.committed_files, 1);
        assert_eq!(at_snapshot.distinct_blobs, 1);
        assert_eq!(at_snapshot.unregistered_entries, 1);
        let late = late.unwrap();
        let unlisted = at_snapshot.unlisted_named_packs.unwrap();
        assert_eq!(unlisted.ordinary_files, 1);
        assert_eq!(unlisted.file_bytes, late.bytes);
        assert_eq!(
            unlisted.largest.unwrap().name,
            format!("{}.pack", late.pack)
        );
        assert_eq!(count, 1);
        let (next, count) = inventory(&directory, &path, true, &retained).unwrap();
        assert_eq!(next.committed_files, 2);
        assert_eq!(next.record_copies, 3);
        assert_eq!(next.distinct_blobs, 2);
        assert_eq!(next.unregistered_entries, 0);
        assert!(next.unlisted_named_packs.is_none());
        assert_eq!(count, 2);
    }

    #[test]
    fn unlisted_named_pack_reports_bytes_without_adopting_or_reading_payloads() {
        let tmp = tempfile::tempdir().unwrap();
        let wanted = tmp.path().join("audit");
        let donor = tmp.path().join("elsewhere");
        fs::create_dir(&wanted).unwrap();
        fs::create_dir(&donor).unwrap();
        let first = LoosePool::open(&wanted).unwrap();
        let second = LoosePool::open(&donor).unwrap();
        let bytes = vec![90; (4 << 20) + 13];
        let blob = second
            .put_blob(bytes.as_slice(), bytes.len() as u64)
            .unwrap();
        let pack = tmp.path().join("trusted-actual.pack");
        BlobPack::write(&second, vec![blob], &pack).unwrap();
        let advertised = second.attach_blob_pack(&pack).unwrap();
        let pack_name = format!("{}.pack", advertised.pack);
        let path = wanted.join("packs");
        fs::create_dir_all(&path).unwrap();
        fs::copy(donor.join("packs").join(&pack_name), path.join(&pack_name)).unwrap();
        fs::write(path.join("noise.pack"), b"not a canonical filename").unwrap();
        let unavailable = format!("{}.pack", "f".repeat(64));
        fs::create_dir(path.join(unavailable)).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&pack, path.join(format!("{}.pack", "a".repeat(64)))).unwrap();
        let directory =
            cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
        let retained = [blob].into_iter().collect();
        for deep in [false, true] {
            let (report, captured) = inventory(&directory, &path, deep, &retained).unwrap();
            assert_eq!(captured, 0);
            assert_eq!(report.committed_files, 0);
            assert_eq!(report.unregistered_entries, 3 + usize::from(cfg!(unix)));
            let unlisted = report.unlisted_named_packs.unwrap();
            assert_eq!(unlisted.ordinary_files, 1);
            assert_eq!(unlisted.unavailable_entries, 1 + usize::from(cfg!(unix)));
            assert_eq!(unlisted.file_bytes, advertised.bytes);
            assert_eq!(unlisted.largest.unwrap().name, pack_name);
        }
        assert!(first.verify_blob(blob).is_err());
        assert!(path.join(pack_name).is_file());
        assert!(!path.join("state.sqlite").exists());
    }

    #[test]
    fn physical_record_spans_separate_legacy_current_and_unrouted_copies() {
        let temp = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temp.path()).unwrap();
        let a = pool.put_blob(&b"first"[..], 5).unwrap();
        let b = pool.put_blob(&b"second"[..], 6).unwrap();
        let c = pool.put_blob(&b"third"[..], 5).unwrap();
        let d = pool.put_blob(&b"other"[..], 5).unwrap();
        let input = [
            (vec![a, b], "a.pack"),
            (vec![b, c], "b.pack"),
            (vec![d], "d.pack"),
        ];
        let ids: Vec<ObjectId> = input
            .into_iter()
            .map(|(records, name)| {
                let path = temp.path().join(name);
                BlobPack::write(&pool, records, &path).unwrap();
                pool.attach_blob_pack(&path).unwrap().pack.parse().unwrap()
            })
            .collect();
        let path = temp.path().join("packs");
        let dir = cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
        let retained = [a, b, c, d].into_iter().collect();
        let before = inventory(&dir, &path, true, &retained).unwrap().0;
        let before = before.packed_route_roles.unwrap();
        assert_eq!(
            before.active_and_legacy,
            PackedRole {
                records: 4,
                framed_bytes: 181
            }
        );
        assert_eq!(
            before.neither,
            PackedRole {
                records: 1,
                framed_bytes: 46
            }
        );
        assert_eq!(before.active_only.records, 0);
        assert_eq!(before.legacy_only.records, 0);

        pool.repack_blobs(&ids[..2], crate::blob_pack::PackEncoding::Raw)
            .unwrap();
        let deep = inventory(&dir, &path, true, &retained).unwrap().0;
        let shallow = inventory(&dir, &path, false, &retained).unwrap().0;
        assert_eq!(deep.packed_route_roles, shallow.packed_route_roles);
        let roles = deep.packed_route_roles.unwrap();
        assert_eq!(
            roles.active_and_legacy,
            PackedRole {
                records: 1,
                framed_bytes: 45
            }
        );
        assert_eq!(
            roles.active_only,
            PackedRole {
                records: 3,
                framed_bytes: 136
            }
        );
        assert_eq!(
            roles.legacy_only,
            PackedRole {
                records: 3,
                framed_bytes: 136
            }
        );
        assert_eq!(
            roles.neither,
            PackedRole {
                records: 1,
                framed_bytes: 46
            }
        );
        assert_eq!(deep.committed_files, 4);
        assert_eq!(deep.record_copies, 8);
        assert_eq!(
            deep.committed_pack_file_bytes,
            45 + 136 + 136 + 46 + 4 * 52 + 8 * 40
        );
    }
}

#[cfg(all(test, feature = "s3"))]
mod restore_pack_series_tests {
    use super::*;
    use crate::{object::blob_id, pool::LoosePool};

    #[test]
    fn soft_target_rotates_packs_without_rejecting_a_wider_exact_blob() {
        let temp = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temp.path()).unwrap();
        let mut records = (0u8..5).map(|n| vec![n; 31]).collect::<Vec<_>>();
        let mut seed = 17u64;
        records.push(
            (0..1024)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                })
                .collect(),
        );
        records.sort_by_key(|body| blob_id(body));
        let mut writer = RestorePackSeries::new(pool.root(), Some(172)).unwrap();
        for body in &records {
            let id = blob_id(body);
            writer
                .push(&mut body.as_slice(), id, body.len() as u64)
                .unwrap();
        }
        let packs = writer.finish().unwrap();
        assert_eq!(
            packs.iter().map(|pack| pack.entries).sum::<usize>(),
            records.len()
        );
        assert!(packs.len() >= 3);
        assert!(
            packs
                .iter()
                .any(|pack| pack.entries == 1 && pack.bytes > 1024)
        );
        for data in &records {
            pool.verify_blob(blob_id(data)).unwrap();
        }
        let mut invalid_order = RestorePackSeries::new(pool.root(), Some(172)).unwrap();
        let first = &records[0];
        invalid_order
            .push(&mut first.as_slice(), blob_id(first), first.len() as u64)
            .unwrap();
        assert!(
            invalid_order
                .push(&mut first.as_slice(), blob_id(first), first.len() as u64)
                .is_err()
        );
    }
}
