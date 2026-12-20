//! Independently verified recovery image of the frozen enrolled root set.
//! Never mutates or removes the source generation or any member's binding.
use super::*;
use crate::{
    bundle,
    pool::{GroupedMetadataStorage, MetadataGroupLayout, check_metadata_group_catalog},
    verify,
};
use std::collections::BTreeMap;

const MANIFEST: &str = "RETAINED_CHECKPOINT.json";
const MANIFEST_LIMIT: u64 = 80 << 20;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DiskCheckpoint {
    schema: u8,
    pool: Uuid,
    source: PathBuf,
    root_set: String,
    members: Vec<PoolMember>,
    roots: Vec<(u8, String)>,
    objects: usize,
    payload_bytes: u64,
    packed: bool,
    grouped: Option<Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<Group>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Group {
    records: usize,
    bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct PoolCheckpoint {
    pub pool: Uuid,
    pub checkpoint: String,
    pub root_set: String,
    pub repositories: usize,
    pub roots: usize,
    pub objects: usize,
    pub payload_bytes: u64,
    pub packed: bool,
    pub grouped_metadata_records: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_pool_format: Option<u8>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reused_image_blob_pack: bool,
}

#[derive(Debug, Serialize)]
pub struct PoolRecoveryCheck {
    pub checkpoint: PoolCheckpoint,
    pub observed_root_set: String,
    pub observed_typed_roots: usize,
    pub exact_root_set: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PoolCheckpointOptions {
    pub packed: bool,
    pub group_metadata: bool,
    pub byte_budget: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PoolRecoveryOptions {
    pub packed_live: bool,
    pub group_metadata: bool,
    pub byte_budget: Option<u64>,
}

impl From<Group> for GroupedMetadataStorage {
    fn from(group: Group) -> Self {
        Self {
            records: group.records,
            bytes: group.bytes,
        }
    }
}

impl From<GroupedMetadataStorage> for Group {
    fn from(group: GroupedMetadataStorage) -> Self {
        Self {
            records: group.records,
            bytes: group.bytes,
        }
    }
}

impl DiskCheckpoint {
    fn receipt(&self, manifest: &[u8]) -> PoolCheckpoint {
        let domain = if self.schema == 2 {
            "ravel retained shared pool checkpoint v2"
        } else {
            "ravel retained shared pool checkpoint v1"
        };
        let mut hash = blake3::Hasher::new_derive_key(domain);
        hash.update(manifest);
        PoolCheckpoint {
            pool: self.pool,
            checkpoint: hash.finalize().to_hex().to_string(),
            root_set: self.root_set.clone(),
            repositories: self.members.len(),
            roots: self.roots.len(),
            objects: self.objects,
            payload_bytes: self.payload_bytes,
            packed: self.packed,
            grouped_metadata_records: self.grouped.map_or_else(
                || self.groups.iter().map(|g| g.records).sum(),
                |g| g.records,
            ),
            installed_pool_format: None,
            reused_image_blob_pack: false,
        }
    }

    fn check_layout_bounds(&self) -> io::Result<()> {
        if self.pool.is_nil()
            || !self.source.is_absolute()
            || self.members.is_empty()
            || self.members.len() > REGISTRY_MEMBER_LIMIT
            || self.roots.len() > 1_000_000
            || self.objects > 1_000_000
            || self
                .grouped
                .is_some_and(|g| !self.packed || g.records > self.objects)
        {
            return Err(invalid(
                "retained checkpoint exceeds its format or scope bounds",
            ));
        }
        match self.schema {
            1 if self.groups.is_empty() => {}
            2 if self.packed && self.grouped.is_none() => {
                let catalog = self.group_catalog();
                check_metadata_group_catalog(&catalog)?;
                if catalog.iter().map(|g| g.records).sum::<usize>() > self.objects {
                    return Err(invalid("checkpoint groups exceed the object inventory"));
                }
            }
            _ => return Err(invalid("invalid retained checkpoint group layout")),
        }
        Ok(())
    }

    fn group_catalog(&self) -> Vec<GroupedMetadataStorage> {
        self.groups
            .iter()
            .copied()
            .map(GroupedMetadataStorage::from)
            .collect()
    }

    fn checked_roots(&self) -> io::Result<Vec<(Kind, ObjectId)>> {
        self.check_layout_bounds()?;
        let mut paths = HashSet::new();
        for (i, member) in self.members.iter().enumerate() {
            if member.repository.is_nil()
                || !member.root.is_absolute()
                || (i > 0 && self.members[i - 1].repository >= member.repository)
                || !paths.insert(&member.root)
                || member.root.starts_with(&self.source)
                || self.source.starts_with(&member.root)
            {
                return Err(invalid("invalid retained checkpoint enrollment"));
            }
        }
        let mut exact = Vec::with_capacity(self.roots.len());
        for (kind, id) in &self.roots {
            let object = id.parse::<ObjectId>().map_err(io::Error::other)?;
            if object.to_string() != *id
                || exact
                    .last()
                    .is_some_and(|&(old_kind, old)| (old_kind as u8, old) >= (*kind, object))
            {
                return Err(invalid("retained checkpoint roots are not canonical"));
            }
            exact.push((Kind::try_from(*kind).map_err(io::Error::other)?, object));
        }
        if observed_root_identity(self.pool, &self.members, &exact).to_string() != self.root_set {
            return Err(invalid(
                "retained checkpoint root set identity does not match",
            ));
        }
        Ok(exact)
    }
}

type Inventory = BTreeMap<ObjectId, Kind>;

fn charge_checkpoint(total: &mut u64, bytes: u64, budget: Option<u64>) -> io::Result<()> {
    let next = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("shared pool checkpoint byte count overflow"))?;
    if next > budget.unwrap_or(bundle::MAX_BYTES) {
        return Err(invalid(
            "shared pool checkpoint exceeds the decoded byte budget",
        ));
    }
    *total = next;
    Ok(())
}

fn inventory(
    pool: &LoosePool,
    roots: &[(Kind, ObjectId)],
    deep: bool,
    budget: Option<u64>,
) -> io::Result<(Inventory, u64)> {
    let mut inventory = BTreeMap::new();
    let bytes = std::cell::Cell::new(0);
    verify::walk_in_pool_measured(
        pool,
        roots.to_vec(),
        |kind, id| {
            inventory.insert(id, kind);
            Ok(())
        },
        deep,
        |size| {
            let mut total = bytes.get();
            charge_checkpoint(&mut total, size, budget)?;
            bytes.set(total);
            Ok(())
        },
    )?;
    Ok((inventory, bytes.get()))
}

fn destination(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| invalid("checkpoint destination needs a directory name"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)?.join(name))
}

fn independent(a: &Path, b: &Path) -> io::Result<()> {
    if a.starts_with(b) || b.starts_with(a) {
        return Err(invalid(
            "checkpoint, pool and member roots must be independent",
        ));
    }
    Ok(())
}

fn read_image(
    path: &Path,
    budget: Option<u64>,
) -> io::Result<(DiskCheckpoint, PoolCheckpoint, LoosePool)> {
    let root = fs::canonicalize(path)?;
    let directory = Dir::open_ambient_dir(&root, ambient_authority())?;
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    let manifest = directory.open_with(MANIFEST, &opts)?;
    if !manifest.metadata()?.is_file() {
        return Err(invalid(
            "retained checkpoint manifest is not an ordinary file",
        ));
    }
    let bytes = read_bounded(manifest, MANIFEST_LIMIT)?;
    let logical: DiskCheckpoint = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    crate::io::require_canonical_json(
        &logical,
        &bytes,
        "retained checkpoint manifest is not canonical",
    )?;
    // Admit the declared decoded total before opening any object or pack.
    logical.check_layout_bounds()?;
    if logical.payload_bytes > budget.unwrap_or(bundle::MAX_BYTES) {
        return Err(invalid(
            "shared pool checkpoint exceeds the decoded byte budget",
        ));
    }
    let receipt = logical.receipt(&bytes);
    let pool = LoosePool::open_existing(&root)?;
    if let Some(group) = logical.grouped {
        pool.attach_declared_metadata_group(group.into())?;
    } else if logical.schema == 2 {
        pool.attach_declared_metadata_groups(&logical.group_catalog())?;
    }
    Ok((logical, receipt, pool))
}

impl SharedPool {
    fn guarded_checkpoint_source(path: &Path, expected_pool: Uuid) -> io::Result<Self> {
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded shared pool changed during checkpoint opening",
            ));
        }
        Ok(pool)
    }

    /// Create a checkpoint while holding the named source pool's exclusive
    /// compatibility lease. Its members are captured one at a time.
    pub fn checkpoint_guarded_source(
        path: &Path,
        expected_pool: Uuid,
        into: &Path,
        expected_roots: ObjectId,
        options: PoolCheckpointOptions,
    ) -> io::Result<PoolCheckpoint> {
        Self::guarded_checkpoint_source(path, expected_pool)?.checkpoint_retained_with_options(
            into,
            expected_roots,
            options,
        )
    }

    /// Check recovery coverage against the named guarded source while
    /// keeping the compatible writers excluded for the observation.
    pub fn check_guarded_recovery_source(
        source: &Path,
        expected_pool: Uuid,
        image: &Path,
        expected_checkpoint: ObjectId,
        budget: Option<u64>,
    ) -> io::Result<PoolRecoveryCheck> {
        Self::guarded_checkpoint_source(source, expected_pool)?.check_retained_recovery_with_budget(
            image,
            expected_checkpoint,
            budget,
        )
    }

    /// Export only the complete exact retained closure of the enrolled members.
    /// The output is an inert checkpoint, never a second live pool.
    pub fn checkpoint_retained(
        &self,
        into: &Path,
        expected_roots: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        self.checkpoint_retained_with_budget(into, expected_roots, false, None)
    }

    /// Write the same retained closure into a compact inert checkpoint.
    pub fn checkpoint_retained_packed(
        &self,
        into: &Path,
        expected_roots: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        self.checkpoint_retained_with_budget(into, expected_roots, true, None)
    }

    pub fn checkpoint_retained_with_budget(
        &self,
        into: &Path,
        expected_roots: ObjectId,
        packed: bool,
        budget: Option<u64>,
    ) -> io::Result<PoolCheckpoint> {
        self.checkpoint_retained_with_options(
            into,
            expected_roots,
            PoolCheckpointOptions {
                packed,
                group_metadata: false,
                byte_budget: budget,
            },
        )
    }

    pub fn checkpoint_retained_with_options(
        &self,
        into: &Path,
        expected_roots: ObjectId,
        options: PoolCheckpointOptions,
    ) -> io::Result<PoolCheckpoint> {
        let PoolCheckpointOptions {
            packed,
            group_metadata,
            byte_budget: budget,
        } = options;
        if group_metadata && !packed {
            return Err(invalid("grouped metadata requires a packed checkpoint"));
        }
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "pool checkpoints require native atomic directory publication",
            ));
        }
        let into = destination(into)?;
        independent(&self.root, &into)?;
        let source = self.objects()?;
        let physical = source.open_identity()?;
        let capture = self.capture_frozen_roots(true, &physical, || {})?;
        if capture.root_set != expected_roots {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared pool root set differs from checkpoint expectation",
            ));
        }
        for member in &capture.members {
            independent(&member.root, &into)?;
        }
        let (objects, payload_bytes) = inventory(&source, &capture.roots, false, budget)?;
        let mut manifest = DiskCheckpoint {
            schema: 1,
            pool: self.id,
            source: self.root.clone(),
            root_set: capture.root_set.to_string(),
            members: capture.members.clone(),
            roots: capture
                .roots
                .iter()
                .map(|(kind, id)| (*kind as u8, id.to_string()))
                .collect(),
            objects: objects.len(),
            payload_bytes,
            packed,
            grouped: None,
            groups: Vec::new(),
        };
        bundle::restore_new(
            &into,
            |staged| {
                let target = LoosePool::open(staged)?;
                let mut written = 0;
                if packed {
                    match pack_image(
                        &source,
                        &target,
                        &objects,
                        &mut written,
                        Some(payload_bytes),
                        ImageMetadataLayout::Automatic {
                            multiple: group_metadata,
                        },
                        false,
                    )?
                    .0
                    {
                        Some(MetadataGroupLayout::Single(group)) => {
                            manifest.grouped = Some(group.into())
                        }
                        Some(MetadataGroupLayout::Multiple(groups)) => {
                            manifest.schema = 2;
                            manifest.groups = groups.into_iter().map(Group::from).collect();
                        }
                        None => {}
                    }
                    manifest.check_layout_bounds()?;
                } else {
                    copy_checkpoint_records(
                        &source,
                        &target,
                        &objects,
                        &mut written,
                        payload_bytes,
                    )?;
                }
                crate::bundle::restore_cut("pool-checkpoint-after-copy");
                let (found, canonical_bytes) =
                    inventory(&target, &capture.roots, true, Some(payload_bytes))?;
                if found != objects || written != payload_bytes || canonical_bytes != payload_bytes
                {
                    return Err(invalid("retained checkpoint differs after object copy"));
                }
                let current = self.capture_frozen_roots(true, &physical, || {})?;
                if current.root_set != capture.root_set
                    || current.members != capture.members
                    || self.objects()?.open_identity()? != physical
                {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "shared pool roots changed while checkpointing",
                    ));
                }
                let encoded = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
                if encoded.len() as u64 > MANIFEST_LIMIT {
                    return Err(invalid(
                        "retained checkpoint manifest exceeds its size limit",
                    ));
                }
                publish_new(&staged.join(MANIFEST), &encoded)?;
                #[cfg(unix)]
                File::open(staged)?.sync_all()?;
                Ok(manifest.receipt(&encoded))
            },
            || {},
        )
    }

    /// Validate all encoded roots and every object reachable through them.
    pub fn verify_retained_checkpoint(path: &Path) -> io::Result<PoolCheckpoint> {
        Self::verify_retained_checkpoint_with_budget(path, None)
    }

    pub fn verify_retained_checkpoint_with_budget(
        path: &Path,
        budget: Option<u64>,
    ) -> io::Result<PoolCheckpoint> {
        let (manifest, receipt, image) = read_image(path, budget)?;
        check_image(&manifest, &image)?;
        Ok(receipt)
    }

    /// Rehearse coverage while the original generation is still available.
    /// The result is an observation, not a lease or authorization to move data.
    pub fn check_retained_recovery(
        &self,
        path: &Path,
        expect: ObjectId,
    ) -> io::Result<PoolRecoveryCheck> {
        self.check_retained_recovery_with_budget(path, expect, None)
    }

    pub fn check_retained_recovery_with_budget(
        &self,
        path: &Path,
        expect: ObjectId,
        budget: Option<u64>,
    ) -> io::Result<PoolRecoveryCheck> {
        let path = fs::canonicalize(path)?;
        independent(&self.root, &path)?;
        let (manifest, checkpoint, image) = read_image(&path, budget)?;
        if checkpoint.checkpoint != expect.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "retained checkpoint identity differs from expectation",
            ));
        }
        if manifest.pool != self.id || manifest.source != self.root {
            return Err(invalid("checkpoint belongs to a different source pool"));
        }
        let physical = self.objects()?.open_identity()?;
        let capture = self.capture_frozen_roots(true, &physical, || {})?;
        if capture.members != manifest.members {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "checkpoint enrollment differs from the current source pool",
            ));
        }
        for member in &capture.members {
            independent(&member.root, &path)?;
        }
        let (_, objects) = check_image(&manifest, &image)?;
        let mut missing = capture
            .roots
            .iter()
            .filter(|&&(kind, id)| objects.get(&id) != Some(&kind));
        if let Some((kind, id)) = missing.next() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "checkpoint misses {} current typed roots; first: {kind:?} {id}",
                    1 + missing.count()
                ),
            ));
        }
        let current = self.capture_frozen_roots(true, &physical, || {})?;
        if current.root_set != capture.root_set
            || current.members != capture.members
            || self.objects()?.open_identity()? != physical
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "source pool changed during the recovery check",
            ));
        }
        let observed_root_set = capture.root_set.to_string();
        Ok(PoolRecoveryCheck {
            exact_root_set: checkpoint.root_set == observed_root_set,
            checkpoint,
            observed_root_set,
            observed_typed_roots: capture.roots.len(),
        })
    }

    /// Install a second path for an offline pool recovery, never overwrite or
    /// occupy the original bound path. Each member still explicitly rebinds.
    pub fn recover_retained_checkpoint(
        path: &Path,
        into: &Path,
        expect: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_with_budget(path, into, expect, false, None)
    }

    /// Install a new compact-format pool from an inert exact checkpoint.
    /// Legacy binaries reject its independent pool marker before touching refs.
    pub fn recover_retained_checkpoint_compact(
        path: &Path,
        into: &Path,
        expect: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_with_budget(path, into, expect, true, None)
    }

    pub fn recover_retained_checkpoint_with_budget(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        packed_live: bool,
        budget: Option<u64>,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_with_options(
            path,
            into,
            expect,
            PoolRecoveryOptions {
                packed_live,
                group_metadata: false,
                byte_budget: budget,
            },
        )
    }

    pub fn recover_retained_checkpoint_with_options(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        options: PoolRecoveryOptions,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_reusing_image_pack(path, into, expect, options, false)
    }

    /// Reuse an exact independently copied compact image pack when requested.
    /// The no-clobber publication, source-offline and deep closure checks stay in force.
    pub fn recover_retained_checkpoint_reusing_image_pack(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        options: PoolRecoveryOptions,
        reuse_image_blob_pack: bool,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_layout(
            path,
            into,
            expect,
            options,
            reuse_image_blob_pack,
            false,
        )
    }

    /// Recover the exact retained checkpoint into the guarded loose profile.
    pub fn recover_retained_checkpoint_guarded(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        byte_budget: Option<u64>,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_layout(
            path,
            into,
            expect,
            PoolRecoveryOptions {
                packed_live: false,
                group_metadata: false,
                byte_budget,
            },
            false,
            true,
        )
    }

    /// Recover a compatible guarded pool with verified Blob packs and loose
    /// metadata. Reuse an exact complete image pack when one is available.
    pub fn recover_retained_checkpoint_guarded_packed(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        byte_budget: Option<u64>,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_guarded_packed_with_metadata(
            path,
            into,
            expect,
            byte_budget,
            false,
        )
    }

    /// Explicitly combine guarded coordination with grouped metadata when
    /// large enough. The distinct format-5 marker fences older readers;
    /// small inputs can still use ordinary format-4 guarded metadata.
    pub fn recover_retained_checkpoint_guarded_packed_with_metadata(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        byte_budget: Option<u64>,
        group_metadata: bool,
    ) -> io::Result<PoolCheckpoint> {
        Self::recover_retained_checkpoint_layout(
            path,
            into,
            expect,
            PoolRecoveryOptions {
                packed_live: true,
                group_metadata,
                byte_budget,
            },
            true,
            true,
        )
    }

    fn recover_retained_checkpoint_layout(
        path: &Path,
        into: &Path,
        expect: ObjectId,
        options: PoolRecoveryOptions,
        reuse_image_blob_pack: bool,
        guarded: bool,
    ) -> io::Result<PoolCheckpoint> {
        let PoolRecoveryOptions {
            packed_live,
            group_metadata,
            byte_budget: budget,
        } = options;
        if group_metadata && !packed_live {
            return Err(invalid("grouped shared metadata requires packed recovery"));
        }
        if reuse_image_blob_pack && !packed_live {
            return Err(invalid("image Blob pack reuse requires packed recovery"));
        }
        let image_path = fs::canonicalize(path)?;
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "pool checkpoints require native atomic directory publication",
            ));
        }
        let into = destination(into)?;
        independent(&image_path, &into)?;
        let (manifest, mut receipt, image) = read_image(&image_path, budget)?;
        if receipt.checkpoint != expect.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "retained checkpoint identity differs from expectation",
            ));
        }
        independent(&manifest.source, &into)?;
        for member in &manifest.members {
            independent(&member.root, &into)?;
        }
        require_source_offline(&manifest.source)?;
        let (roots, objects) = check_image(&manifest, &image)?;
        bundle::restore_new(
            &into,
            |staged| {
                let target = LoosePool::open(staged)?;
                let mut written = 0;
                let (layout, reused) = if packed_live {
                    let (grouped, reused) = pack_image(
                        &image,
                        &target,
                        &objects,
                        &mut written,
                        Some(manifest.payload_bytes),
                        if guarded && !group_metadata {
                            ImageMetadataLayout::Loose
                        } else {
                            ImageMetadataLayout::Automatic {
                                multiple: group_metadata,
                            }
                        },
                        reuse_image_blob_pack,
                    )?;
                    if guarded && !group_metadata && grouped.is_some() {
                        return Err(invalid(
                            "loose guarded recovery cannot publish grouped metadata",
                        ));
                    }
                    let layout = match grouped {
                        Some(metadata) if guarded => SharedStorage::GuardedMetadata(metadata),
                        Some(MetadataGroupLayout::Multiple(groups)) => {
                            SharedStorage::CompactGroups(groups)
                        }
                        Some(MetadataGroupLayout::Single(group)) => {
                            SharedStorage::Compact(Some(group))
                        }
                        None if guarded => SharedStorage::GuardedLoose,
                        None => SharedStorage::Compact(None),
                    };
                    (layout, reused)
                } else {
                    copy_checkpoint_records(
                        &image,
                        &target,
                        &objects,
                        &mut written,
                        manifest.payload_bytes,
                    )?;
                    let layout = if guarded {
                        SharedStorage::GuardedLoose
                    } else {
                        SharedStorage::Ordinary
                    };
                    (layout, false)
                };
                if inventory(&target, &roots, true, Some(manifest.payload_bytes))?
                    != (objects, manifest.payload_bytes)
                    || written != manifest.payload_bytes
                {
                    return Err(invalid("recovered shared pool retained closure differs"));
                }
                let installed_format = match &layout {
                    SharedStorage::Ordinary => None,
                    SharedStorage::GuardedLoose => Some(4),
                    SharedStorage::GuardedMetadata(_) => Some(5),
                    SharedStorage::Compact(_) => Some(2),
                    SharedStorage::CompactGroups(_) => Some(3),
                };
                let recovered = Self::initialize_at(staged, manifest.pool, layout)?;
                for member in &manifest.members {
                    recovered.enroll(member.repository, &member.root)?;
                }
                #[cfg(unix)]
                File::open(staged)?.sync_all()?;
                require_source_offline(&manifest.source)?;
                receipt.installed_pool_format = installed_format;
                receipt.reused_image_blob_pack = reused;
                if packed_live {
                    crate::bundle::restore_cut("compact-pool-recovery-before-publication");
                }
                Ok(receipt)
            },
            || {},
        )
    }
}

fn copy_checkpoint_records(
    source: &LoosePool,
    target: &LoosePool,
    records: &Inventory,
    bytes: &mut u64,
    expected: u64,
) -> io::Result<()> {
    bundle::copy_private_pool_records_with_budget(source, target, records, bytes, Some(expected))
}

enum ImageMetadataLayout {
    Loose,
    Automatic { multiple: bool },
}

fn pack_image(
    source: &LoosePool,
    target: &LoosePool,
    records: &Inventory,
    bytes: &mut u64,
    budget: Option<u64>,
    metadata: ImageMetadataLayout,
    reuse_image_blob_pack: bool,
) -> io::Result<(Option<MetadataGroupLayout>, bool)> {
    let grouped = match metadata {
        ImageMetadataLayout::Loose => None,
        ImageMetadataLayout::Automatic { multiple } => {
            target.group_fresh_clone_metadata(source, records, multiple, |n| {
                charge_checkpoint(bytes, n, budget)
            })?
        }
    };
    if grouped.is_none() {
        target.populate_provisional(|population| {
            bundle::copy_local_records(
                source,
                population,
                records.iter().filter(|(_, kind)| **kind != Kind::Blob),
                |n| charge_checkpoint(bytes, n, budget),
            )
        })?;
    }
    if reuse_image_blob_pack {
        let blobs = || {
            records
                .iter()
                .filter_map(|(&id, &kind)| (kind == Kind::Blob).then_some(id))
        };
        let count = blobs().count();
        if count != 0 {
            if let Some(pack) =
                crate::pack_catalog::exact_clone_pack(source.root(), blobs(), count)?
            {
                for id in blobs() {
                    charge_checkpoint(bytes, source.blob_length(id)?, budget)?;
                }
                pack.install(target.root())?;
                return Ok((grouped, true));
            }
        }
    }
    if records.values().any(|&kind| kind == Kind::Blob) {
        let mut writer = target.begin_private_restore_pack()?;
        for (&id, &kind) in records {
            if kind == Kind::Blob {
                source.feed_provisional_blob(id, |len, mut input| {
                    charge_checkpoint(bytes, len, budget)?;
                    writer.push(&mut input, id, len)
                })?;
            }
        }
        writer.publish()?;
    }
    Ok((grouped, false))
}

fn require_source_offline(source: &Path) -> io::Result<()> {
    match fs::symlink_metadata(source) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "the original pool path still exists; stop its users and move it aside first",
        )),
        Err(e) => Err(e),
    }
}

type VerifiedInventory = (Vec<(Kind, ObjectId)>, Inventory);
fn check_image(manifest: &DiskCheckpoint, image: &LoosePool) -> io::Result<VerifiedInventory> {
    let roots = manifest.checked_roots()?;
    let (objects, payload_bytes) = inventory(image, &roots, true, Some(manifest.payload_bytes))?;
    if objects.len() != manifest.objects || payload_bytes != manifest.payload_bytes {
        return Err(invalid(
            "retained checkpoint object inventory does not match",
        ));
    }
    if manifest.schema == 2 {
        let expected = manifest.groups.iter().map(|g| g.records).sum::<usize>();
        let exact = image
            .observe_grouped_metadata(|id| {
                objects.get(&id).is_some_and(|&kind| kind != Kind::Blob)
            })?
            .is_some_and(|(_, retained)| retained == expected);
        if !exact || objects.values().filter(|&&kind| kind != Kind::Blob).count() != expected {
            return Err(invalid(
                "checkpoint metadata groups are not the exact retained metadata",
            ));
        }
    }
    Ok((roots, objects))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{format::Identity, refs::BranchName};
    use std::process::Command;

    fn commit(repo: &Repository, filename: &str, data: &[u8]) -> ObjectId {
        fs::write(repo.info().root.join(filename), data).unwrap();
        repo.stage_files(vec![filename.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse::<BranchName>().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            filename.as_bytes().to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn exact_image_blob_pack_reuses_an_independent_copy_and_plain_image_falls_back() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("pool");
        let member = root.join("member");
        let packed = root.join("image");
        let ordinary = root.join("ordinary-image");
        let into = root.join("reused");
        let fallback = root.join("fallback");
        fs::create_dir(&member).unwrap();
        let pool = SharedPool::initialize(&source).unwrap();
        let repo = Repository::initialize_shared(&member, &pool).unwrap();
        let data = vec![63; 1 << 20];
        let tip = commit(&repo, "data", &data);
        let frozen: ObjectId = pool
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        let exact = pool.checkpoint_retained_packed(&packed, frozen).unwrap();
        let plain = pool.checkpoint_retained(&ordinary, frozen).unwrap();
        drop(repo);
        fs::rename(&source, root.join("source-offline")).unwrap();
        let options = PoolRecoveryOptions {
            packed_live: true,
            group_metadata: true,
            byte_budget: None,
        };
        let rebuilt = SharedPool::recover_retained_checkpoint_reusing_image_pack(
            &packed,
            &into,
            exact.checkpoint.parse().unwrap(),
            options,
            true,
        )
        .unwrap();
        assert!(rebuilt.reused_image_blob_pack);
        assert_eq!(rebuilt.installed_pool_format, Some(2));
        assert_eq!(rebuilt.payload_bytes, exact.payload_bytes);
        let ordinary = SharedPool::recover_retained_checkpoint_reusing_image_pack(
            &ordinary,
            &fallback,
            plain.checkpoint.parse().unwrap(),
            options,
            true,
        )
        .unwrap();
        assert!(!ordinary.reused_image_blob_pack);
        fs::rename(&packed, root.join("packed-input-offline")).unwrap();
        let target = SharedPool::open(&into).unwrap();
        let blob = crate::object::blob_id(&data);
        assert_eq!(
            target.objects().unwrap().blob_length(blob).unwrap(),
            data.len() as u64
        );
        target.objects().unwrap().verify_blob(blob).unwrap();
        Repository::rebind_shared_pool(&member, &into, target.id()).unwrap();
        let repo = Repository::open(&member).unwrap();
        assert_eq!(
            repo.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(tip)
        );
    }

    #[test]
    fn small_grouped_checkpoint_has_exact_legacy_manifest_and_refuses_invalid_layouts() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let member = temp.path().join("member");
        let plain = temp.path().join("packed");
        let grouped = temp.path().join("group-opt-in");
        fs::create_dir(&member).unwrap();
        let pool = SharedPool::initialize(&source).unwrap();
        let repo = Repository::initialize_shared(&member, &pool).unwrap();
        commit(&repo, "example", b"small grouped checkpoint");
        let exact: ObjectId = pool
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        let old = pool.checkpoint_retained_packed(&plain, exact).unwrap();
        let new = pool
            .checkpoint_retained_with_options(
                &grouped,
                exact,
                PoolCheckpointOptions {
                    packed: true,
                    group_metadata: true,
                    byte_budget: None,
                },
            )
            .unwrap();
        assert_eq!(old.checkpoint, new.checkpoint);
        let plain = fs::read(plain.join(MANIFEST)).unwrap();
        assert_eq!(plain, fs::read(grouped.join(MANIFEST)).unwrap());
        let mut parsed: DiskCheckpoint = serde_json::from_slice(&plain).unwrap();
        assert_eq!(parsed.schema, 1);
        assert!(parsed.groups.is_empty());
        parsed.groups = vec![
            Group {
                records: 2,
                bytes: 256
            };
            2
        ];
        assert!(parsed.check_layout_bounds().is_err());
        parsed.schema = 2;
        assert!(parsed.check_layout_bounds().is_err()); // More grouped rows than reachable objects.
        parsed.groups = vec![
            Group {
                records: 1,
                bytes: 128
            };
            2
        ];
        assert!(parsed.check_layout_bounds().is_ok());
        parsed.grouped = Some(Group {
            records: 1,
            bytes: 128,
        });
        assert!(parsed.check_layout_bounds().is_err()); // No mixed legacy/split layout.
        assert!(
            pool.checkpoint_retained_with_options(
                &temp.path().join("refuse"),
                exact,
                PoolCheckpointOptions {
                    packed: false,
                    group_metadata: true,
                    byte_budget: None,
                }
            )
            .is_err()
        );
        assert!(!temp.path().join("refuse").exists());
    }

    #[test]
    fn checkpoint_operations_admit_bytes_independently_and_keep_v1_identity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("pool");
        let member = root.join("member");
        let image = root.join("image");
        let duplicate = root.join("exact-same-image");
        let recovered = root.join("recovered");
        fs::create_dir(&member).unwrap();
        let pool = SharedPool::initialize(&source).unwrap();
        let repo = Repository::initialize_shared(&member, &pool).unwrap();
        let tip = commit(&repo, "data", b"independently admitted retained bytes");
        let root_set = pool
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        let ordinary = pool.checkpoint_retained_packed(&image, root_set).unwrap();
        let expected = ordinary.checkpoint.parse().unwrap();
        let bytes = ordinary.payload_bytes;
        assert!(bytes > 1);
        let under = Some(bytes - 1);
        let enough = Some(bytes);
        assert!(
            pool.checkpoint_retained_with_budget(&duplicate, root_set, true, under)
                .is_err()
        );
        assert!(!duplicate.exists());
        let exact = pool
            .checkpoint_retained_with_budget(&duplicate, root_set, true, enough)
            .unwrap();
        assert_eq!(exact.checkpoint, ordinary.checkpoint);
        assert!(SharedPool::verify_retained_checkpoint_with_budget(&image, under).is_err());
        assert_eq!(
            SharedPool::verify_retained_checkpoint_with_budget(&image, enough)
                .unwrap()
                .checkpoint,
            ordinary.checkpoint
        );
        assert!(
            pool.check_retained_recovery_with_budget(&image, expected, under)
                .is_err()
        );
        assert!(
            pool.check_retained_recovery_with_budget(&image, expected, enough)
                .unwrap()
                .exact_root_set
        );
        drop(repo);
        fs::rename(&source, root.join("original-offline")).unwrap();
        assert!(
            SharedPool::recover_retained_checkpoint_with_budget(
                &image, &recovered, expected, true, under
            )
            .is_err()
        );
        assert!(!recovered.exists());
        let installed = SharedPool::recover_retained_checkpoint_with_budget(
            &image, &recovered, expected, true, enough,
        )
        .unwrap();
        assert_eq!(installed.checkpoint, ordinary.checkpoint);
        Repository::rebind_shared_pool(&member, &recovered, pool.id()).unwrap();
        let restored = Repository::open(&member).unwrap();
        assert_eq!(
            restored.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(tip)
        );
        assert!(restored.verify(true).unwrap().deep);
    }

    #[test]
    fn checkpoint_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_CHECKPOINT_TEST_SOURCE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_CHECKPOINT_TEST_INTO").unwrap();
        let expected = std::env::var("RAVEL_CHECKPOINT_TEST_EXPECT")
            .unwrap()
            .parse()
            .unwrap();
        SharedPool::open(Path::new(&source))
            .unwrap()
            .checkpoint_retained(Path::new(&into), expected)
            .unwrap();
        panic!("checkpoint cut did not stop");
    }

    #[test]
    fn frozen_checkpoint_recovers_enrolled_members_and_omits_unseen_objects() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let pool_path = root.join("pool");
        let image_path = root.join("image");
        let restored = root.join("recovered");
        let first = root.join("first");
        let second = root.join("second");
        let saved_old = root.join("old-generation");
        let pool = SharedPool::initialize(&pool_path).unwrap();
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let a = Repository::initialize_shared(&first, &pool).unwrap();
        let b = Repository::initialize_shared(&second, &pool).unwrap();
        let mut metadata_groups = Vec::with_capacity(512);
        for index in 0..512 {
            let directory = format!("dir-{index:04}");
            let entry = format!("{directory}/entry-{index:04}");
            fs::create_dir(first.join(&directory)).unwrap();
            fs::write(first.join(&entry), b"one shared Blob").unwrap();
            metadata_groups.push(entry.parse().unwrap());
        }
        a.stage_files(metadata_groups).unwrap();
        let a_head = commit(&a, "a", b"shared between independently enrolled repos");
        let b_head = commit(&b, "b", b"shared between independently enrolled repos");
        fs::write(b.info().root.join("staged"), b"not yet a Commit").unwrap();
        b.stage_files(vec!["staged".parse().unwrap()]).unwrap();
        let unreferenced = b"does not belong to the retained root closure";
        let unreachable = a
            .pool()
            .put_blob(unreferenced.as_slice(), unreferenced.len() as u64)
            .unwrap();
        let roots: ObjectId = pool
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        assert!(
            pool.checkpoint_retained(&image_path, ObjectId([255; 32]))
                .is_err()
        );
        assert!(!image_path.exists());

        let exit = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shared_pool::checkpoint::tests::checkpoint_cut_child",
            ])
            .env("RAVEL_CHECKPOINT_TEST_SOURCE", &pool_path)
            .env("RAVEL_CHECKPOINT_TEST_INTO", &image_path)
            .env("RAVEL_CHECKPOINT_TEST_EXPECT", roots.to_string())
            .env("RAVEL_TEST_BUNDLE_CUT", "pool-checkpoint-after-copy")
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(81));
        assert!(!image_path.exists());

        let loose = root.join("ordinary-image");
        let ordinary = pool.checkpoint_retained(&loose, roots).unwrap();
        let receipt = pool.checkpoint_retained_packed(&image_path, roots).unwrap();
        assert!(!ordinary.packed && receipt.packed);
        assert!(receipt.grouped_metadata_records >= 512);
        assert_eq!(ordinary.payload_bytes, receipt.payload_bytes);
        assert_eq!(ordinary.objects, receipt.objects);
        assert_ne!(ordinary.checkpoint, receipt.checkpoint);
        assert_eq!(receipt.repositories, 2);
        assert_eq!(receipt.root_set, roots.to_string());
        assert!(SharedPool::open(&image_path).is_err());
        assert_eq!(
            SharedPool::verify_retained_checkpoint(&image_path)
                .unwrap()
                .checkpoint,
            receipt.checkpoint
        );
        let exact = receipt.checkpoint.parse().unwrap();
        assert!(SharedPool::recover_retained_checkpoint(&image_path, &restored, exact).is_err());
        assert!(!restored.exists());
        assert!(a.pool().verify_blob(unreachable).is_ok());
        let pool_id = pool.id();
        drop((a, b, pool));
        fs::rename(&pool_path, &saved_old).unwrap();
        assert!(SharedPool::recover_retained_checkpoint(&image_path, &pool_path, exact).is_err());
        SharedPool::recover_retained_checkpoint(&image_path, &restored, exact).unwrap();
        let recovered = SharedPool::open(&restored).unwrap();
        assert_eq!(recovered.id(), pool_id);
        assert!(
            !recovered
                .objects()
                .unwrap()
                .contains_record(unreachable)
                .unwrap()
        );
        assert!(
            SharedPool::open(&saved_old)
                .unwrap()
                .objects()
                .unwrap()
                .verify_blob(unreachable)
                .is_ok()
        );
        Repository::rebind_shared_pool(&first, &restored, pool_id).unwrap();
        Repository::rebind_shared_pool(&second, &restored, pool_id).unwrap();
        let a = Repository::open(&first).unwrap();
        let b = Repository::open(&second).unwrap();
        assert_eq!(
            a.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(a_head)
        );
        assert_eq!(
            b.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(b_head)
        );
        assert_eq!(b.verify(true).unwrap().staged, 1);
        a.verify(true).unwrap();
    }
    #[test]
    fn compact_cut_child() {
        let Some(image) = std::env::var_os("RAVEL_COMPACT_TEST_IMAGE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_COMPACT_TEST_INTO").unwrap();
        let expected = std::env::var("RAVEL_COMPACT_TEST_EXPECT")
            .unwrap()
            .parse()
            .unwrap();
        SharedPool::recover_retained_checkpoint_compact(
            Path::new(&image),
            Path::new(&into),
            expected,
        )
        .unwrap();
        panic!("compact pool recovery cut did not stop");
    }

    #[test]
    fn compact_recovery_preserves_canonical_roots_and_remains_writable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let original = root.join("original");
        let offline = root.join("offline");
        let restored = root.join("compact");
        let image = root.join("image");
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let old = SharedPool::initialize(&original).unwrap();
        let id = old.id();
        let a = Repository::initialize_shared(&first, &old).unwrap();
        let b = Repository::initialize_shared(&second, &old).unwrap();
        let shared = b"a deliberately shared original blob";
        let blob = crate::object::blob_id(shared);
        let mut paths = Vec::new();
        for n in 0..512 {
            let dir = format!("dir-{n:04}");
            fs::create_dir(first.join(&dir)).unwrap();
            let path = format!("{dir}/unique-{n:04}");
            fs::write(first.join(&path), shared).unwrap();
            paths.push(path.parse().unwrap());
        }
        a.stage_files(paths).unwrap();
        let first_tip = commit(&a, "root-a", shared);
        let second_tip = commit(&b, "root-b", shared);
        let roots = old
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        let checkpoint = old.checkpoint_retained_packed(&image, roots).unwrap();
        let exact = checkpoint.checkpoint.parse().unwrap();
        assert!(SharedPool::recover_retained_checkpoint_compact(&image, &restored, exact).is_err());
        fs::write(first.join("unavailable"), b"newly staged after checkpoint").unwrap();
        a.stage_files(vec!["unavailable".parse().unwrap()]).unwrap();
        drop((a, b, old));
        fs::rename(&original, &offline).unwrap();

        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shared_pool::checkpoint::tests::compact_cut_child",
            ])
            .env("RAVEL_COMPACT_TEST_IMAGE", &image)
            .env("RAVEL_COMPACT_TEST_INTO", &restored)
            .env("RAVEL_COMPACT_TEST_EXPECT", exact.to_string())
            .env(
                "RAVEL_TEST_BUNDLE_CUT",
                "compact-pool-recovery-before-publication",
            )
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        assert!(!restored.exists());
        let recovered =
            SharedPool::recover_retained_checkpoint_compact(&image, &restored, exact).unwrap();
        assert_eq!(recovered.installed_pool_format, Some(2));
        assert_eq!(recovered.checkpoint, checkpoint.checkpoint);
        assert_eq!(fs::read(restored.join("READY")).unwrap(), READY_COMPACT);
        let compact = SharedPool::open(&restored).unwrap();
        let objects = compact.objects().unwrap();
        assert_eq!(compact.id(), id);
        assert!(!objects.contains_loose_record(blob).unwrap());
        objects.verify_blob(blob).unwrap();
        assert!(!objects.contains_loose_record(first_tip).unwrap());
        objects.get_metadata(first_tip, Kind::Commit).unwrap();
        drop(objects);

        let binding = first.join(".ravel/POOL_BINDING");
        let before = fs::read(&binding).unwrap();
        assert!(Repository::rebind_shared_pool(&first, &restored, id).is_err());
        assert_eq!(fs::read(&binding).unwrap(), before);
        fs::rename(&offline, &original).unwrap();
        Repository::open(&first)
            .unwrap()
            .unstage(vec!["unavailable".parse().unwrap()])
            .unwrap();
        fs::rename(&original, &offline).unwrap();
        for (path, tip) in [(&first, first_tip), (&second, second_tip)] {
            Repository::rebind_shared_pool(path, &restored, id).unwrap();
            let repo = Repository::open(path).unwrap();
            assert_eq!(
                repo.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(tip)
            );
            repo.verify(true).unwrap();
        }
        let audit = compact.audit_frozen_roots(true).unwrap();
        assert_eq!(audit.observed, 2);
        assert_eq!(audit.unexpected_entries, 0);
        let packed = audit.packed.unwrap();
        assert_eq!(packed.distinct_retained_objects_observed, recovered.objects);
        assert!(packed.retained_packed_only_observed > 0);
        assert!(
            audit
                .grouped_metadata
                .unwrap()
                .retained_grouped_only_observed
                > 512
        );
        assert!(audit.objects_unseen_in_observed_roots.is_none());
        assert!(compact.audit_frozen_largest_unseen(1).is_err());

        let repo = Repository::open(&second).unwrap();
        let next = commit(&repo, "fresh", b"live pool now stores this new blob");
        assert_ne!(next, second_tip);
        drop(repo);
        let reopen = Repository::open(&second).unwrap();
        assert_eq!(
            reopen.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(next)
        );
        assert!(reopen.pool().contains_loose_record(next).unwrap());
        reopen.verify(true).unwrap();
        Repository::open(&first).unwrap().verify(true).unwrap();
        assert!(offline.is_dir());

        // A legacy marker with the newer registry must not be accepted.
        fs::write(restored.join("READY"), READY).unwrap();
        assert!(SharedPool::open(&restored).is_err());
        fs::write(restored.join("READY"), READY_COMPACT).unwrap();
        let meta = restored.join("objects/metadata-v1.pack");
        fs::rename(&meta, restored.join("group-held")).unwrap();
        assert!(Repository::open(&first).is_err());
    }
    #[test]
    fn compact_recovery_from_a_small_loose_checkpoint_uses_no_metadata_group() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let original = root.join("source");
        let offline = root.join("held");
        let restored = root.join("compact");
        let image = root.join("loose-checkpoint");
        let member = root.join("member");
        fs::create_dir(&member).unwrap();
        let old = SharedPool::initialize(&original).unwrap();
        let repo = Repository::initialize_shared(&member, &old).unwrap();
        let tip = commit(&repo, "small", b"body");
        let id = old.id();
        let expected = old
            .audit_frozen_roots(true)
            .unwrap()
            .frozen_root_capture
            .unwrap()
            .root_set
            .parse()
            .unwrap();
        let checkpoint = old.checkpoint_retained(&image, expected).unwrap();
        assert!(!checkpoint.packed);
        drop((old, repo));
        fs::rename(&original, &offline).unwrap();
        SharedPool::recover_retained_checkpoint_compact(
            &image,
            &restored,
            checkpoint.checkpoint.parse().unwrap(),
        )
        .unwrap();
        let pool = SharedPool::open(&restored).unwrap();
        assert_eq!(pool.layout, SharedStorage::Compact(None));
        Repository::rebind_shared_pool(&member, &restored, id).unwrap();
        let repo = Repository::open(&member).unwrap();
        assert_eq!(
            repo.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(tip)
        );
        repo.verify(true).unwrap();
        let audit = pool.audit_frozen_roots(true).unwrap();
        assert!(audit.grouped_metadata.is_none());
        assert_eq!(
            audit.packed.unwrap().distinct_retained_objects_observed,
            checkpoint.objects
        );
    }
}

#[cfg(test)]
mod metered_inventory_tests {
    use super::*;
    use crate::format::{MetadataObject, Mode, TreeEntry};

    #[test]
    fn measured_checkpoint_inventory_preserves_exact_lengths_and_typed_gitlinks() {
        let temporary = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temporary.path()).unwrap();
        for (payload, valid) in [
            (&[7u8; 20][..], true),
            (&[0u8; 20][..], false),
            (&[9u8; 21][..], false),
        ] {
            let blob = pool.put_blob(payload, payload.len() as u64).unwrap();
            let tree = MetadataObject::Tree(vec![TreeEntry {
                name: b"outside".to_vec(),
                mode: Mode::Gitlink,
                child: blob,
            }]);
            let id = pool.put_metadata(&tree).unwrap();
            for deep in [false, true] {
                let checked = inventory(&pool, &[(Kind::Tree, id)], deep, None);
                if valid {
                    let (objects, bytes) = checked.unwrap();
                    assert_eq!(
                        objects,
                        BTreeMap::from([(id, Kind::Tree), (blob, Kind::Blob)])
                    );
                    assert_eq!(
                        bytes,
                        (tree.canonical().unwrap().len() + payload.len()) as u64
                    );
                } else {
                    assert_eq!(checked.unwrap_err().kind(), io::ErrorKind::InvalidData);
                }
            }
        }
    }
}
