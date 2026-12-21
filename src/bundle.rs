//! Exact single-revision native exchange. The envelope is bounded and checks
//! both stream integrity and every logical object before installing a ref.
use crate::{
    format::{Kind, MetadataObject},
    object::ObjectId,
    pool::{LoosePool, RecordPopulation},
    repository::Repository,
    selector::Revision,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
use uuid::Uuid;

#[cfg(any(unix, test))]
use std::fs::File;

pub(crate) mod compact;
mod packed_restore;
pub(crate) mod stream_verify;
pub(crate) use packed_restore::{
    ArchivePackedRecords, PACKED_RESTORE_SCHEMA, PackedArchiveRead,
    copy_and_publish_private_packed_clone, copy_and_publish_private_packed_clone_with_budget,
    copy_and_publish_private_packed_clone_with_policy, copy_and_publish_private_packed_inventory,
    copy_and_publish_private_packed_inventory_with_pack, fence_reader, fence_reader_with_layout,
    read_multi_packed_records,
};
pub use packed_restore::{PackedRestoreReceipt, restore_packed};

const MAGIC: &[u8] = b"RAVEL-BUNDLE\x01";
pub(crate) const MAX_COUNT: usize = 1_000_000;
pub(crate) const MAX_BYTES: u64 = 2 << 30;
pub(crate) const MAX_METADATA: u64 = 64 << 20;

#[derive(Debug, Serialize)]
pub struct BundleReceipt {
    pub commit: String,
    pub source_repository: Uuid,
    pub objects: usize,
    pub base: Option<String>,
    pub payload_bytes: u64,
}

impl Repository {
    pub fn write_bundle(&self, revision: &Revision, into: &Path) -> io::Result<BundleReceipt> {
        self.write_bundle_from(revision, None, into)
    }

    pub fn write_bundle_from(
        &self,
        revision: &Revision,
        base: Option<&Revision>,
        into: &Path,
    ) -> io::Result<BundleReceipt> {
        self.write_bundle_packed(revision, base, into, false)
    }

    /// Write a full or incremental native bundle in one bounded Zstd frame.
    pub fn write_compact_bundle_from(
        &self,
        revision: &Revision,
        base: Option<&Revision>,
        into: &Path,
    ) -> io::Result<BundleReceipt> {
        self.write_bundle_packed(revision, base, into, true)
    }

    fn write_bundle_packed(
        &self,
        revision: &Revision,
        base: Option<&Revision>,
        into: &Path,
        compact: bool,
    ) -> io::Result<BundleReceipt> {
        let root = self.inspect_revision(revision)?.id;
        let mut objects = if base.is_none() {
            closure_for_full_emission(self, &[root])?
        } else {
            closure(self, root)?
        };
        let base = base
            .map(|reference| self.inspect_revision(reference).map(|value| value.id))
            .transpose()?;
        if let Some(base) = base {
            if self.commit_merge_bases(base, root)?.as_slice() != [base] || base == root {
                return Err(invalid(
                    "incremental bundle requires a strict ancestor base",
                ));
            }
            let previous = closure(self, base)?;
            objects.retain(|id, _| !previous.contains_key(id));
        }

        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut staging = tempfile::NamedTempFile::new_in(parent)?;
        let total = if compact {
            let mut output = compact::start(staging.as_file_mut())?;
            let total = write_logical_bundle(self, root, base, &objects, &mut output)?;
            output.finish()?;
            compact::check_stored(staging.as_file(), compact::REVISION)?;
            total
        } else {
            write_logical_bundle(self, root, base, &objects, staging.as_file_mut())?
        };
        staging.as_file().sync_all()?;
        staging.persist_noclobber(into).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(BundleReceipt {
            commit: root.to_string(),
            source_repository: self.info().id,
            objects: objects.len(),
            base: base.map(|id| id.to_string()),
            payload_bytes: total,
        })
    }
}

fn write_logical_bundle(
    repo: &Repository,
    root: ObjectId,
    base: Option<ObjectId>,
    objects: &BTreeMap<ObjectId, Kind>,
    sink: &mut impl Write,
) -> io::Result<u64> {
    let mut output = HashWriter::new(sink);
    output.write_all(if base.is_some() {
        b"RAVEL-BUNDLE\x02"
    } else {
        MAGIC
    })?;
    output.write_all(repo.info().id.as_bytes())?;
    output.write_all(&root.0)?;
    if let Some(id) = base {
        output.write_all(&id.0)?;
    }
    output.write_all(&(objects.len() as u32).to_le_bytes())?;
    let mut total = 0;
    write_records(repo, objects, &mut output, &mut total)?;
    let checksum = output.hash.finalize();
    output.target.write_all(checksum.as_bytes())?;
    Ok(total)
}

pub fn restore(input: &Path, into: &Path) -> io::Result<BundleReceipt> {
    restore_with(input, into, || {})
}

fn restore_with(
    input: &Path,
    into: &Path,
    before_publish: impl FnOnce(),
) -> io::Result<BundleReceipt> {
    let (reader, source, root, base, count) = header(input)?;
    if base.is_some() {
        return Err(invalid(
            "incremental bundle needs an existing repository with its exact base",
        ));
    }
    restore_new(
        into,
        |target| {
            let mut receipt = None;
            let repo = Repository::initialize_bundle_restore(target, None, |repo| {
                let completed = ingest(repo, reader, source, root, None, count, true)?;
                publish(repo, &"main".parse().map_err(io::Error::other)?, None, root)?;
                restore_cut("before-ready");
                receipt = Some(completed);
                Ok(())
            })?;
            drop(repo);
            receipt.ok_or_else(|| io::Error::other("bundle restore completed without a receipt"))
        },
        before_publish,
    )
}

pub(crate) fn restore_new<T>(
    into: &Path,
    build: impl FnOnce(&Path) -> io::Result<T>,
    before_publish: impl FnOnce(),
) -> io::Result<T> {
    match fs::symlink_metadata(into) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("new destination {} already exists", into.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let staging = tempfile::tempdir_in(parent)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let root_path = staging.path().join("repository");
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let target = root_path.as_path();
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let target = into;
    fs::create_dir(target)?;
    let receipt = build(target)?;
    before_publish();
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        restore_cut("before-directory");
        crate::io::move_directory_new(target, into)?;
        staging.close()?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = parent;
    Ok(receipt)
}

pub(crate) fn restore_cut(_point: &str) {
    #[cfg(test)]
    if std::env::var("RAVEL_TEST_BUNDLE_CUT").as_deref() == Ok(_point) {
        std::process::exit(81);
    }
}

impl Repository {
    pub fn receive_bundle(
        &self,
        input: &Path,
        branch: &crate::refs::BranchName,
        expected_base: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        if self.current_branch()? == *branch || self.read_branch(branch)?.is_some() {
            return Err(invalid("receive requires a new inactive branch"));
        }
        let (reader, source, root, base, count) = header(input)?;
        if expected_base.is_some() && expected_base != base {
            return Err(invalid("bundle base does not match expected base"));
        }
        apply(self, reader, source, root, base, count, branch)
    }
}
type Header = (
    HashReader<compact::Input>,
    Uuid,
    ObjectId,
    Option<ObjectId>,
    usize,
);
fn header(input: &Path) -> io::Result<Header> {
    let mut reader = HashReader::new(compact::Input::open(
        crate::io::open_regular_nofollow(input)?,
        compact::REVISION,
    )?);
    let mut magic = vec![0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    let incremental = magic == b"RAVEL-BUNDLE\x02";
    if magic != MAGIC && !incremental {
        return Err(invalid("unsupported native bundle version"));
    }
    let source = Uuid::from_bytes(read(&mut reader)?);
    if source.is_nil() {
        return Err(invalid("invalid bundle source identity"));
    }
    let root = ObjectId(read(&mut reader)?);
    let base = if incremental {
        Some(ObjectId(read(&mut reader)?))
    } else {
        None
    };
    let count = u32::from_le_bytes(read(&mut reader)?) as usize;
    if count == 0 || count > MAX_COUNT {
        return Err(invalid("bundle object count exceeds bounds"));
    }
    Ok((reader, source, root, base, count))
}
fn apply(
    repo: &Repository,
    reader: HashReader<compact::Input>,
    source: Uuid,
    root: ObjectId,
    base: Option<ObjectId>,
    count: usize,
    branch: &crate::refs::BranchName,
) -> io::Result<BundleReceipt> {
    let receipt = ingest(repo, reader, source, root, base, count, false)?;
    publish(repo, branch, None, root)?;
    Ok(receipt)
}

/// Use the same exact closure and byte budget as a bundle, but keep the
/// filesystem-to-filesystem transfer in the two verified native pools.
pub(crate) fn copy_local_objects(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
    base: Option<ObjectId>,
) -> io::Result<BundleReceipt> {
    copy_local_objects_budgeted(source, into, root, base, None)
}

/// Standalone filesystem transfers may explicitly override the decoded budget.
pub(crate) fn copy_local_objects_budgeted(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
    base: Option<ObjectId>,
    budget: Option<u64>,
) -> io::Result<BundleReceipt> {
    copy_local_objects_with(source, into, root, base, budget)
}

/// Copy a stable typed inventory planned for this exact private clone.
pub(crate) fn copy_provisional_clone_inventory(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
    records: &BTreeMap<ObjectId, Kind>,
    budget: Option<u64>,
) -> io::Result<BundleReceipt> {
    if records.is_empty() || records.len() > MAX_COUNT {
        return Err(invalid("local transfer object count exceeds bounds"));
    }
    let mut total = 0;
    copy_private_pool_records_with_budget(source.pool(), into.pool(), records, &mut total, budget)?;
    if closure(into, root)? != *records {
        return Err(invalid(
            "installed local transfer inventory differs from exact closure",
        ));
    }
    Ok(BundleReceipt {
        commit: root.to_string(),
        source_repository: source.info().id,
        objects: records.len(),
        base: None,
        payload_bytes: total,
    })
}

/// Only while initializing an independently provisioned private clone pool.
pub(crate) fn copy_provisional_clone_objects(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
) -> io::Result<BundleReceipt> {
    copy_provisional_clone_objects_budgeted(source, into, root, None)
}

pub(crate) fn copy_provisional_clone_objects_budgeted(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
    budget: Option<u64>,
) -> io::Result<BundleReceipt> {
    let records = closure_for_full_emission(source, &[root])?;
    copy_provisional_clone_inventory(source, into, root, &records, budget)
}

fn copy_local_objects_with(
    source: &Repository,
    into: &Repository,
    root: ObjectId,
    base: Option<ObjectId>,
    budget: Option<u64>,
) -> io::Result<BundleReceipt> {
    let (needed, previous) = if let Some(base) = base {
        if base == root {
            return Err(invalid(
                "incremental transfer requires a strict ancestor base",
            ));
        }
        // Preserve both independent base checks. In particular, no branch
        // tip, stored cache, or past verification can stand in for this
        // receiver's deep proof at the time of the transfer.
        let previous = crate::verify::capture_local_transfer_base(into.pool(), base)?;
        if &closure(source, base)? != previous.inventory() {
            return Err(invalid("local transfer base inventories differ"));
        }
        let needed = crate::verify::local_transfer_extension(source.pool(), root, &previous)?;
        if previous.inventory().len() + needed.len() > MAX_COUNT {
            return Err(invalid(
                "local transfer closure exceeds object count bounds",
            ));
        }
        (needed, Some(previous))
    } else {
        (closure_for_full_emission(source, &[root])?, None)
    };
    if needed.is_empty() || needed.len() > MAX_COUNT {
        return Err(invalid("local transfer object count exceeds bounds"));
    }
    let mut total = 0;
    // Probe once: the ordinary uncompressed destination has no pack
    // catalog and should not pay a negative lookup for each incoming Blob.
    let packed_receiver = match fs::symlink_metadata(into.pool().root().join("packs/state.sqlite"))
    {
        Ok(meta) if meta.is_file() => true,
        Ok(_) => return Err(invalid("live receiver Blob catalog index is not ordinary")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    copy_local_records_with(
        source.pool(),
        &mut into.pool().record_population(),
        needed.iter(),
        packed_receiver,
        |n| add_local_transfer_budget(&mut total, n, budget),
    )?;
    let received = if let Some(previous) = &previous {
        crate::verify::local_transfer_extension(into.pool(), root, previous)?
    } else {
        closure(into, root)?
    };
    if received != needed {
        return Err(invalid(
            "installed local transfer inventory differs from exact closure",
        ));
    }
    Ok(BundleReceipt {
        commit: root.to_string(),
        source_repository: source.info().id,
        objects: needed.len(),
        base: base.map(|id| id.to_string()),
        payload_bytes: total,
    })
}

pub(crate) fn copy_local_records<'a>(
    source: &LoosePool,
    population: &mut RecordPopulation<'_>,
    records: impl Iterator<Item = (&'a ObjectId, &'a Kind)>,
    reserve: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    copy_local_records_with(source, population, records, false, reserve)
}

fn copy_local_records_with<'a>(
    source: &LoosePool,
    population: &mut RecordPopulation<'_>,
    records: impl Iterator<Item = (&'a ObjectId, &'a Kind)>,
    preserve_receiver_packs: bool,
    mut reserve: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    for (&id, &kind) in records {
        if kind == Kind::Blob {
            if preserve_receiver_packs {
                population.copy_local_blob_preserving_pack(source, id, &mut reserve)?;
            } else {
                population.copy_exact_blob(source, id, &mut reserve)?;
            }
        } else {
            let object = source.get_metadata(id, kind)?;
            let encoded = object.canonical().map_err(io::Error::other)?;
            if encoded.len() as u64 > MAX_METADATA {
                return Err(invalid("local transfer metadata exceeds decoded limit"));
            }
            reserve(encoded.len() as u64)?;
            population.put_metadata(&object, id)?;
        }
    }
    Ok(())
}

/// Copy a checked inventory into an unpublished pool only. All workers
/// join and flush their distinct physical shards before the caller verifies
/// the destination closure and makes it visible.
pub(crate) fn copy_private_pool_records_with_budget(
    source: &LoosePool,
    into: &LoosePool,
    records: &BTreeMap<ObjectId, Kind>,
    total: &mut u64,
    budget: Option<u64>,
) -> io::Result<()> {
    copy_private_pool_records_scoped(
        source,
        into,
        records,
        total,
        PrivateRecordScope::All,
        budget,
    )
}

#[derive(Clone, Copy)]
enum PrivateRecordScope {
    All,
    Metadata,
}

impl PrivateRecordScope {
    fn includes(self, kind: Kind) -> bool {
        matches!(self, Self::All) || kind != Kind::Blob
    }
}

fn copy_private_pool_records_scoped(
    source: &LoosePool,
    into: &LoosePool,
    records: &BTreeMap<ObjectId, Kind>,
    total: &mut u64,
    scope: PrivateRecordScope,
    budget: Option<u64>,
) -> io::Result<()> {
    if records.is_empty() || records.len() > MAX_COUNT {
        return Err(invalid("private transfer object count exceeds bounds"));
    }
    let count = match scope {
        PrivateRecordScope::All => records.len(),
        PrivateRecordScope::Metadata => records
            .values()
            .filter(|kind| scope.includes(**kind))
            .count(),
    };
    let workers = if count >= 512 {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
    } else {
        1
    };
    if workers <= 1 {
        let mut charged = *total;
        into.populate_provisional(|population| {
            copy_local_records(
                source,
                population,
                records.iter().filter(|(_, kind)| scope.includes(**kind)),
                |n| add_local_transfer_budget(&mut charged, n, budget),
            )
        })?;
        *total = charged;
        return Ok(());
    }
    *total = populate_private_clone(source, into, records, workers, *total, scope, budget)?;
    Ok(())
}

fn populate_private_clone(
    source: &LoosePool,
    into: &LoosePool,
    needed: &BTreeMap<ObjectId, Kind>,
    workers: usize,
    already: u64,
    scope: PrivateRecordScope,
    budget: Option<u64>,
) -> io::Result<u64> {
    use std::ops::Bound::{Excluded, Included, Unbounded};
    let total = AtomicU64::new(already);
    let prefix = |value: usize| {
        let mut bytes = [0; 32];
        bytes[0] = value as u8;
        ObjectId(bytes)
    };
    // Split on existing physical shard boundaries, so worker directory
    // barriers do not race other writers in the same shard.
    let populate = |first, stop| {
        let range = (
            Included(prefix(first)),
            if stop == 256 {
                Unbounded
            } else {
                Excluded(prefix(stop))
            },
        );
        into.populate_provisional(|population| {
            copy_local_records(
                source,
                population,
                needed
                    .range(range)
                    .filter(|(_, kind)| scope.includes(**kind)),
                |n| {
                    total
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                            old.checked_add(n)
                                .filter(|size| *size <= budget.unwrap_or(MAX_BYTES))
                        })
                        .map(|_| ())
                        .map_err(|_| invalid(local_transfer_budget_message(budget)))
                },
            )
        })
    };
    std::thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers - 1);
        let mut error = None;
        for i in 1..workers {
            let (first, stop) = (i * 256 / workers, (i + 1) * 256 / workers);
            let populate = &populate;
            match std::thread::Builder::new()
                .name("ravel-clone-copy".into())
                .spawn_scoped(scope, move || populate(first, stop))
            {
                Ok(handle) => jobs.push(handle),
                // A host thread limit need not make an otherwise valid clone fail.
                Err(_) => {
                    if let Err(failure) = populate(first, stop) {
                        error.get_or_insert(failure);
                    }
                }
            }
        }
        if let Err(failure) = populate(0, 256 / workers) {
            error.get_or_insert(failure);
        }
        for job in jobs {
            let outcome = job
                .join()
                .map_err(|_| io::Error::other("private clone copy worker failed"))
                .and_then(|v| v);
            if let Err(failure) = outcome {
                error.get_or_insert(failure);
            }
        }
        error.map_or(Ok(()), Err)
    })?;
    Ok(total.load(Ordering::Relaxed))
}

pub(crate) fn publish(
    repo: &Repository,
    branch: &crate::refs::BranchName,
    expected: Option<ObjectId>,
    root: ObjectId,
) -> io::Result<()> {
    if repo.compare_and_set_branch(branch, expected, root)? != crate::refs::RefUpdate::Applied {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "destination ref changed before verified publication",
        ));
    }
    Ok(())
}

pub(crate) fn publish_tracking(
    repo: &Repository,
    branch: &crate::refs::BranchName,
    root: ObjectId,
) -> io::Result<()> {
    if repo.publish_tracking_branch(branch, root)? != crate::refs::RefUpdate::Applied {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "destination tracking ref changed before verified publication",
        ));
    }
    Ok(())
}

fn ingest(
    repo: &Repository,
    mut reader: HashReader<compact::Input>,
    source: Uuid,
    root: ObjectId,
    base: Option<ObjectId>,
    count: usize,
    provisional: bool,
) -> io::Result<BundleReceipt> {
    let base_objects = match base {
        Some(id) => closure_verified(repo, id)?,
        None => BTreeMap::new(),
    };
    let mut total = 0;
    let received = if provisional {
        read_private_records(repo.pool(), count, &mut reader, &mut total)?
    } else {
        read_records_into(
            &mut repo.pool().record_population(),
            count,
            &mut reader,
            &mut total,
        )?
    };
    finish_archive(reader)?;
    if let Some(base) = base {
        if repo.commit_merge_bases(base, root)?.as_slice() != [base] || base == root {
            return Err(invalid("bundle target does not extend its declared base"));
        }
    }
    let mut needed = closure(repo, root)?;
    needed.retain(|id, _| !base_objects.contains_key(id));
    if needed != received {
        return Err(invalid("bundle records differ from the exact new closure"));
    }
    Ok(BundleReceipt {
        commit: root.to_string(),
        source_repository: source,
        objects: count,
        base: base.map(|id| id.to_string()),
        payload_bytes: total,
    })
}
/// Receive a verified increment only into the caller's disposable review
/// repository. Do not create a repository ref or Project publication.
pub(crate) fn ingest_review_increment(
    repo: &Repository,
    input: &Path,
    expected_base: ObjectId,
    expected_tip: ObjectId,
) -> io::Result<()> {
    let (reader, source, tip, base, count) = header(input)?;
    if source != repo.info().id || base != Some(expected_base) || tip != expected_tip {
        return Err(invalid(
            "review increment differs from the exact member binding",
        ));
    }
    ingest(repo, reader, source, tip, base, count, false)?;
    Ok(())
}

pub(crate) fn finish_archive(mut reader: HashReader<impl Read>) -> io::Result<()> {
    let expected = reader.hash.finalize();
    let footer = read::<32>(&mut reader.source)?;
    let mut trailing = [0];
    if expected.as_bytes() != &footer || reader.source.read(&mut trailing)? != 0 {
        return Err(invalid("bundle checksum mismatch or trailing bytes"));
    }
    Ok(())
}

pub(crate) fn write_records(
    repo: &Repository,
    objects: &BTreeMap<ObjectId, Kind>,
    output: &mut impl Write,
    total: &mut u64,
) -> io::Result<()> {
    write_records_with_budget(repo, objects, output, total, None)
}

pub(crate) fn write_records_with_budget(
    repo: &Repository,
    objects: &BTreeMap<ObjectId, Kind>,
    output: &mut impl Write,
    total: &mut u64,
    budget: Option<u64>,
) -> io::Result<()> {
    for (&id, &kind) in objects {
        write_record_with_budget(repo, id, kind, output, total, budget, |_, _| Ok(()))?;
    }
    Ok(())
}

pub(crate) fn write_record_with_budget<W: Write>(
    repo: &Repository,
    id: ObjectId,
    kind: Kind,
    output: &mut W,
    total: &mut u64,
    budget: Option<u64>,
    begin: impl FnOnce(u64, &mut W) -> io::Result<()>,
) -> io::Result<()> {
    let header = |len, output: &mut W| {
        add_archive_budget(total, len, budget)?;
        begin(len, output)?;
        record(output, id, kind, len)
    };
    if kind == Kind::Blob {
        repo.pool().copy_framed_blob(id, output, header)
    } else {
        let bytes = repo
            .pool()
            .get_metadata(id, kind)?
            .canonical()
            .map_err(io::Error::other)?;
        header(bytes.len() as u64, output)?;
        output.write_all(&bytes)
    }
}

pub(crate) fn read_records_into(
    into: &mut RecordPopulation<'_>,
    count: usize,
    reader: &mut impl Read,
    total: &mut u64,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    read_record_inventory(count, reader, total, None, |reader, id, kind, len| {
        write_bundle_record(into, reader, id, kind, len)
    })
}

fn read_record_inventory<R: Read>(
    count: usize,
    reader: &mut R,
    total: &mut u64,
    budget: Option<u64>,
    store: impl FnMut(&mut R, ObjectId, Kind, u64) -> io::Result<()>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    read_record_inventory_with_admission(count, reader, total, budget, MAX_COUNT, store)
}

fn read_record_inventory_with_admission<R: Read>(
    count: usize,
    reader: &mut R,
    total: &mut u64,
    budget: Option<u64>,
    count_limit: usize,
    mut store: impl FnMut(&mut R, ObjectId, Kind, u64) -> io::Result<()>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    if count == 0 || count > count_limit {
        return Err(invalid("bundle object count exceeds bounds"));
    }
    let mut received = BTreeMap::new();
    let mut last = None;
    for _ in 0..count {
        let id = ObjectId(read(reader)?);
        let kind = Kind::try_from(read::<1>(reader)?[0]).map_err(io::Error::other)?;
        let len = u64::from_le_bytes(read(reader)?);
        if last.is_some_and(|before| id <= before) {
            return Err(invalid("bundle object order is not strictly canonical"));
        }
        last = Some(id);
        received.insert(id, kind);
        add_archive_budget(total, len, budget)?;
        store(reader, id, kind, len)?;
    }
    Ok(received)
}

/// Verify a strict Blob-only inventory in a streaming reader without
/// allocating storage or changing either a destination pool or an index.
pub(crate) fn verify_blob_records(
    expected: &BTreeMap<ObjectId, Kind>,
    reader: &mut impl Read,
    total: &mut u64,
    budget: Option<u64>,
) -> io::Result<()> {
    let received = read_record_inventory(
        expected.len(),
        reader,
        total,
        budget,
        |input, id, kind, len| {
            if kind != Kind::Blob || expected.get(&id) != Some(&kind) {
                return Err(invalid("patch body is not one of the exact expected Blobs"));
            }
            let mut hasher = crate::object::blob_hasher(len);
            let mut span = input.take(len);
            hasher.update_reader(&mut span)?;
            if span.limit() != 0 || hasher.finalize().as_bytes() != &id.0 {
                return Err(invalid(
                    "patch Blob is truncated or has a different identity",
                ));
            }
            Ok(())
        },
    )?;
    if received != *expected {
        return Err(invalid(
            "patch bodies differ from the expected Blob inventory",
        ));
    }
    Ok(())
}

fn write_bundle_record(
    into: &mut RecordPopulation<'_>,
    reader: &mut impl Read,
    id: ObjectId,
    kind: Kind,
    len: u64,
) -> io::Result<()> {
    let stored = if kind == Kind::Blob {
        into.put_blob((&mut *reader).take(len), len, id)?
    } else {
        if len > MAX_METADATA {
            return Err(invalid("bundle metadata exceeds decoded limit"));
        }
        let mut data = vec![0; len as usize];
        reader.read_exact(&mut data)?;
        write_bundle_metadata(into, id, kind, &data)?
    };
    verify_stored_bundle_id(stored, id)
}

fn write_bundle_metadata(
    into: &mut RecordPopulation<'_>,
    id: ObjectId,
    kind: Kind,
    data: &[u8],
) -> io::Result<ObjectId> {
    let item = MetadataObject::decode(kind, data).map_err(io::Error::other)?;
    if item.canonical().map_err(io::Error::other)? != data {
        return Err(invalid("bundle metadata is not canonical"));
    }
    into.put_metadata(&item, id)
}

fn verify_stored_bundle_id(stored: ObjectId, id: ObjectId) -> io::Result<()> {
    if stored != id {
        return Err(invalid(
            "bundle object bytes do not match the declared identity",
        ));
    }
    Ok(())
}

struct BufferedBundleRecord {
    id: ObjectId,
    kind: Kind,
    bytes: Vec<u8>,
}

/// Exclusively for an unpublished, newly allocated destination pool.
/// The caller still verifies the footer and exact closure before activation.
pub(crate) fn read_private_records(
    pool: &crate::pool::LoosePool,
    count: usize,
    reader: &mut impl Read,
    total: &mut u64,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    read_private_records_with_budget(pool, count, reader, total, None)
}

pub(crate) fn read_private_records_with_budget(
    pool: &crate::pool::LoosePool,
    count: usize,
    reader: &mut impl Read,
    total: &mut u64,
    budget: Option<u64>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    read_private_records_with_admission(pool, count, reader, total, budget, MAX_COUNT)
}

pub(crate) fn read_private_records_with_admission(
    pool: &crate::pool::LoosePool,
    count: usize,
    reader: &mut impl Read,
    total: &mut u64,
    budget: Option<u64>,
    count_limit: usize,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    if count == 0 || count > count_limit {
        return Err(invalid("bundle object count exceeds bounds"));
    }
    let workers = std::thread::available_parallelism()
        .map_or(0, |n| usize::from(n) - 1)
        .min(4);
    if count < 512 || workers < 2 {
        return pool.populate_provisional(|p| {
            read_record_inventory_with_admission(
                count,
                reader,
                total,
                budget,
                count_limit,
                |reader, id, kind, len| write_bundle_record(p, reader, id, kind, len),
            )
        });
    }
    read_private_records_parallel(pool, count, reader, total, workers, budget)
}

fn read_private_records_parallel(
    pool: &crate::pool::LoosePool,
    count: usize,
    reader: &mut impl Read,
    total: &mut u64,
    workers: usize,
    budget: Option<u64>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    use std::sync::mpsc::sync_channel;
    const MAX_BUFFERED: u64 = 64 << 10;
    const QUEUE: usize = 4;
    std::thread::scope(|scope| {
        let mut lanes = Vec::with_capacity(workers);
        let mut jobs = Vec::with_capacity(workers);
        for _ in 0..workers {
            let (send, consume) = sync_channel::<BufferedBundleRecord>(QUEUE);
            let writer = std::thread::Builder::new()
                .name("ravel-bundle-populate".into())
                .spawn_scoped(scope, move || {
                    pool.collect_private_population(|population| {
                        while let Ok(record) = consume.recv() {
                            let stored = if record.kind == Kind::Blob {
                                population.put_blob(
                                    record.bytes.as_slice(),
                                    record.bytes.len() as u64,
                                    record.id,
                                )?
                            } else {
                                write_bundle_metadata(
                                    population,
                                    record.id,
                                    record.kind,
                                    &record.bytes,
                                )?
                            };
                            verify_stored_bundle_id(stored, record.id)?;
                        }
                        Ok(())
                    })
                });
            if let Ok(job) = writer {
                jobs.push(job);
                lanes.push(Some(send));
            } else {
                // A host thread limit need not make a valid archive unusable.
                lanes.push(None);
            }
        }
        let mut position = 0;
        let parsed = pool.collect_private_population(|foreground| {
            read_record_inventory(count, reader, total, budget, |reader, id, kind, len| {
                // Wire order groups object IDs by physical shard. Round-robin
                // actual records rather than serializing on each shard run.
                let lane = lanes[position].as_ref();
                position = (position + 1) % workers;
                if let Some(lane) = lane.filter(|_| len <= MAX_BUFFERED) {
                    let mut bytes = vec![0; len as usize];
                    reader.read_exact(&mut bytes)?;
                    lane.send(BufferedBundleRecord { id, kind, bytes })
                        .map_err(|_| {
                            invalid("private bundle worker stopped before installing a record")
                        })
                } else {
                    write_bundle_record(foreground, reader, id, kind, len)
                }
            })
        });
        // Always close queues and join, including parser failure. No worker
        // can still mutate the private pool after the caller sees any result.
        drop(lanes);
        let mut worker_error = None;
        let mut union = [false; 256];
        for job in jobs {
            let result = job
                .join()
                .map_err(|_| io::Error::other("private bundle worker failed"))
                .and_then(|result| result);
            match result {
                Ok(((), touched)) => {
                    for (slot, seen) in union.iter_mut().zip(touched.iter()) {
                        *slot |= *seen;
                    }
                }
                Err(error) => {
                    worker_error.get_or_insert(error);
                }
            }
        }
        if let Some(error) = worker_error {
            return Err(error);
        }
        let (records, touched) = parsed?;
        for (slot, seen) in union.iter_mut().zip(touched.iter()) {
            *slot |= *seen;
        }
        pool.sync_private_population(&union)?;
        Ok(records)
    })
}

fn closure(repo: &Repository, start: ObjectId) -> io::Result<BTreeMap<ObjectId, Kind>> {
    closure_many(repo, &[start])
}

pub(crate) fn closure_many(
    repo: &Repository,
    roots: &[ObjectId],
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    closure_inventory(repo.pool(), roots, |id| repo.pool().blob_envelope(id))
}

pub(crate) fn closure_verified(
    repo: &Repository,
    root: ObjectId,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    closure_inventory(repo.pool(), &[root], |id| repo.pool().verify_blob(id))
}

/// Collect a typed inventory only for a provisional writer that fully verifies
/// every selected Blob during emission, before publishing any destination.
pub(crate) fn closure_for_full_emission(
    repo: &Repository,
    roots: &[ObjectId],
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    inventory_from_pool_for_emission(repo.pool(), roots)
}

pub(crate) fn inventory_from_pool_for_emission(
    pool: &crate::pool::LoosePool,
    roots: &[ObjectId],
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    closure_inventory(pool, roots, |_| Ok(()))
}

#[cfg(feature = "s3")]
pub(crate) fn inventory_from_metadata_for_emission(
    roots: &[ObjectId],
    metadata: impl FnMut(ObjectId, Kind) -> io::Result<crate::format::MetadataObject>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    if roots.is_empty() || roots.len() > MAX_COUNT {
        return Err(invalid("bundle root count exceeds work limit"));
    }
    let mut values = BTreeMap::new();
    crate::verify::walk_from_metadata(
        roots.iter().map(|&id| (Kind::Commit, id)).collect(),
        |kind, id| register_inventory(&mut values, kind, id),
        |_| Ok(()),
        |_, _| Ok(()),
        metadata,
    )?;
    Ok(values)
}

fn register_inventory(
    values: &mut BTreeMap<ObjectId, Kind>,
    kind: Kind,
    id: ObjectId,
) -> io::Result<()> {
    match values.entry(id) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(kind);
            Ok(())
        }
        std::collections::btree_map::Entry::Occupied(entry) if kind == *entry.get() => Ok(()),
        std::collections::btree_map::Entry::Occupied(_) => {
            Err(invalid("bundle contains inconsistent object kinds"))
        }
    }
}

fn closure_inventory(
    pool: &crate::pool::LoosePool,
    roots: &[ObjectId],
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    if roots.is_empty() || roots.len() > MAX_COUNT {
        return Err(invalid("bundle root count exceeds work limit"));
    }
    let mut values = BTreeMap::new();
    // All three callers share type, metadata, queue and tree-depth validation.
    crate::verify::walk_in_pool(
        pool,
        roots.iter().map(|&id| (Kind::Commit, id)).collect(),
        |kind, id| register_inventory(&mut values, kind, id),
        check_blob,
    )?;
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
fn local_transfer_budget_message(budget: Option<u64>) -> &'static str {
    if budget.is_some() {
        "filesystem repository transfer exceeds the decoded byte budget"
    } else {
        "bundle payload exceeds 2 GiB budget"
    }
}

fn add_local_transfer_budget(total: &mut u64, bytes: u64, budget: Option<u64>) -> io::Result<()> {
    let next = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("local transfer byte count overflow"))?;
    if next > budget.unwrap_or(MAX_BYTES) {
        return Err(invalid(local_transfer_budget_message(budget)));
    }
    *total = next;
    Ok(())
}

fn add_archive_budget(total: &mut u64, bytes: u64, budget: Option<u64>) -> io::Result<()> {
    let Some(limit) = budget else {
        return add_budget(total, bytes);
    };
    let next = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("bundle byte count overflow"))?;
    if next > limit {
        return Err(invalid("native archive exceeds the decoded byte budget"));
    }
    *total = next;
    Ok(())
}

pub(crate) fn add_budget(total: &mut u64, bytes: u64) -> io::Result<()> {
    *total = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("bundle byte count overflow"))?;
    if *total > MAX_BYTES {
        return Err(invalid("bundle payload exceeds 2 GiB budget"));
    }
    Ok(())
}
pub(crate) struct HashWriter<W> {
    target: W,
    pub(crate) hash: blake3::Hasher,
}
impl<W> HashWriter<W> {
    pub(crate) fn new(target: W) -> Self {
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
pub(crate) struct HashReader<R> {
    pub(crate) source: R,
    pub(crate) hash: blake3::Hasher,
}
impl<R> HashReader<R> {
    pub(crate) fn new(source: R) -> Self {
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

#[cfg(test)]
mod inventory_benchmark {
    use super::*;
    use crate::format::{Commit, Identity, Mode, TreeEntry};
    use std::{collections::HashSet, time::Instant};

    fn baseline_inventory(
        repo: &Repository,
        roots: &[ObjectId],
    ) -> io::Result<BTreeMap<ObjectId, Kind>> {
        if roots.is_empty() || roots.len() > MAX_COUNT {
            return Err(invalid("bundle root count exceeds work limit"));
        }
        let mut seen = HashSet::new();
        let mut pending: Vec<_> = roots.iter().map(|&id| (id, Kind::Commit)).collect();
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
        crate::verify::walk(
            repo,
            roots.iter().map(|&id| (Kind::Commit, id)).collect(),
            false,
        )?;
        Ok(values)
    }

    #[test]
    fn typed_inventory_preserves_depth_limit_and_exact_records() {
        let root = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(root.path()).unwrap();
        let person = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let make = |root, parents| {
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents,
                    author: person.clone(),
                    committer: person.clone(),
                    message: b"fixture".to_vec(),
                }))
                .unwrap()
        };
        let blob = repo.pool().put_blob(b"file".as_slice(), 4).unwrap();
        let mut tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"f".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap();
        let shallow = make(tree, vec![]);
        for _ in 0..255 {
            tree = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                    name: b"d".to_vec(),
                    mode: Mode::Directory,
                    child: tree,
                }]))
                .unwrap();
        }
        let at_limit = make(tree, vec![shallow]);
        let same = closure_many(&repo, &[shallow, at_limit]).unwrap();
        assert_eq!(
            same,
            baseline_inventory(&repo, &[shallow, at_limit]).unwrap()
        );
        assert_eq!(same.len(), 259);
        let deeper = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"d".to_vec(),
                mode: Mode::Directory,
                child: tree,
            }]))
            .unwrap();
        let exceeds = make(deeper, vec![shallow]);
        assert!(
            closure_many(&repo, &[exceeds, shallow])
                .unwrap_err()
                .to_string()
                .contains("depth 256")
        );
        assert!(baseline_inventory(&repo, &[exceeds, shallow]).is_err());
        let base = crate::verify::capture_local_transfer_base(repo.pool(), shallow).unwrap();
        let accepted =
            crate::verify::local_transfer_extension(repo.pool(), at_limit, &base).unwrap();
        assert_eq!(
            accepted,
            same.into_iter()
                .filter(|(id, _)| !base.inventory().contains_key(id))
                .collect()
        );
        let bad = crate::verify::local_transfer_extension(repo.pool(), exceeds, &base).unwrap_err();
        assert!(bad.to_string().contains("depth 256"));
        let unrelated = make(tree, vec![]);
        assert!(
            crate::verify::local_transfer_extension(repo.pool(), unrelated, &base)
                .unwrap_err()
                .to_string()
                .contains("strict ancestor")
        );
        let wrong_kind = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"x".to_vec(),
                mode: Mode::File,
                child: crate::history::load_commit(&repo, shallow).unwrap().root,
            }]))
            .unwrap();
        let wrong_kind = make(wrong_kind, vec![shallow]);
        assert!(
            crate::verify::local_transfer_extension(repo.pool(), wrong_kind, &base)
                .unwrap_err()
                .to_string()
                .contains("different type")
        );
    }

    #[test]
    #[ignore = "paired complete local transfer on 128- and 8192-commit native histories"]
    fn verified_receiver_frontier_matches_complete_range_transfer() {
        fn original(
            source: &Repository,
            into: &Repository,
            root: ObjectId,
            base: ObjectId,
        ) -> io::Result<(usize, u64)> {
            let mut needed = closure(source, root)?;
            if source.commit_merge_bases(base, root)?.as_slice() != [base] || base == root {
                return Err(invalid(
                    "incremental transfer requires a strict ancestor base",
                ));
            }
            let source_base = closure(source, base)?;
            let into_base = closure_verified(into, base)?;
            if source_base != into_base {
                return Err(invalid("local transfer base inventories differ"));
            }
            needed.retain(|id, _| !source_base.contains_key(id));
            let mut bytes = 0;
            copy_local_records(
                source.pool(),
                &mut into.pool().record_population(),
                needed.iter(),
                |n| add_local_transfer_budget(&mut bytes, n, None),
            )?;
            let mut received = closure(into, root)?;
            received.retain(|id, _| !into_base.contains_key(id));
            assert_eq!(received, needed);
            Ok((needed.len(), bytes))
        }
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        for name in ["source", "original", "frontier"] {
            fs::create_dir(temp.path().join(name)).unwrap();
        }
        let master = Repository::initialize(&temp.path().join("source")).unwrap();
        let original_receiver = Repository::initialize(&temp.path().join("original")).unwrap();
        let new_receiver = Repository::initialize(&temp.path().join("frontier")).unwrap();
        let person = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let make_tree = |label: &str, common| {
            let blob = master
                .pool()
                .put_blob(label.as_bytes(), label.len() as u64)
                .unwrap();
            master
                .pool()
                .put_metadata(&MetadataObject::Tree(vec![
                    TreeEntry {
                        name: b"common".to_vec(),
                        mode: Mode::File,
                        child: common,
                    },
                    TreeEntry {
                        name: b"edit".to_vec(),
                        mode: Mode::File,
                        child: blob,
                    },
                ]))
                .unwrap()
        };
        let make_commit = |tree, parents, index: usize| {
            master
                .pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    root: tree,
                    parents,
                    author: person.clone(),
                    committer: person.clone(),
                    message: index.to_string().into_bytes(),
                    git_witness: None,
                }))
                .unwrap()
        };
        let common = master
            .pool()
            .put_blob(b"retained common".as_slice(), 15)
            .unwrap();
        let mut parent = None;
        for (start, end) in [(0usize, 128usize), (128, 8192)] {
            for i in start..end {
                parent = Some(make_commit(
                    make_tree(&format!("historical revision {i}"), common),
                    parent.into_iter().collect(),
                    i,
                ));
            }
            let base = parent.unwrap();
            copy_local_objects(&master, &original_receiver, base, None).unwrap();
            copy_local_objects(&master, &new_receiver, base, None).unwrap();
            for round in 0..5 {
                let next = make_commit(
                    make_tree(&format!("successor for pair {end}:{round}"), common),
                    vec![base],
                    round,
                );
                let candidate = || {
                    let start = Instant::now();
                    let receipt =
                        copy_local_objects(&master, &new_receiver, next, Some(base)).unwrap();
                    (
                        start.elapsed().as_micros(),
                        (receipt.objects, receipt.payload_bytes),
                    )
                };
                let baseline = || {
                    let start = Instant::now();
                    let receipt = original(&master, &original_receiver, next, base).unwrap();
                    (start.elapsed().as_micros(), receipt)
                };
                let (a, b) = if round % 2 == 0 {
                    (baseline(), candidate())
                } else {
                    let b = candidate();
                    (baseline(), b)
                };
                assert_eq!(a.1, b.1);
                let expected = closure_verified(&master, next).unwrap();
                assert_eq!(
                    closure_verified(&original_receiver, next).unwrap(),
                    expected
                );
                assert_eq!(closure_verified(&new_receiver, next).unwrap(), expected);
                println!(
                    "{}",
                    serde_json::json!({
                        "base_commits":end,"pair":round,"original_us":a.0,"frontier_us":b.0,
                        "exact_objects":a.1.0,"exact_payload_bytes":a.1.1,"deep_destination_inventory_equal":true
                    })
                );
            }
        }
    }

    #[test]
    #[ignore = "warm durable native emission timing"]
    fn complete_emission_comparison() {
        let parent = std::env::var_os("RAVEL_INVENTORY_BENCH_DIR").expect("benchmark parent");
        let fixture = tempfile::tempdir_in(parent).unwrap();
        let repo = Repository::initialize(fixture.path()).unwrap();
        let person = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        println!("records,bytes_per_record,round,shallow_then_emit_us,full_emission_us");
        for (records, size) in [(4096u32, 1024usize), (128, 65536)] {
            let mut payload = vec![0; size];
            let mut tree = Vec::new();
            for n in 0..records {
                payload[..4].copy_from_slice(&n.to_le_bytes());
                let child = repo
                    .pool()
                    .put_blob(payload.as_slice(), size as u64)
                    .unwrap();
                tree.push(TreeEntry {
                    name: format!("file-{n:05}").into_bytes(),
                    mode: Mode::File,
                    child,
                });
            }
            let root = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(tree))
                .unwrap();
            let commit = repo
                .pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents: vec![],
                    author: person.clone(),
                    committer: person.clone(),
                    message: b"fixture".to_vec(),
                }))
                .unwrap();
            let emit = |baseline: bool| {
                let start = Instant::now();
                let output = fixture.path().join("complete.ravel");
                if baseline {
                    let mut staged = tempfile::NamedTempFile::new_in(fixture.path()).unwrap();
                    let objects = closure_many(&repo, &[commit]).unwrap();
                    let mut writer = HashWriter::new(staged.as_file_mut());
                    writer.write_all(MAGIC).unwrap();
                    writer.write_all(repo.info().id.as_bytes()).unwrap();
                    writer.write_all(&commit.0).unwrap();
                    writer
                        .write_all(&(objects.len() as u32).to_le_bytes())
                        .unwrap();
                    write_records(&repo, &objects, &mut writer, &mut 0).unwrap();
                    let sum = writer.hash.finalize();
                    staged.as_file_mut().write_all(sum.as_bytes()).unwrap();
                    staged.as_file().sync_all().unwrap();
                    staged.persist_noclobber(&output).unwrap();
                    #[cfg(unix)]
                    File::open(fixture.path()).unwrap().sync_all().unwrap();
                } else {
                    repo.write_bundle(&Revision::Commit(commit), &output)
                        .unwrap();
                }
                let elapsed = start.elapsed().as_micros();
                let data = fs::read(&output).unwrap();
                fs::remove_file(output).unwrap();
                (elapsed, blake3::hash(&data))
            };
            assert_eq!(emit(true).1, emit(false).1);
            for round in 0..8 {
                let (old, new) = if round % 2 == 0 {
                    (emit(true), emit(false))
                } else {
                    let new = emit(false);
                    (emit(true), new)
                };
                assert_eq!(old.1, new.1);
                println!("{records},{size},{round},{},{}", old.0, new.0);
            }
        }
    }

    #[test]
    #[ignore = "contained physical inventory timing"]
    fn inventory_comparison() {
        let parent =
            std::env::var_os("RAVEL_INVENTORY_BENCH_DIR").expect("explicit benchmark parent");
        let fixture = tempfile::tempdir_in(parent).unwrap();
        let repo = Repository::initialize(fixture.path()).unwrap();
        let person = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let mut blobs = Vec::new();
        for i in 0..1024u32 {
            blobs.push(repo.pool().put_blob(i.to_le_bytes().as_slice(), 4).unwrap());
        }
        let mut heads = Vec::new();
        for n in 0..96usize {
            let tree = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(
                    (0..128)
                        .map(|j| TreeEntry {
                            name: format!("file-{j:04}").into_bytes(),
                            mode: Mode::File,
                            child: blobs[(n * 11 + j) % blobs.len()],
                        })
                        .collect(),
                ))
                .unwrap();
            let id = repo
                .pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root: tree,
                    parents: heads.last().copied().into_iter().collect(),
                    author: person.clone(),
                    committer: person.clone(),
                    message: format!("revision {n}").into_bytes(),
                }))
                .unwrap();
            heads.push(id);
        }
        let roots = [heads[96 - 1], heads[73], heads[52]];
        let expected = baseline_inventory(&repo, &roots).unwrap();
        println!("round,objects,duplicate_walk_us,fused_walk_us");
        for round in 0..6 {
            let old = || {
                let t = Instant::now();
                let v = baseline_inventory(&repo, &roots).unwrap();
                let time = t.elapsed().as_micros();
                assert_eq!(v, expected);
                time
            };
            let new = || {
                let t = Instant::now();
                let v = closure_many(&repo, &roots).unwrap();
                let time = t.elapsed().as_micros();
                assert_eq!(v, expected);
                time
            };
            let (old, new) = if round % 2 == 0 {
                (old(), new())
            } else {
                let fast = new();
                (old(), fast)
            };
            println!("{round},{},{old},{new}", expected.len());
        }
    }
}

#[cfg(test)]
mod restore_publication_tests {
    use super::*;
    use crate::format::Identity;
    use std::process::Command;

    fn archive_fixture(root: &Path) -> (std::path::PathBuf, ObjectId) {
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        fs::write(source.join("exact"), b"recovery payload").unwrap();
        repo.stage_files(vec!["exact".parse().unwrap()]).unwrap();
        let id = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"owner".to_vec(),
                    email: b"owner@example.test".to_vec(),
                    seconds: 0,
                    offset_minutes: 0,
                },
                b"retained archive".to_vec(),
            )
            .unwrap();
        let archive = root.join("full.bundle");
        repo.write_bundle(&Revision::Commit(id), &archive).unwrap();
        (archive, id)
    }

    #[test]
    fn restore_cut_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_BUNDLE_DIR") else {
            return;
        };
        let root = Path::new(&path);
        restore(&root.join("full.bundle"), &root.join("cut-destination")).unwrap();
        panic!("expected a real process cut before publishing the bundle");
    }

    #[test]
    fn process_cut_never_exposes_a_partial_bundle_or_allows_ordinary_init() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (archive, exact) = archive_fixture(root);
        let dest = root.join("cut-destination");
        let cut = |point: &str| {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "bundle::restore_publication_tests::restore_cut_child",
                ])
                .env("RAVEL_TEST_BUNDLE_DIR", root)
                .env("RAVEL_TEST_BUNDLE_CUT", point)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(81));
            assert!(Repository::open(&dest).is_err());
        };
        cut("before-ready");
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            assert!(!dest.exists());
            cut("before-directory");
            assert!(!dest.exists());
            assert_eq!(restore(&archive, &dest).unwrap().commit, exact.to_string());
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            assert!(Repository::initialize(&dest).is_err());
            let retry = root.join("retry-destination");
            assert_eq!(restore(&archive, &retry).unwrap().commit, exact.to_string());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn a_late_directory_claim_never_gets_replaced_by_bundle_restore() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (archive, _) = archive_fixture(root);
        for occupied in [false, true] {
            let into = root.join(format!("already-taken-{occupied}"));
            let error = restore_with(&archive, &into, || {
                fs::create_dir(&into).unwrap();
                if occupied {
                    fs::write(into.join("owner"), b"do not replace").unwrap();
                }
            })
            .unwrap_err();
            assert!(
                matches!(
                    error.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
                ),
                "{error}"
            );
            if occupied {
                assert_eq!(fs::read(into.join("owner")).unwrap(), b"do not replace");
            } else {
                assert_eq!(fs::read_dir(&into).unwrap().count(), 0);
            }
            assert!(Repository::open(&into).is_err());
        }
    }
}

#[cfg(test)]
mod parallel_clone_tests {
    use super::*;

    #[test]
    fn project_private_copy_charges_prior_components_before_installing_bytes() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let source = LoosePool::open(&src).unwrap();
        let destination = LoosePool::open(&dst).unwrap();
        let payload = b"additional component payload";
        let id = source
            .put_blob(payload.as_slice(), payload.len() as u64)
            .unwrap();
        let records = BTreeMap::from([(id, Kind::Blob)]);
        let mut total = MAX_BYTES - (payload.len() as u64 - 1);
        assert!(
            copy_private_pool_records_with_budget(
                &source,
                &destination,
                &records,
                &mut total,
                None
            )
            .is_err()
        );
        assert!(!destination.contains_record(id).unwrap());
        assert_eq!(total, MAX_BYTES - (payload.len() as u64 - 1));
        total -= 1;
        copy_private_pool_records_with_budget(&source, &destination, &records, &mut total, None)
            .unwrap();
        assert_eq!(total, MAX_BYTES);
        assert_eq!(
            destination.verified_blob_length(id).unwrap(),
            payload.len() as u64
        );
    }

    #[test]
    fn private_copy_workers_share_exact_inventory_and_refuse_wrong_source_bytes() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("from");
        let to = t.path().join("to");
        let refused = t.path().join("refused");
        for root in [&from, &to, &refused] {
            fs::create_dir(root).unwrap();
        }
        let source = Repository::initialize(&from).unwrap();
        let destination = Repository::initialize(&to).unwrap();
        let incomplete = Repository::initialize(&refused).unwrap();
        let mut needed = BTreeMap::new();
        let mut expected = 0u64;
        let mut last_blob = None;
        for n in 0..530 {
            let body = format!("distinct local record {n}");
            let id = source
                .pool()
                .put_blob(body.as_bytes(), body.len() as u64)
                .unwrap();
            needed.insert(id, Kind::Blob);
            expected += body.len() as u64;
            last_blob = Some(id);
        }
        let tree = MetadataObject::Tree(Vec::new());
        let tree_id = source.pool().put_metadata(&tree).unwrap();
        needed.insert(tree_id, Kind::Tree);
        expected += tree.canonical().unwrap().len() as u64;
        assert_eq!(
            populate_private_clone(
                source.pool(),
                destination.pool(),
                &needed,
                4,
                0,
                PrivateRecordScope::All,
                Some(expected),
            )
            .unwrap(),
            expected
        );
        for (&id, &kind) in &needed {
            if kind == Kind::Blob {
                destination.pool().verify_blob(id).unwrap();
            } else {
                assert_eq!(
                    destination
                        .pool()
                        .get_metadata(id, kind)
                        .unwrap()
                        .canonical()
                        .unwrap(),
                    tree.canonical().unwrap()
                );
            }
        }

        let over_budget = populate_private_clone(
            source.pool(),
            incomplete.pool(),
            &needed,
            4,
            0,
            PrivateRecordScope::All,
            Some(expected - 1),
        )
        .unwrap_err();
        assert!(over_budget.to_string().contains("decoded byte budget"));

        let broken = last_blob.unwrap().to_string();
        let payload = from
            .join(".ravel/pool/objects")
            .join(&broken[..2])
            .join(&broken[2..]);
        fs::write(payload, b"wrong physical bytes in a disposable fixture").unwrap();
        assert!(
            populate_private_clone(
                source.pool(),
                incomplete.pool(),
                &needed,
                4,
                0,
                PrivateRecordScope::All,
                None,
            )
            .is_err()
        );
        assert_eq!(
            incomplete.read_branch(&"main".parse().unwrap()).unwrap(),
            None
        );
    }
}

#[cfg(test)]
mod compact_bundle_tests {
    use super::*;
    use crate::format::Identity;

    fn fixture(root: &Path) -> (Repository, crate::refs::BranchName, Identity) {
        let from = root.join("source");
        fs::create_dir(&from).unwrap();
        let repo = Repository::initialize(&from).unwrap();
        let main = "main".parse().unwrap();
        let author = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        (repo, main, author)
    }

    #[test]
    fn compact_bundle_wraps_the_exact_native_stream_and_restores_a_thin_chain() {
        let t = tempfile::tempdir().unwrap();
        let (repo, branch, author) = fixture(t.path());
        let file = repo.info().root.join("data");
        fs::write(&file, vec![b'q'; 1 << 20]).unwrap();
        repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
        let old = Revision::Commit(
            repo.commit_staged(&branch, author.clone(), b"base".to_vec())
                .unwrap(),
        );
        let raw = t.path().join("raw");
        let compact = t.path().join("compact");
        let again = t.path().join("same");
        let full = repo.write_bundle(&old, &raw).unwrap();
        let wrapped = repo
            .write_compact_bundle_from(&old, None, &compact)
            .unwrap();
        repo.write_compact_bundle_from(&old, None, &again).unwrap();
        assert_eq!(fs::read(&compact).unwrap(), fs::read(&again).unwrap());
        assert_eq!(
            serde_json::to_value(&wrapped).unwrap(),
            serde_json::to_value(&full).unwrap()
        );
        assert!(fs::metadata(&compact).unwrap().len() < fs::metadata(&raw).unwrap().len() / 10);
        let mut decoded = Vec::new();
        compact::Input::open(File::open(&compact).unwrap(), compact::REVISION)
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap();
        assert!(decoded == fs::read(&raw).unwrap());
        assert!(
            repo.write_compact_bundle_from(&old, None, &compact)
                .is_err()
        );

        fs::write(file, b"increment retained separately").unwrap();
        repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
        let head = repo
            .commit_staged(&branch, author, b"increment".to_vec())
            .unwrap();
        let thin = t.path().join("thin");
        let thin_raw = t.path().join("thin-raw");
        let receipt = repo
            .write_compact_bundle_from(&Revision::Commit(head), Some(&old), &thin)
            .unwrap();
        let normal = repo
            .write_bundle_from(&Revision::Commit(head), Some(&old), &thin_raw)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&receipt).unwrap(),
            serde_json::to_value(&normal).unwrap()
        );
        let restored = t.path().join("restored");
        restore(&compact, &restored).unwrap();
        let receiver = Repository::open(&restored).unwrap();
        let tracking = "tracking".parse().unwrap();
        assert_eq!(
            receiver
                .receive_bundle(&thin, &tracking, None)
                .unwrap()
                .commit,
            head.to_string()
        );
        assert_eq!(receiver.read_branch(&tracking).unwrap(), Some(head));
        assert_ne!(receiver.read_branch(&branch).unwrap(), Some(head));
        let proof =
            crate::backup_verify::verify_repository_chain(&compact, &[&thin], None).unwrap();
        assert_eq!(proof.increments[0].commit, head.to_string());
        receiver.verify(true).unwrap();
    }

    #[test]
    fn backup_chain_diagnostics_identify_the_exact_failed_stage_and_clean_scratch() {
        let t = tempfile::tempdir().unwrap();
        let (repo, branch, author) = fixture(t.path());
        let file = repo.info().root.join("data");
        let mut revisions = Vec::new();
        for n in 0..3 {
            fs::write(&file, format!("chain content {n}")).unwrap();
            repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
            let id = repo
                .commit_staged(&branch, author.clone(), format!("commit {n}").into_bytes())
                .unwrap();
            revisions.push(Revision::Commit(id));
        }
        let base = t.path().join("base.ravel");
        let first = t.path().join("first.delta");
        let second = t.path().join("second.delta");
        repo.write_compact_bundle_from(&revisions[0], None, &base)
            .unwrap();
        repo.write_bundle_from(&revisions[1], Some(&revisions[0]), &first)
            .unwrap();
        let expected = repo
            .write_compact_bundle_from(&revisions[2], Some(&revisions[1]), &second)
            .unwrap();
        let work = t.path().join("verify-scratch");
        fs::create_dir(&work).unwrap();
        let verified =
            crate::backup_verify::verify_repository_chain(&base, &[&first, &second], Some(&work))
                .unwrap();
        assert_eq!(verified.increments.len(), 2);
        assert_eq!(verified.increments[1].commit, expected.commit);
        let bytes = fs::read(&second).unwrap();
        let bad = t.path().join("late-damaged.delta");
        fs::write(&bad, &bytes[..bytes.len() - 1]).unwrap();
        let rejected =
            crate::backup_verify::verify_repository_chain(&base, &[&first, &bad], Some(&work))
                .unwrap_err();
        assert!(rejected.to_string().contains("increment 2 of 2"));
        assert!(rejected.to_string().contains("late-damaged.delta"));
        assert!(fs::read_dir(&work).unwrap().next().is_none());
        let rejected = crate::backup_verify::verify_repository_chain(&bad, &[&first], Some(&work))
            .unwrap_err();
        assert!(rejected.to_string().contains("base archive"));
        assert!(rejected.to_string().contains("late-damaged.delta"));
        assert!(fs::read_dir(&work).unwrap().next().is_none());
        assert_eq!(fs::read(&second).unwrap(), bytes);
    }

    #[test]
    fn compact_bundle_refuses_outer_and_inner_damage_before_publication() {
        let t = tempfile::tempdir().unwrap();
        let (repo, branch, author) = fixture(t.path());
        fs::write(repo.info().root.join("data"), b"verified payload").unwrap();
        repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
        repo.commit_staged(&branch, author, b"exact".to_vec())
            .unwrap();
        let valid = t.path().join("valid");
        let raw = t.path().join("raw");
        repo.write_compact_bundle_from(&Revision::Current, None, &valid)
            .unwrap();
        repo.write_bundle(&Revision::Current, &raw).unwrap();
        let compact_bytes = fs::read(valid).unwrap();
        let second_frame = zstd::stream::encode_all(&b""[..], 3).unwrap();
        let mut outer_extra = compact_bytes.clone();
        outer_extra.extend_from_slice(b"trailing outside frame");
        let mut two_frames = compact_bytes.clone();
        two_frames.extend_from_slice(&second_frame);
        let mut inner_bad = fs::read(raw).unwrap();
        *inner_bad.last_mut().unwrap() ^= 1;
        let inner = t.path().join("invalid-inner");
        let mut file = File::create(&inner).unwrap();
        let mut encoder = compact::start(&mut file).unwrap();
        encoder.write_all(&inner_bad).unwrap();
        encoder.finish().unwrap();
        drop(file);
        let mut checksum = compact_bytes.clone();
        *checksum.last_mut().unwrap() ^= 1;
        for (name, bytes) in [
            (
                "outer-truncated",
                compact_bytes[..compact_bytes.len() - 1].to_vec(),
            ),
            ("outer-extra", outer_extra),
            ("second-frame", two_frames),
            ("bad-inner", fs::read(inner).unwrap()),
            ("outer-checksum", checksum),
        ] {
            let archive = t.path().join(name);
            fs::write(&archive, bytes).unwrap();
            let destination = t.path().join(format!("{name}-destination"));
            assert!(restore(&archive, &destination).is_err(), "{name}");
            assert!(Repository::open(&destination).is_err());
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            assert!(!destination.exists(), "{name}");
        }
    }
}

#[cfg(test)]
mod parallel_ingest_tests {
    use super::*;
    use crate::{format::Identity, object::blob_id};

    #[test]
    fn parallel_ingest_joins_buffered_and_streamed_records_and_refuses_wrong_bytes() {
        let t = tempfile::tempdir().unwrap();
        let intact = t.path().join("intact");
        let refuse = t.path().join("refuse");
        fs::create_dir(&intact).unwrap();
        fs::create_dir(&refuse).unwrap();
        let good_pool = crate::pool::LoosePool::open(&intact).unwrap();
        let bad_pool = crate::pool::LoosePool::open(&refuse).unwrap();
        let mut bodies = BTreeMap::new();
        for n in 0..520 {
            let bytes = format!("queued exact record {n}").into_bytes();
            bodies.insert(blob_id(&bytes), (Kind::Blob, bytes));
        }
        let large = vec![7; 1 << 20];
        bodies.insert(blob_id(&large), (Kind::Blob, large));
        let tree = MetadataObject::Tree(Vec::new());
        bodies.insert(tree.id().unwrap(), (Kind::Tree, tree.canonical().unwrap()));
        let mut encoded = Vec::new();
        let mut wrong_byte = None;
        for (&id, (kind, bytes)) in &bodies {
            record(&mut encoded, id, *kind, bytes.len() as u64).unwrap();
            if *kind == Kind::Blob && bytes.len() < 1024 {
                wrong_byte = Some(encoded.len());
            }
            encoded.extend_from_slice(bytes);
        }
        let expected: BTreeMap<_, _> = bodies.iter().map(|(&id, (kind, _))| (id, *kind)).collect();
        let mut total = 0;
        let objects = read_private_records_parallel(
            &good_pool,
            bodies.len(),
            &mut encoded.as_slice(),
            &mut total,
            4,
            None,
        )
        .unwrap();
        assert_eq!(objects, expected);
        assert_eq!(
            total,
            bodies
                .values()
                .map(|(_, bytes)| bytes.len() as u64)
                .sum::<u64>()
        );
        for (&id, (kind, _)) in &bodies {
            if *kind == Kind::Blob {
                good_pool.verify_blob(id).unwrap();
            } else {
                good_pool.get_metadata(id, *kind).unwrap();
            }
        }
        encoded[wrong_byte.unwrap()] ^= 1;
        assert!(
            read_private_records_parallel(
                &bad_pool,
                bodies.len(),
                &mut encoded.as_slice(),
                &mut 0,
                4,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn wide_compact_restore_keeps_exact_receipt_and_never_publishes_a_damaged_frame() {
        let t = tempfile::tempdir().unwrap();
        let source = t.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let mut files = Vec::new();
        for n in 0..515 {
            let name = format!("file-{n:04}");
            fs::write(source.join(&name), name.as_bytes()).unwrap();
            files.push(name.parse().unwrap());
        }
        fs::write(source.join("large"), vec![46; 1 << 20]).unwrap();
        files.push("large".parse().unwrap());
        repo.stage_files(files).unwrap();
        let branch = "main".parse().unwrap();
        let head = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"A".to_vec(),
                    email: b"a@example.test".to_vec(),
                    seconds: 2,
                    offset_minutes: 0,
                },
                b"wide content".to_vec(),
            )
            .unwrap();
        let input = t.path().join("full.bundle");
        let receipt = repo
            .write_compact_bundle_from(&Revision::Commit(head), None, &input)
            .unwrap();
        let cut = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bundle::restore_publication_tests::restore_cut_child",
            ])
            .env("RAVEL_TEST_BUNDLE_DIR", t.path())
            .env("RAVEL_TEST_BUNDLE_CUT", "before-ready")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        let cut_destination = t.path().join("cut-destination");
        assert!(Repository::open(&cut_destination).is_err());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(!cut_destination.exists());
        let recovered = t.path().join("recovered");
        let result = restore(&input, &recovered).unwrap();
        assert_eq!(result.objects, 518);
        assert_eq!(result.objects, receipt.objects);
        assert_eq!(result.payload_bytes, receipt.payload_bytes);
        let local = Repository::open(&recovered).unwrap();
        assert_eq!(local.read_branch(&branch).unwrap(), Some(head));
        assert_eq!(local.verify(true).unwrap().objects.blobs, 516);
        let mut bytes = fs::read(&input).unwrap();
        bytes.pop().unwrap();
        let damaged = t.path().join("damaged");
        fs::write(&damaged, bytes).unwrap();
        let refused = t.path().join("refused");
        assert!(restore(&damaged, &refused).is_err());
        assert!(Repository::open(&refused).is_err());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(!refused.exists());
    }
}
