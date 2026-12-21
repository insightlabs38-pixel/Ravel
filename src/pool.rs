mod metadata_pack;
pub use crate::pack_catalog::{
    Attachment as PackAttachment, PackRelayout, PackRelayoutLimits, PackRelayoutPreview,
    StagedPacks,
};
use crate::{
    format::{Kind, MetadataObject, payload_id},
    object::{BLOB_KIND, ObjectId, blob_hasher, blob_id},
    pack_catalog::{self, Catalog},
};
pub use metadata_pack::GroupedMetadataStorage;
pub(crate) use metadata_pack::{
    MAX_METADATA_GROUPS, MetadataGroupLayout, MetadataIngest,
    check_group_catalog as check_metadata_group_catalog, numbered_name as metadata_group_name,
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
const MANAGED_BLOB_STAGE: u64 = 16 << 20;
const MAX_METADATA: u64 = 64 << 20;
const RAW: u8 = 0;
const ZSTD: u8 = 1;

/// An independently located, trusted local loose-object directory.
/// No mutation of a published object and no destructive collection are provided.
pub struct LoosePool {
    objects: PathBuf,
    catalog: Catalog,
    _maintenance: Option<std::sync::Arc<crate::shared_pool::maintenance::SharedLease>>,
    metadata_pack: std::sync::OnceLock<metadata_pack::MetadataPacks>,
}

#[cfg(all(feature = "s3", target_os = "linux"))]
pub(crate) struct TemporaryBlobBank {
    pool: LoosePool,
    _owner: tempfile::TempDir,
}

#[cfg(all(feature = "s3", target_os = "linux"))]
impl TemporaryBlobBank {
    pub(crate) fn new(parent: &Path) -> io::Result<Self> {
        let owner = tempfile::tempdir_in(parent)?;
        let pool = LoosePool::open(owner.path())?;
        Ok(Self {
            pool,
            _owner: owner,
        })
    }

    pub(crate) fn pool(&self) -> &LoosePool {
        &self.pool
    }
}

/// Shared record decoder input. Immediate mode is mandatory for every live
/// pool. A fresh restore may defer directory barriers while its owning
/// repository is still locked and has no READY marker.
pub(crate) struct RecordPopulation<'a> {
    pool: &'a LoosePool,
    publication: Publication,
}

enum Publication {
    Immediate,
    Provisional(Box<[bool; 256]>),
}

impl Publication {
    fn immediate(&self) -> bool {
        matches!(self, Self::Immediate)
    }

    fn barrier(&mut self, id: ObjectId, shard: &Path) -> io::Result<()> {
        match self {
            Self::Immediate => sync_dir(shard),
            Self::Provisional(touched) => {
                touched[usize::from(id.0[0])] = true;
                Ok(())
            }
        }
    }
}

impl RecordPopulation<'_> {
    /// Keep private streamed intermediates on the selected object pool's
    /// filesystem, not an unrelated or possibly RAM-backed system temp.
    pub(crate) fn scratch_blob_file(&self) -> io::Result<std::fs::File> {
        tempfile::tempfile_in(self.pool.root())
    }

    pub(crate) fn put_blob(
        &mut self,
        source: impl Read,
        len: u64,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.pool
            .put_blob_with_id(source, len, Some(expected), &mut self.publication)
    }

    pub(crate) fn copy_exact_blob(
        &mut self,
        source: &LoosePool,
        expected: ObjectId,
        budget: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        match source.open_object(expected) {
            Ok(mut file) => {
                let (_, decoded, _) = envelope(&mut file, Kind::Blob, MAX_BLOB)?;
                budget(decoded)?;
                self.put_blob(file, decoded, expected)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                source.with_pack(expected, error, |pack| {
                    pack.feed_record(expected, |decoded, payload| {
                        budget(decoded)?;
                        self.put_blob(payload, decoded, expected).map(|_| ())
                    })
                })?;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Live filesystem exchanges need not create a loose shadow over a
    /// verified packed destination. Preserve the incoming source proof and
    /// its original decoded charge even when no bytes need to be written.
    pub(crate) fn copy_local_blob_preserving_pack(
        &mut self,
        source: &LoosePool,
        expected: ObjectId,
        budget: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.pool.contains_loose_record(expected)? {
            return self.copy_exact_blob(source, expected, budget);
        }
        let Some(pack) = self.pool.catalog.lookup(self.pool.root(), expected)? else {
            return self.copy_exact_blob(source, expected, budget);
        };
        let retained = pack
            .record_length(expected)
            .map_err(pack_catalog::authority_error)?;
        source.copy_framed_blob(expected, &mut io::sink(), |length, _| {
            budget(length)?;
            if length != retained {
                return invalid("source Blob length does not match its retained receiver pack");
            }
            Ok(())
        })?;
        pack.copy_blob(expected, &mut io::sink())
            .map_err(pack_catalog::authority_error)
    }

    /// Install an already complete record from a private, owned patch
    /// scratch pool on the destination volume. The proof is rechecked before
    /// introducing a live name. Existing immutable names are not replaced.
    pub(crate) fn install_private_patch_blob(
        &mut self,
        scratch: &LoosePool,
        expected: ObjectId,
    ) -> io::Result<()> {
        if scratch.root().parent() != Some(self.pool.root()) {
            return invalid("patch scratch must reside under the receiving pool");
        }
        let mut input = scratch.open_object(expected)?;
        let (_, length, _) = envelope(&mut input, Kind::Blob, MAX_BLOB)?;
        verify_blob_body(&mut input, expected, length, &mut io::sink())?;
        drop(input);
        let (_, from) = scratch.location(expected);
        let (shard, into) = self.pool.location(expected);
        ensure_directory(&shard)?;
        match fs::hard_link(from, into) {
            Ok(()) => self.publication.barrier(expected, &shard),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let mut existing = self.pool.open_object(expected)?;
                verify_blob_bytes(&mut existing, expected, Some(length), &mut io::sink())?;
                self.publication.barrier(expected, &shard)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::CrossesDevices
                ) =>
            {
                self.copy_exact_blob(scratch, expected, |_| Ok(()))
            }
            Err(error) => Err(error),
        }
    }

    /// Re-home one uniquely selected Blob from an owned disposable bank.
    /// Neither physical pool is published while a second name can exist.
    /// The destination independently checks the full native bytes.
    #[cfg(all(feature = "s3", target_os = "linux"))]
    pub(crate) fn take_temporary_blob(
        &mut self,
        source: &TemporaryBlobBank,
        id: ObjectId,
        budget: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.publication.immediate() {
            return invalid("temporary bank transfer requires an unpublished pool");
        }
        let mut file = source.pool.open_object(id)?;
        let (_, length, _) = envelope(&mut file, Kind::Blob, MAX_BLOB)?;
        budget(length)?;
        let (_, from) = source.pool.location(id);
        let (shard, into) = self.pool.location(id);
        ensure_directory(&shard)?;
        match fs::hard_link(&from, &into) {
            Ok(()) => {
                drop(file);
                self.pool.copy_blob_sized(id, length, io::sink())?;
                fs::remove_file(from)?;
                self.publication.barrier(id, &shard)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::CrossesDevices
                ) =>
            {
                // A filesystem may disallow linking. Preserve a verified
                // independent copy, never replace a conflicting destination.
                self.put_blob(file, length, id)?;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn store_imported_blob(
        &mut self,
        source: impl Read,
        len: u64,
    ) -> io::Result<ObjectId> {
        self.pool
            .put_blob_with_id(source, len, None, &mut self.publication)
    }

    pub(crate) fn verified_existing_blob(&self, id: ObjectId) -> io::Result<bool> {
        match self.pool.verify_blob(id) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn store_imported_metadata(
        &mut self,
        object: &MetadataObject,
    ) -> io::Result<ObjectId> {
        self.pool
            .put_metadata_with_id(object, None, &mut self.publication)
    }

    pub(crate) fn put_metadata(
        &mut self,
        object: &MetadataObject,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.pool
            .put_metadata_with_id(object, Some(expected), &mut self.publication)
    }
}

impl LoosePool {
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if crate::shared_pool::maintenance::requires_lease(&root)? {
            return invalid("guarded shared pools must open through their registry");
        }
        let objects = root.join("objects");
        ensure_directory(&objects)?;
        sync_dir(&root)?;
        Ok(Self {
            objects,
            catalog: Catalog::default(),
            _maintenance: None,
            metadata_pack: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn open_existing(root: &Path) -> io::Result<Self> {
        Self::open_existing_with_lease(root, None)
    }

    pub(crate) fn open_existing_with_lease(
        root: &Path,
        lease: Option<std::sync::Arc<crate::shared_pool::maintenance::SharedLease>>,
    ) -> io::Result<Self> {
        if let Some(lease) = &lease {
            if !lease.covers(root)? {
                return invalid("maintenance lease refers to another physical pool");
            }
        } else if crate::shared_pool::maintenance::requires_lease(root)? {
            return invalid("guarded shared pools must open through their registry");
        }
        let objects = root.join("objects");
        if !fs::symlink_metadata(&objects)?.is_dir() {
            return invalid("pool objects path is not an ordinary directory");
        }
        Ok(Self {
            objects,
            catalog: Catalog::default(),
            _maintenance: lease,
            metadata_pack: std::sync::OnceLock::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn catalog_for_tests(&self) -> &Catalog {
        &self.catalog
    }

    pub(crate) fn has_guarded_lease(&self) -> bool {
        self._maintenance.is_some()
    }

    pub(crate) fn root(&self) -> &Path {
        self.objects
            .parent()
            .expect("object directory has pool root")
    }

    pub(crate) fn open_identity(&self) -> io::Result<same_file::Handle> {
        same_file::Handle::from_path(self.root())
    }

    /// Add an explicit verified physical representation. This never deletes
    /// loose records, changes repository refs or requires packed-only storage.
    pub fn attach_blob_pack(&self, source: &Path) -> io::Result<PackAttachment> {
        pack_catalog::install(self.root(), source)
    }

    pub(crate) fn begin_private_restore_pack(&self) -> io::Result<pack_catalog::RestorePack> {
        pack_catalog::RestorePack::begin(self.root())
    }

    /// Inspect or remove only abandoned unpublished staging files. The
    /// staging lease excludes every cooperating attach writer while inspecting.
    pub fn inspect_pack_staging(&self, cleanup: bool) -> io::Result<StagedPacks> {
        pack_catalog::inspect_staging(self.root(), cleanup)
    }

    /// Only inspect/remove unpublished large-Blob stages in the managed
    /// shelf. Never scans or removes any published object or legacy stage.
    pub fn inspect_loose_staging(&self, cleanup: bool) -> io::Result<StagedPacks> {
        pack_catalog::staging::inspect_loose(self.root(), cleanup)
    }

    /// Change only new readers' routing after verifying a combined pack.
    /// Keep every earlier locator and physical copy for open and legacy readers.
    pub fn repack_blobs(
        &self,
        sources: &[ObjectId],
        encoding: crate::blob_pack::PackEncoding,
    ) -> io::Result<PackRelayout> {
        self.repack_blobs_at(sources, encoding, None)
    }

    /// Refuse a guarded repack if its exact preview no longer describes this
    /// pool and encoding's selected routes.
    pub fn repack_blobs_at(
        &self,
        sources: &[ObjectId],
        encoding: crate::blob_pack::PackEncoding,
        expected: Option<ObjectId>,
    ) -> io::Result<PackRelayout> {
        self.repack_blobs_with_limits(sources, encoding, expected, PackRelayoutLimits::default())
    }

    pub fn repack_blobs_with_limits(
        &self,
        sources: &[ObjectId],
        encoding: crate::blob_pack::PackEncoding,
        expected: Option<ObjectId>,
        limits: PackRelayoutLimits,
    ) -> io::Result<PackRelayout> {
        let receipt =
            pack_catalog::relocate(self, self.root(), sources, encoding, expected, limits)?;
        self.catalog.reopen_locator()?;
        Ok(receipt)
    }

    /// Verify the pack sources and size bounds for an additive repack without
    /// registering a replacement or changing any read routes.
    pub fn preview_repack_blobs(
        &self,
        sources: &[ObjectId],
        encoding: crate::blob_pack::PackEncoding,
    ) -> io::Result<PackRelayoutPreview> {
        self.preview_repack_blobs_with_limits(sources, encoding, PackRelayoutLimits::default())
    }

    pub fn preview_repack_blobs_with_limits(
        &self,
        sources: &[ObjectId],
        encoding: crate::blob_pack::PackEncoding,
        limits: PackRelayoutLimits,
    ) -> io::Result<PackRelayoutPreview> {
        pack_catalog::preview_repack(self.root(), sources, encoding, limits)
    }

    fn with_pack<T>(
        &self,
        id: ObjectId,
        missing: io::Error,
        action: impl FnOnce(&crate::blob_pack::LivePack) -> io::Result<T>,
    ) -> io::Result<T> {
        let reader = self.catalog.lookup(self.root(), id)?.ok_or(missing)?;
        action(&reader).map_err(pack_catalog::authority_error)
    }

    pub(crate) fn record_population(&self) -> RecordPopulation<'_> {
        RecordPopulation {
            pool: self,
            publication: Publication::Immediate,
        }
    }

    /// Only for an independent pool beneath a not-ready, locked repository.
    /// Every payload remains individually synced; only directory barriers are
    /// grouped. No usable repository or refs may be published on failure.
    pub(crate) fn populate_provisional<T>(
        &self,
        write: impl FnOnce(&mut RecordPopulation<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let (value, touched) = self.collect_private_population(write)?;
        self.sync_private_population(&touched)?;
        Ok(value)
    }

    /// Collect barriers for an exclusively provisioned private pool. The
    /// caller must complete the union of every worker's directory barriers
    /// before publishing any root. Payload barriers remain in the writer.
    pub(crate) fn collect_private_population<T>(
        &self,
        write: impl FnOnce(&mut RecordPopulation<'_>) -> io::Result<T>,
    ) -> io::Result<(T, Box<[bool; 256]>)> {
        let mut population = RecordPopulation {
            pool: self,
            publication: Publication::Provisional(Box::new([false; 256])),
        };
        let value = write(&mut population)?;
        let Publication::Provisional(touched) = population.publication else {
            return invalid("private writer lost its directory barrier state");
        };
        Ok((value, touched))
    }

    pub(crate) fn sync_private_population(&self, touched: &[bool; 256]) -> io::Result<()> {
        for (n, present) in touched.iter().enumerate() {
            if *present {
                sync_dir(&self.objects.join(format!("{n:02x}")))?;
            }
        }
        sync_dir(&self.objects)
    }

    /// Stream a raw Blob, verify the bytes written, and publish without replacing.
    pub fn put_blob(&self, source: impl Read, len: u64) -> io::Result<ObjectId> {
        self.put_blob_with_id(source, len, None, &mut Publication::Immediate)
    }

    pub(crate) fn put_blob_expected(
        &self,
        source: impl Read,
        len: u64,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.record_population().put_blob(source, len, expected)
    }

    fn put_blob_with_id(
        &self,
        mut source: impl Read,
        len: u64,
        expected: Option<ObjectId>,
        publication: &mut Publication,
    ) -> io::Result<ObjectId> {
        limit(len)?;
        if len <= SMALL_BLOB as u64 {
            return self.put_small_blob(&mut source, len as usize, expected, publication);
        }
        let managed = if len >= MANAGED_BLOB_STAGE {
            pack_catalog::staging::writer_loose(self.root(), &self.objects)?
        } else {
            None
        };
        let (lease, mut staging) = match managed {
            Some((lease, stage)) => (Some(lease), stage),
            None => (None, NamedTempFile::new_in(&self.objects)?),
        };
        let visible_stage = lease
            .as_ref()
            .map(|_| self.root().join(pack_catalog::staging::LOOSE_SHELF));
        staging.write_all(&header(BLOB_KIND, RAW, len, len))?;
        let id = copy_hashed(&mut source, staging.as_file_mut(), len)?;
        require_identity(expected, id)?;
        match self.open_object(id) {
            Ok(mut existing) => {
                // The source was consumed and the existing durable payload
                // must still verify. This temporary copy will never publish;
                // a data flush or verification read of it proves nothing.
                verify_blob_bytes(&mut existing, id, Some(len), &mut io::sink())?;
                staging.close()?;
                if publication.immediate() {
                    sync_dir(visible_stage.as_deref().unwrap_or(&self.objects))?;
                }
                let (shard, _) = self.location(id);
                publication.barrier(id, &shard)?;
                return Ok(id);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        verify_blob_bytes(staging.as_file_mut(), id, None, &mut io::sink())?;
        self.publish(staging, id, Kind::Blob, publication)?;
        if let Some(stage) = visible_stage.filter(|_| publication.immediate()) {
            sync_dir(&stage)?;
        }
        Ok(id)
    }

    fn put_small_blob(
        &self,
        source: &mut impl Read,
        len: usize,
        expected: Option<ObjectId>,
        publication: &mut Publication,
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
                publication.barrier(id, &shard)?;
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
        self.publish_at(staging, id, Kind::Blob, &shard, &path, publication)?;
        Ok(id)
    }

    /// Save a canonically encoded object, choosing Zstd only when it is smaller.
    pub fn put_metadata(&self, object: &MetadataObject) -> io::Result<ObjectId> {
        self.put_metadata_with_id(object, None, &mut Publication::Immediate)
    }

    #[cfg(any(feature = "s3", test))]
    pub(crate) fn put_metadata_expected(
        &self,
        object: &MetadataObject,
        expected: ObjectId,
    ) -> io::Result<ObjectId> {
        self.record_population().put_metadata(object, expected)
    }

    fn put_metadata_with_id(
        &self,
        object: &MetadataObject,
        expected: Option<ObjectId>,
        publication: &mut Publication,
    ) -> io::Result<ObjectId> {
        let payload = object.canonical().map_err(format_error)?;
        let kind = object.kind();
        let id = payload_id(kind, &payload);
        require_identity(expected, id)?;
        self.store_metadata_payload(kind, id, &payload, publication)
    }

    /// A replay commonly rebuilds the same complete directory tree. Check
    /// the existing object itself before omitting a redundant temp write,
    /// preserving both live directory durability barriers.
    pub(crate) fn put_replayed_tree(
        &self,
        entries: Vec<crate::format::TreeEntry>,
    ) -> io::Result<ObjectId> {
        let object = MetadataObject::Tree(entries);
        let payload = object.canonical().map_err(format_error)?;
        let kind = Kind::Tree;
        let id = payload_id(kind, &payload);
        match self.get_metadata(id, kind) {
            Ok(existing) if existing == object => {
                if self
                    .metadata_pack
                    .get()
                    .is_some_and(|pack| pack.kind(id).is_some())
                {
                    return Ok(id);
                }
                let (shard, _) = self.location(id);
                sync_dir(&self.objects)?;
                sync_dir(&shard)?;
                Ok(id)
            }
            Ok(_) => invalid("existing replay tree differs from the requested exact tree"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.store_metadata_payload(kind, id, &payload, &mut Publication::Immediate)
            }
            Err(error) => Err(error),
        }
    }

    fn store_metadata_payload(
        &self,
        kind: Kind,
        id: ObjectId,
        payload: &[u8],
        publication: &mut Publication,
    ) -> io::Result<ObjectId> {
        if let Some(pack) = self.metadata_pack.get().filter(|p| p.kind(id).is_some()) {
            pack.get(id, kind, None)?;
            return Ok(id);
        }
        let (codec, stored) = metadata_payload_encoding(payload)?;
        let mut staging = NamedTempFile::new_in(&self.objects)?;
        staging.write_all(&header(
            kind as u8,
            codec,
            payload.len() as u64,
            stored.len() as u64,
        ))?;
        staging.write_all(&stored)?;
        staging.as_file_mut().sync_all()?;
        staging.as_file_mut().rewind()?;
        read_metadata(staging.as_file_mut(), id, kind)?;
        self.publish(staging, id, kind, publication)?;
        Ok(id)
    }

    pub fn get_metadata(&self, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
        if let Some(pack) = self.metadata_pack.get().filter(|p| p.kind(id).is_some()) {
            return pack.get(id, kind, None);
        }
        read_metadata(&mut self.open_object(id)?, id, kind)
    }

    pub(crate) fn get_walk_metadata(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: &mut MetadataWalkDecoder,
    ) -> io::Result<MetadataObject> {
        self.get_walk_metadata_sized(id, kind, decoder)
            .map(|(object, _)| object)
    }

    pub(crate) fn get_walk_metadata_sized(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: &mut MetadataWalkDecoder,
    ) -> io::Result<(MetadataObject, u64)> {
        if let Some(pack) = self.metadata_pack.get().filter(|p| p.kind(id).is_some()) {
            return pack.get_sized(id, kind, Some(decoder));
        }
        let mut file = self.open_object(id)?;
        let wire = file.metadata()?.len();
        read_metadata_range(&mut file, wire, id, kind, Some(decoder))
    }

    pub(crate) fn get_tag_or_commit(&self, id: ObjectId) -> io::Result<MetadataObject> {
        if let Some(pack) = self.metadata_pack.get() {
            match pack.kind(id) {
                Some(kind @ (Kind::Commit | Kind::Tag)) => return pack.get(id, kind, None),
                Some(_) => return invalid("tag ref does not name a Commit or Tag"),
                None => (),
            }
        }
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

    pub(crate) fn contains_record(&self, id: ObjectId) -> io::Result<bool> {
        if self
            .metadata_pack
            .get()
            .is_some_and(|pack| pack.kind(id).is_some())
        {
            return Ok(true);
        }
        self.contains_loose_record(id)
    }

    pub(crate) fn contains_loose_record(&self, id: ObjectId) -> io::Result<bool> {
        let (shard, path) = self.location(id);
        match fs::symlink_metadata(&shard) {
            Ok(m) if m.is_dir() => (),
            Ok(_) => return invalid("object location shard is not an ordinary directory"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => Ok(true),
            Ok(_) => invalid("object location is not an ordinary file"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Finish directory durability for verified names observed in a live
    /// pool. Another writer may have linked one just before its own barrier.
    pub(crate) fn flush_verified_shards(
        &self,
        ids: impl IntoIterator<Item = ObjectId>,
    ) -> io::Result<()> {
        let mut touched = [false; 256];
        for id in ids {
            touched[id.0[0] as usize] = true;
        }
        for (shard, hit) in touched.into_iter().enumerate() {
            if hit {
                sync_dir(&self.objects.join(format!("{shard:02x}")))?;
            }
        }
        sync_dir(&self.objects)
    }

    pub(crate) fn verified_blob_length(&self, id: ObjectId) -> io::Result<u64> {
        let mut length = 0;
        self.copy_framed_blob(id, &mut io::sink(), |decoded, _| {
            length = decoded;
            Ok(())
        })?;
        Ok(length)
    }

    pub(crate) fn blob_envelope(&self, id: ObjectId) -> io::Result<()> {
        self.blob_length(id).map(|_| ())
    }

    pub(crate) fn blob_length(&self, id: ObjectId) -> io::Result<u64> {
        match self.open_object(id) {
            Ok(mut file) => envelope(&mut file, Kind::Blob, MAX_BLOB).map(|(_, length, _)| length),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_pack(id, error, |pack| pack.record_length(id))
            }
            Err(error) => Err(error),
        }
    }

    pub fn verify_blob(&self, id: ObjectId) -> io::Result<()> {
        self.copy_blob(id, io::sink())
    }

    /// Bytes written to dst are provisional until this returns successfully.
    /// A workspace caller should use a staging file, not a visible destination.
    pub fn copy_blob(&self, id: ObjectId, mut dst: impl Write) -> io::Result<()> {
        match self.open_object(id) {
            Ok(mut file) => verify_blob_bytes(&mut file, id, None, &mut dst),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_pack(id, error, |pack| pack.copy_blob(id, &mut dst))
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn copy_blob_sized(
        &self,
        id: ObjectId,
        len: u64,
        mut dst: impl Write,
    ) -> io::Result<()> {
        match self.open_object(id) {
            Ok(mut file) => verify_blob_bytes(&mut file, id, Some(len), &mut dst),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_pack(id, error, |pack| {
                    pack.copy_framed(id, &mut dst, |decoded, _| {
                        if len != decoded {
                            return invalid("Blob length does not match expected size");
                        }
                        Ok(())
                    })
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Feed one provisional body to a consumer that verifies its declared ID
    /// and length before using it. Loose and packed records share the exact
    /// decoded body contract; the packed path keeps its file bounds.
    pub(crate) fn feed_provisional_blob<T>(
        &self,
        id: ObjectId,
        consume: impl FnOnce(u64, &mut dyn Read) -> io::Result<T>,
    ) -> io::Result<T> {
        match self.open_object(id) {
            Ok(mut file) => {
                let (_, decoded, _) = envelope(&mut file, Kind::Blob, MAX_BLOB)?;
                let result = consume(decoded, &mut file)?;
                if file.read(&mut [0])? != 0 {
                    return invalid("Blob body has trailing or unconsumed bytes");
                }
                Ok(result)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_pack(id, error, |pack| pack.feed_record(id, consume))
            }
            Err(error) => Err(error),
        }
    }

    /// Examine the envelope, emit an enclosing record header, and stream
    /// verified Blob bytes from the same open file. Output is provisional.
    pub(crate) fn copy_framed_blob<W: Write>(
        &self,
        id: ObjectId,
        dst: &mut W,
        prefix: impl FnOnce(u64, &mut W) -> io::Result<()>,
    ) -> io::Result<()> {
        match self.open_object(id) {
            Ok(mut file) => {
                let (_, decoded, _) = envelope(&mut file, Kind::Blob, MAX_BLOB)?;
                prefix(decoded, dst)?;
                verify_blob_body(&mut file, id, decoded, dst)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_pack(id, error, |pack| pack.copy_framed(id, dst, prefix))
            }
            Err(error) => Err(error),
        }
    }

    fn publish(
        &self,
        staging: NamedTempFile,
        id: ObjectId,
        kind: Kind,
        publication: &mut Publication,
    ) -> io::Result<()> {
        let (shard, path) = self.location(id);
        self.publish_at(staging, id, kind, &shard, &path, publication)
    }

    fn publish_at(
        &self,
        staging: NamedTempFile,
        id: ObjectId,
        kind: Kind,
        shard: &Path,
        path: &Path,
        publication: &mut Publication,
    ) -> io::Result<()> {
        ensure_directory(shard)?;
        if publication.immediate() {
            sync_dir(&self.objects)?;
        }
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
        publication.barrier(id, shard)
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
    let wire = file.metadata()?.len();
    bounded_envelope(file, wire, kind, limit)
}

fn bounded_envelope(
    input: &mut impl Read,
    wire: u64,
    kind: Kind,
    limit: u64,
) -> io::Result<(u8, u64, u64)> {
    let mut raw = [0; HEADER];
    input.read_exact(&mut raw)?;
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
    if wire != stored + HEADER as u64 {
        return invalid("object envelope length does not match its file");
    }
    Ok((codec, decoded, stored))
}

/// Check the physical loose Blob envelope and leave the cursor at its
/// raw body for a downstream writer that verifies the logical ID.
#[cfg(unix)]
pub(crate) fn loose_blob_body_length(file: &mut File) -> io::Result<u64> {
    envelope(file, Kind::Blob, MAX_BLOB).map(|(_, length, _)| length)
}

pub(crate) fn verify_blob_bytes(
    file: &mut File,
    expected: ObjectId,
    length: Option<u64>,
    dst: &mut impl Write,
) -> io::Result<()> {
    let (_, decoded, _) = envelope(file, Kind::Blob, MAX_BLOB)?;
    if length.is_some_and(|want| want != decoded) {
        return invalid("Blob length does not match its declared size");
    }
    verify_blob_body(file, expected, decoded, dst)
}

fn verify_blob_body(
    file: &mut File,
    expected: ObjectId,
    decoded: u64,
    dst: &mut impl Write,
) -> io::Result<()> {
    if copy_hashed(file, dst, decoded)? != expected {
        return invalid("blob bytes do not match their object identity");
    }
    Ok(())
}

fn read_metadata(file: &mut File, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
    read_metadata_impl(file, id, kind, None)
}

/// Reuse only the codec context during a graph walk, never verified object
/// bytes or an identity result. Keep one reusable decoder only for
/// small independent records; wide frames use a fresh context.
#[derive(Default)]
pub(crate) struct MetadataWalkDecoder(Option<zstd::bulk::Decompressor<'static>>);

const WALK_DECODER_PAYLOAD: u64 = 256 * 1024;

fn metadata_decoder() -> io::Result<zstd::bulk::Decompressor<'static>> {
    let mut decoder = zstd::bulk::Decompressor::new()?;
    decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(26))?;
    Ok(decoder)
}

fn read_metadata_impl(
    file: &mut File,
    id: ObjectId,
    kind: Kind,
    walk: Option<&mut MetadataWalkDecoder>,
) -> io::Result<MetadataObject> {
    let wire = file.metadata()?.len();
    read_metadata_range(file, wire, id, kind, walk).map(|(object, _)| object)
}

fn metadata_payload_encoding(payload: &[u8]) -> io::Result<(u8, std::borrow::Cow<'_, [u8]>)> {
    if payload.len() >= 256 {
        let compressed = zstd::bulk::compress(payload, 3)?;
        if compressed.len() < payload.len() {
            return Ok((ZSTD, std::borrow::Cow::Owned(compressed)));
        }
    }
    Ok((RAW, std::borrow::Cow::Borrowed(payload)))
}

fn read_metadata_range(
    reader: &mut impl Read,
    wire: u64,
    id: ObjectId,
    kind: Kind,
    walk: Option<&mut MetadataWalkDecoder>,
) -> io::Result<(MetadataObject, u64)> {
    if kind == Kind::Blob {
        return invalid("use the streaming Blob reader for blob content");
    }
    let (codec, decoded, stored) = bounded_envelope(reader, wire, kind, MAX_METADATA)?;
    let data = crate::io::read_bounded(reader, stored)?;
    if data.len() as u64 != stored {
        return invalid("truncated stored object");
    }
    let payload = if codec == ZSTD {
        let frame = zstd::zstd_safe::find_frame_compressed_size(&data)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Zstd frame"))?;
        if frame != data.len() {
            return invalid("trailing Zstd data");
        }
        if let Some(walk) = walk.filter(|_| decoded <= WALK_DECODER_PAYLOAD) {
            let decoder = match &mut walk.0 {
                Some(decoder) => decoder,
                slot @ None => slot.insert(metadata_decoder()?),
            };
            decoder.decompress(&data, decoded as usize)?
        } else {
            metadata_decoder()?.decompress(&data, decoded as usize)?
        }
    } else {
        data
    };
    if payload.len() as u64 != decoded || payload_id(kind, &payload) != id {
        return invalid("metadata bytes do not match their object identity");
    }
    let object = MetadataObject::decode(kind, &payload).map_err(format_error)?;
    Ok((object, decoded))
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
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_dir(_: &Path) -> io::Result<()> {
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
    fn large_loose_duplicate_verifies_both_input_and_retained_storage() {
        let temporary = tempfile::tempdir().unwrap();
        let repo = crate::repository::Repository::initialize(temporary.path()).unwrap();
        let pool = repo.pool();
        let body = vec![31; SMALL_BLOB + 12345];
        let len = body.len() as u64;
        let expected = pool.put_blob(body.as_slice(), len).unwrap();
        let (_, path) = pool.location(expected);
        let on_disk = fs::read(&path).unwrap();
        assert_eq!(pool.put_blob(body.as_slice(), len).unwrap(), expected);
        assert_eq!(fs::read(&path).unwrap(), on_disk);
        assert!(pool.put_blob(&body[..body.len() - 1], len).is_err());
        let mut longer = body.clone();
        longer.push(17);
        assert!(pool.put_blob(longer.as_slice(), len).is_err());
        let mut changed = body.clone();
        changed[0] ^= 9;
        assert!(
            pool.put_blob_expected(changed.as_slice(), len, expected)
                .is_err()
        );
        let mut data = on_disk;
        data[HEADER + 1] ^= 1;
        fs::write(&path, &data).unwrap();
        assert!(pool.put_blob(body.as_slice(), len).is_err());
        assert_eq!(fs::read(path).unwrap(), data);
    }

    #[test]
    fn replayed_tree_reuses_only_verified_canonical_metadata() {
        use crate::format::{Mode, TreeEntry};
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let blob = pool.put_blob(b"body".as_slice(), 4).unwrap();
        let entries = vec![TreeEntry {
            name: b"old".to_vec(),
            mode: Mode::File,
            child: blob,
        }];
        let tree = MetadataObject::Tree(entries.clone());
        let id = pool.put_metadata(&tree).unwrap();
        assert_eq!(pool.put_replayed_tree(entries.clone()).unwrap(), id);
        assert_eq!(pool.get_metadata(id, Kind::Tree).unwrap(), tree);

        let mut other = entries.clone();
        other[0].name = b"new".to_vec();
        let new = pool.put_replayed_tree(other.clone()).unwrap();
        assert_ne!(new, id);
        assert_eq!(
            pool.get_metadata(new, Kind::Tree).unwrap(),
            MetadataObject::Tree(other)
        );

        let damaged = pool.location(id).1;
        fs::write(&damaged, b"deliberately damaged scratch fixture").unwrap();
        assert!(pool.put_replayed_tree(entries).is_err());
        assert_eq!(
            fs::read(damaged).unwrap(),
            b"deliberately damaged scratch fixture"
        );
    }

    #[test]
    fn metadata_walk_decoder_reads_exact_independent_frames() {
        use crate::format::{Mode, TreeEntry};
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let bytes = b"one exact Blob";
        let blob = pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap();
        let trees: Vec<_> = [129, 20, 8192, 70, 0]
            .into_iter()
            .map(|n| {
                let entries = (0..n)
                    .map(|i| TreeEntry {
                        name: format!("shared-very-long-name-{i:05}").into_bytes(),
                        mode: Mode::File,
                        child: blob,
                    })
                    .collect();
                let tree = MetadataObject::Tree(entries);
                let id = pool.put_metadata(&tree).unwrap();
                (id, tree)
            })
            .collect();
        let mut decoder = MetadataWalkDecoder::default();
        let (id, stock) = &trees[0];
        let path = pool.location(*id).1;
        let original = fs::read(&path).unwrap();
        assert_eq!(original[7], ZSTD);
        assert_eq!(
            pool.get_walk_metadata(*id, Kind::Tree, &mut decoder)
                .unwrap(),
            *stock
        );
        assert!(decoder.0.is_some());

        for (id, tree) in &trees {
            assert_eq!(
                pool.get_walk_metadata(*id, Kind::Tree, &mut decoder)
                    .unwrap(),
                *tree
            );
        }
        assert!(trees[2].1.canonical().unwrap().len() as u64 > WALK_DECODER_PAYLOAD);
        // Substitute an independently valid frame for different canonical bytes.
        // A warmed codec must not make that payload pass the requested identity.
        fs::write(&path, fs::read(pool.location(trees[1].0).1).unwrap()).unwrap();
        let damaged = pool
            .get_walk_metadata(*id, Kind::Tree, &mut decoder)
            .unwrap_err();
        assert_eq!(
            damaged.to_string(),
            pool.get_metadata(*id, Kind::Tree).unwrap_err().to_string()
        );
        fs::write(&path, original).unwrap();
        assert_eq!(
            pool.get_walk_metadata(*id, Kind::Tree, &mut decoder)
                .unwrap(),
            *stock
        );
    }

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

#[cfg(test)]
mod framed_blob_tests {
    use super::*;
    use crate::bundle::HashWriter;
    use std::{hint::black_box, time::Instant};

    #[test]
    fn frame_length_and_verified_payload_match_reference_and_corruption_refuses() {
        let temp = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temp.path()).unwrap();
        for bytes in [Vec::new(), vec![0x21; 4096], vec![0x54; 90_000]] {
            let id = pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap();
            let mut stock = pool.blob_length(id).unwrap().to_le_bytes().to_vec();
            pool.copy_blob(id, &mut stock).unwrap();
            let mut framed = Vec::new();
            pool.copy_framed_blob(id, &mut framed, |len, out| {
                out.write_all(&len.to_le_bytes())
            })
            .unwrap();
            assert_eq!(framed, stock);
        }
        let id = pool.put_blob(b"body".as_slice(), 4).unwrap();
        let path = pool.location(id).1;
        let source = fs::read(&path).unwrap();
        let mut corrupt = source.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        fs::write(&path, corrupt).unwrap();
        let candidate = pool
            .copy_framed_blob(id, &mut io::sink(), |_, _| Ok(()))
            .unwrap_err();
        let stock = pool.copy_blob(id, io::sink()).unwrap_err();
        assert_eq!(candidate.to_string(), stock.to_string());

        fs::write(&path, source).unwrap();
        // A writer that grows the exact already opened file after the prefix
        // cannot make the declared shorter payload succeed.
        let candidate = pool
            .copy_framed_blob(id, &mut io::sink(), |_, _| {
                fs::OpenOptions::new()
                    .append(true)
                    .open(&path)?
                    .write_all(b"trailing")
            })
            .unwrap_err();
        assert!(candidate.to_string().contains("trailing"));
    }

    #[test]
    #[ignore = "warm framed loose Blob A/B physical measurement"]
    fn framed_blob_copy_comparison() {
        let path = std::env::var_os("RAVEL_FRAME_BENCH_DIR").expect("explicit benchmark directory");
        let temporary = tempfile::tempdir_in(path).unwrap();
        let pool = LoosePool::open(temporary.path()).unwrap();
        for (count, size) in [(4096u32, 1024usize), (128, 65_536)] {
            let mut data = vec![0x83; size];
            let mut ids = Vec::new();
            for n in 0..count {
                data[..4].copy_from_slice(&n.to_le_bytes());
                ids.push(pool.put_blob(data.as_slice(), data.len() as u64).unwrap());
            }
            ids.sort_unstable();
            let copy = |stock| {
                let mut out = HashWriter::new(io::sink());
                for &id in black_box(&ids) {
                    if stock {
                        let len = pool.blob_length(id).unwrap();
                        out.write_all(&len.to_le_bytes()).unwrap();
                        pool.copy_blob(id, &mut out).unwrap();
                    } else {
                        pool.copy_framed_blob(id, &mut out, |len, out| {
                            out.write_all(&len.to_le_bytes())
                        })
                        .unwrap();
                    }
                }
                out.hash.finalize()
            };
            let expected = copy(true);
            for n in 0..8 {
                let time = |stock| {
                    let start = Instant::now();
                    let digest = black_box(copy(stock));
                    let elapsed = start.elapsed().as_micros();
                    assert_eq!(digest, expected);
                    elapsed
                };
                let (a, b) = if n % 2 == 0 {
                    (time(true), time(false))
                } else {
                    let b = time(false);
                    (time(true), b)
                };
                println!("{count},{size},{n},{a},{b}");
            }
        }
    }
}

#[cfg(all(test, feature = "s3", target_os = "linux"))]
mod temporary_bank_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn temporary_blob_handoff_is_independently_checked_and_never_replaces() {
        let root = tempfile::tempdir().unwrap();
        let bank = TemporaryBlobBank::new(root.path()).unwrap();
        let dst = tempfile::tempdir_in(root.path()).unwrap();
        let target = LoosePool::open(dst.path()).unwrap();
        let bytes: &[u8] = b"exclusive immutable verified payload";
        let id = bank.pool().put_blob(bytes, bytes.len() as u64).unwrap();
        let (_, from) = bank.pool().location(id);
        let before = fs::metadata(&from).unwrap().ino();
        let mut count = 0;
        target
            .populate_provisional(|population| {
                population.take_temporary_blob(&bank, id, |length| {
                    count += length;
                    Ok(())
                })
            })
            .unwrap();
        assert_eq!(count, bytes.len() as u64);
        assert!(!from.exists());
        let (_, into) = target.location(id);
        assert_eq!(fs::metadata(&into).unwrap().ino(), before);
        assert_eq!(fs::metadata(&into).unwrap().nlink(), 1);
        target.verify_blob(id).unwrap();

        bank.pool().put_blob(bytes, bytes.len() as u64).unwrap();
        let occupied = target
            .populate_provisional(|population| {
                population.take_temporary_blob(&bank, id, |_| Ok(()))
            })
            .unwrap_err();
        assert_eq!(occupied.kind(), io::ErrorKind::AlreadyExists);
        assert!(from.exists());
        assert_eq!(fs::metadata(&into).unwrap().ino(), before);

        let junk: &[u8] = b"independent damaged staged object";
        let wrong_id = bank.pool().put_blob(junk, junk.len() as u64).unwrap();
        let (_, damaged) = bank.pool().location(wrong_id);
        let mut changed = fs::read(&damaged).unwrap();
        changed[HEADER] ^= 1;
        fs::write(&damaged, changed).unwrap();
        assert!(
            target
                .populate_provisional(|population| {
                    population.take_temporary_blob(&bank, wrong_id, |_| Ok(()))
                })
                .is_err()
        );
        assert!(damaged.exists());
        assert!(target.verify_blob(wrong_id).is_err());
    }
}

mod storage_report;
pub use storage_report::{
    BoundStorageObservation, GroupedMetadataObservation, LooseStorageObservation,
};
