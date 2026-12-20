//! An explicit machine-local immutable object pool with durable repository
//! enrollment. The registry is not yet a garbage-collection authority.
use crate::{
    format::Kind,
    io::{publish_new, read_bounded},
    object::ObjectId,
    pool::{
        GroupedMetadataObservation, GroupedMetadataStorage, LoosePool, MAX_METADATA_GROUPS,
        check_metadata_group_catalog, metadata_group_name,
    },
    repository::{Repository, database, database_read_only, read_pool_id, sql_error},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashSet},
    ffi::OsStr,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub use crate::pack_catalog::PackedInventory;
#[cfg(unix)]
pub use crate::pack_catalog::quarantine::{PackQuarantine, PackQuarantineRelease};
#[cfg(unix)]
pub use crate::pack_catalog::unseen::UnseenPackRelease;
mod checkpoint;
#[cfg(unix)]
mod loose_compaction;
#[cfg(unix)]
pub use loose_compaction::LooseCompaction;
#[cfg(unix)]
mod loose_quarantine;
#[cfg(unix)]
pub use loose_quarantine::{LooseQuarantine, LooseQuarantineBackup, LooseQuarantineRelease};
pub(crate) mod maintenance;
pub use checkpoint::{
    PoolCheckpoint, PoolCheckpointOptions, PoolRecoveryCheck, PoolRecoveryOptions,
};

const READY: &[u8] = b"RAVEL-SHARED-POOL 1\n";
const READY_COMPACT: &[u8] = b"RAVEL-SHARED-POOL 2\n";
const READY_GROUPS: &[u8] = b"RAVEL-SHARED-POOL 3\n";
const READY_GUARDED: &[u8] = b"RAVEL-SHARED-POOL 4\n";
const READY_GUARDED_METADATA: &[u8] = b"RAVEL-SHARED-POOL 5\n";
const BINDING: &str = "POOL_BINDING";
const REGISTRY_MEMBER_LIMIT: usize = 4096;
const FROZEN_TYPED_ROOT_LIMIT: usize = 1_000_000;

pub struct SharedPool {
    root: PathBuf,
    id: Uuid,
    layout: SharedStorage,
    lease: Option<std::sync::Arc<maintenance::SharedLease>>,
}

// The independent pool, not any attached repository database, declares
// whether its immutable base may contain the only copy of a retained object.
#[derive(Debug, Eq, PartialEq)]
enum SharedStorage {
    Ordinary,
    GuardedLoose,
    GuardedMetadata(crate::pool::MetadataGroupLayout),
    Compact(Option<GroupedMetadataStorage>),
    CompactGroups(Vec<GroupedMetadataStorage>),
}

impl SharedStorage {
    fn ready(&self) -> &'static [u8] {
        match self {
            Self::Ordinary => READY,
            Self::GuardedLoose => READY_GUARDED,
            Self::GuardedMetadata(_) => READY_GUARDED_METADATA,
            Self::Compact(_) => READY_COMPACT,
            Self::CompactGroups(_) => READY_GROUPS,
        }
    }

    fn guarded(&self) -> bool {
        matches!(self, Self::GuardedLoose | Self::GuardedMetadata(_))
    }

    fn has_metadata(&self) -> bool {
        matches!(
            self,
            Self::GuardedMetadata(_) | Self::Compact(Some(_)) | Self::CompactGroups(_)
        )
    }

    fn has_declared_metadata_file(&self, name: &OsStr) -> bool {
        match self {
            Self::Compact(Some(_))
            | Self::GuardedMetadata(crate::pool::MetadataGroupLayout::Single(_)) => {
                name == "metadata-v1.pack"
            }
            Self::CompactGroups(groups)
            | Self::GuardedMetadata(crate::pool::MetadataGroupLayout::Multiple(groups)) => {
                (0..groups.len()).any(|ordinal| name == metadata_group_name(ordinal).as_str())
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PoolMember {
    pub repository: Uuid,
    pub root: PathBuf,
}
#[derive(Debug, Serialize)]
pub struct PoolAudit {
    pub pool: Uuid,
    pub deep: bool,
    pub registered: usize,
    pub observed: usize,
    pub unverified_repositories: Vec<Uuid>,
    pub physical_objects: usize,
    pub object_file_bytes: u64,
    pub allocated_object_bytes: Option<u64>,
    pub unexpected_entries: usize,
    pub packed_layout_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed: Option<PackedPoolAudit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grouped_metadata: Option<GroupedPoolAudit>,
    pub retained_objects_observed: usize,
    pub retained_loose_file_bytes_observed: u64,
    pub allocated_retained_loose_bytes_observed: Option<u64>,
    pub objects_unseen_in_observed_roots: Option<usize>,
    pub loose_file_bytes_unseen_in_observed_roots: Option<u64>,
    pub allocated_loose_bytes_unseen_in_observed_roots: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frozen_root_capture: Option<FrozenRootCapture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub largest_unseen_loose_files: Option<Vec<UnseenLooseFile>>,
}

#[derive(Debug, Serialize)]
pub struct UnseenLooseFile {
    pub object: String,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct RankedLooseFile {
    rank_bytes: u64,
    object: Reverse<ObjectId>,
    file_bytes: u64,
    allocated_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct FrozenRootCapture {
    pub typed_roots: usize,
    pub root_set: String,
    pub writer_reservation_us: u64,
}

struct FrozenRoots {
    members: Vec<PoolMember>,
    roots: Vec<(Kind, ObjectId)>,
    root_set: ObjectId,
    receipt: FrozenRootCapture,
}

#[derive(Debug, Serialize)]
pub struct GroupedPoolAudit {
    #[serde(flatten)]
    pub physical: GroupedMetadataObservation,
    pub retained_grouped_only_observed: usize,
}

#[derive(Debug, Serialize)]
pub struct PackedPoolAudit {
    #[serde(flatten)]
    pub physical: PackedInventory,
    pub retained_packed_only_observed: usize,
    pub distinct_retained_objects_observed: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    schema: u8,
    pub(crate) id: Uuid,
    pub(crate) path: PathBuf,
}

impl SharedPool {
    pub fn initialize(into: &Path) -> io::Result<Self> {
        fs::create_dir(into)?;
        Self::initialize_at(into, Uuid::new_v4(), SharedStorage::Ordinary)
    }

    /// Create a fresh version-fenced shared pool. No existing pool is changed.
    pub fn initialize_guarded(into: &Path) -> io::Result<Self> {
        fs::create_dir(into)?;
        Self::initialize_at(into, Uuid::new_v4(), SharedStorage::GuardedLoose)
    }

    /// Observe whether compatible handles exclude maintenance at this instant.
    /// Does not grant a reusable lease, enumerate roots or modify anything.
    pub fn check_maintenance_idle(path: &Path, expected: Uuid) -> io::Result<()> {
        maintenance::check(path, expected)
    }

    fn initialize_at(into: &Path, id: Uuid, layout: SharedStorage) -> io::Result<Self> {
        let root = fs::canonicalize(into)?;
        publish_new(&root.join("ID"), id.to_string().as_bytes())?;
        LoosePool::open(&root)?;
        let mut c = database(&root, true)?;
        c.pragma_update(None, "journal_mode", "WAL")
            .map_err(sql_error)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute_batch(
            "CREATE TABLE shared_pool(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), uid TEXT NOT NULL
         ) STRICT;
         CREATE TABLE members(
            repository TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE
         ) WITHOUT ROWID, STRICT;
         PRAGMA user_version=1;",
        )
        .map_err(sql_error)?;
        tx.execute("INSERT INTO shared_pool VALUES(1,?1)", [id.to_string()])
            .map_err(sql_error)?;
        match &layout {
            SharedStorage::Ordinary => {}
            SharedStorage::GuardedLoose => {
                maintenance::create(&root)?;
                tx.execute_batch("PRAGMA user_version=4;")
                    .map_err(sql_error)?;
            }
            SharedStorage::GuardedMetadata(metadata) => {
                use crate::pool::MetadataGroupLayout;
                maintenance::create(&root)?;
                let groups = match metadata {
                    MetadataGroupLayout::Single(group) => std::slice::from_ref(group),
                    MetadataGroupLayout::Multiple(groups) => {
                        check_metadata_group_catalog(groups)?;
                        groups
                    }
                };
                tx.execute_batch(
                    "CREATE TABLE guarded_metadata_groups(
                        ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
                        records INTEGER NOT NULL CHECK(records>0),
                        bytes INTEGER NOT NULL CHECK(bytes>0)
                    ) STRICT;
                    PRAGMA user_version=5;",
                )
                .map_err(sql_error)?;
                for (ordinal, group) in groups.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO guarded_metadata_groups VALUES(?1,?2,?3)",
                        params![ordinal, group.records, group.bytes],
                    )
                    .map_err(sql_error)?;
                }
            }
            SharedStorage::Compact(grouped) => {
                tx.execute_batch(
                "CREATE TABLE compact_storage(
                     singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                     records INTEGER, bytes INTEGER,
                     CHECK((records IS NULL AND bytes IS NULL) OR
                           (records IS NOT NULL AND bytes IS NOT NULL AND records > 0 AND bytes > 0))
                 ) STRICT;
                 PRAGMA user_version=2;",
            )
            .map_err(sql_error)?;
                tx.execute(
                    "INSERT INTO compact_storage VALUES(1,?1,?2)",
                    params![grouped.map(|g| g.records), grouped.map(|g| g.bytes),],
                )
                .map_err(sql_error)?;
            }
            SharedStorage::CompactGroups(groups) => {
                check_metadata_group_catalog(groups)?;
                tx.execute_batch(
                    "CREATE TABLE compact_metadata_groups(
                         ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
                         records INTEGER NOT NULL CHECK(records>0),
                         bytes INTEGER NOT NULL CHECK(bytes>0)
                     ) STRICT;
                     PRAGMA user_version=3;",
                )
                .map_err(sql_error)?;
                for (ordinal, group) in groups.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO compact_metadata_groups VALUES(?1,?2,?3)",
                        params![ordinal, group.records, group.bytes],
                    )
                    .map_err(sql_error)?;
                }
            }
        }
        tx.commit().map_err(sql_error)?;
        let lease = if layout.guarded() {
            Some(maintenance::shared(&root)?)
        } else {
            None
        };
        publish_new(&root.join("READY"), layout.ready())?;
        #[cfg(unix)]
        File::open(nonempty_parent(into))?.sync_all()?;
        Ok(Self {
            root,
            id,
            layout,
            lease,
        })
    }
    /// Deep physical inventory under an exclusive compatible version fence.
    /// The lease and root reservations are never handed to the caller.
    pub fn audit_guarded(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        limit: usize,
    ) -> io::Result<PoolAudit> {
        Self::inspect_guarded(path, expected_pool, Some(expected_roots), limit)
    }

    /// Capture the current root-set receipt or verify an independently pinned
    /// one. This read-only observation is not authority for an apply.
    pub fn inspect_guarded(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: Option<ObjectId>,
        limit: usize,
    ) -> io::Result<PoolAudit> {
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded shared pool changed during inventory opening",
            ));
        }
        if limit == 0 {
            pool.audit_observed(true, true, 0, expected_roots, || {})
        } else {
            pool.audit_frozen_largest_unseen_at(limit, expected_roots)
        }
    }

    /// Quarantine a fully superseded registered pack, or preview the exact
    /// legacy remapping required to do so. Never deletes the archived copy.
    #[cfg(unix)]
    pub fn quarantine_guarded_pack(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        pack: ObjectId,
        expect_plan: Option<ObjectId>,
    ) -> io::Result<PackQuarantine> {
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease.clone()))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded shared pool changed during pack quarantine opening",
            ));
        }
        let verify_roots = || pool.audit_frozen_roots_at(true, expected_roots).map(|_| ());
        verify_roots()?;
        let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
        if !lease.covers_directory(&root)? {
            return Err(invalid("guarded pool moved after its quarantine proof"));
        }
        crate::pack_catalog::quarantine::retire(
            &root,
            &pool.root,
            expected_pool,
            expected_roots,
            pack,
            expect_plan,
            verify_roots,
        )
    }

    /// Release only the archive of a previously completed guarded quarantine
    /// and only when its contents are still safely represented in live packs.
    #[cfg(unix)]
    pub fn release_guarded_quarantine(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        pack: ObjectId,
        expect_plan: Option<ObjectId>,
    ) -> io::Result<PackQuarantineRelease> {
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease.clone()))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded pool changed during quarantine release opening",
            ));
        }
        pool.audit_frozen_roots_at(true, expected_roots)?;
        let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
        if !lease.covers_directory(&root)? {
            return Err(invalid("guarded pool moved after its release proof"));
        }
        crate::pack_catalog::quarantine::release(
            &root,
            &pool.root,
            expected_pool,
            pack,
            expect_plan,
        )
    }

    /// Retire a wholly unretained, non-overlapping pack only against
    /// an independent verified backup. Nothing chooses candidate packs.
    #[cfg(unix)]
    pub fn release_unseen_pack(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        pack: ObjectId,
        backup: &Path,
        expect_plan: Option<ObjectId>,
    ) -> io::Result<UnseenPackRelease> {
        Self::release_unseen_pack_with_survivors(
            path,
            expected_pool,
            expected_roots,
            pack,
            backup,
            None,
            expect_plan,
        )
    }

    /// Keep only a separately verified, explicitly named survivor subset.
    #[cfg(unix)]
    pub fn release_unseen_pack_with_survivors(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        pack: ObjectId,
        backup: &Path,
        survivors: Option<&Path>,
        expect_plan: Option<ObjectId>,
    ) -> io::Result<UnseenPackRelease> {
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease.clone()))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid("guarded pool changed before packed release"));
        }
        let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
        if !lease.covers_directory(&root)? {
            return Err(invalid("guarded pool moved before packed release"));
        }
        let physical = same_file::Handle::from_file(root.try_clone()?.into_std_file())?;
        let backup = loose_quarantine::independent_path(&pool, backup)?;
        let survivors = survivors
            .map(|path| loose_quarantine::independent_path(&pool, path))
            .transpose()?;
        let verify_roots = |ids: &[ObjectId]| {
            if !lease.covers(&pool.root)? {
                return Err(invalid("guarded pool moved during packed release"));
            }
            let frozen = pool.capture_frozen_roots(true, &physical, || {})?;
            if frozen.root_set != expected_roots {
                return Err(invalid(
                    "packed release did not observe the expected guarded root set",
                ));
            }
            let storage = pool.objects()?;
            if storage.open_identity()? != physical {
                return Err(invalid(
                    "guarded object pool no longer matches its captured identity",
                ));
            }
            crate::verify::walk_in_pool(
                &storage,
                frozen.roots,
                |_, id| {
                    if ids.binary_search(&id).is_ok() {
                        return Err(invalid("selected pack contains an enrolled retained Blob"));
                    }
                    Ok(())
                },
                |id| storage.verify_blob(id),
            )
            .map(|_| ())
        };
        crate::pack_catalog::unseen::release(
            &root,
            &pool.root,
            crate::pack_catalog::unseen::Selection {
                owner: expected_pool,
                roots: expected_roots,
                pack,
                expected: expect_plan,
            },
            &backup,
            survivors.as_deref(),
            verify_roots,
        )
    }

    pub(crate) fn is_maintenance_owner(&self) -> bool {
        self.lease.as_ref().is_some_and(|lease| lease.exclusive())
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_lease(path, None)
    }

    fn open_with_lease(
        path: &Path,
        held: Option<std::sync::Arc<maintenance::SharedLease>>,
    ) -> io::Result<Self> {
        let root = fs::canonicalize(path)?;
        let ready = root.join("READY");
        if !fs::symlink_metadata(&ready)?.is_file() {
            return Err(invalid("not a ready Ravel shared pool"));
        }
        let ready = read_bounded(File::open(ready)?, READY.len() as u64)?;
        if ready != READY
            && ready != READY_COMPACT
            && ready != READY_GROUPS
            && ready != READY_GUARDED
            && ready != READY_GUARDED_METADATA
        {
            return Err(invalid("not a ready Ravel shared pool"));
        }
        let lease = match (
            held,
            ready == READY_GUARDED || ready == READY_GUARDED_METADATA,
        ) {
            (Some(lease), true) if lease.exclusive() && lease.covers(&root)? => Some(lease),
            (Some(_), _) => {
                return Err(invalid("maintenance lease does not match the guarded pool"));
            }
            (None, true) => Some(maintenance::shared(&root)?),
            (None, false) => None,
        };
        let id = read_pool_id(&root)?;
        LoosePool::open_existing_with_lease(&root, lease.clone())?;
        let c = database(&root, false)?;
        let version: u32 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        let layout = match (version, ready.as_slice()) {
            (1, READY) => SharedStorage::Ordinary,
            (4, READY_GUARDED) => SharedStorage::GuardedLoose,
            (5, READY_GUARDED_METADATA) => {
                use crate::pool::MetadataGroupLayout;
                let mut query = c.prepare(
                    "SELECT ordinal,records,bytes FROM guarded_metadata_groups ORDER BY ordinal LIMIT ?1",
                ).map_err(sql_error)?;
                let mut rows = query.query([MAX_METADATA_GROUPS + 1]).map_err(sql_error)?;
                let mut groups = Vec::new();
                while let Some(row) = rows.next().map_err(sql_error)? {
                    let ordinal: usize = row.get(0).map_err(sql_error)?;
                    if ordinal != groups.len() || ordinal >= MAX_METADATA_GROUPS {
                        return Err(invalid("guarded metadata group ordinals are not canonical"));
                    }
                    groups.push(GroupedMetadataStorage {
                        records: row.get(1).map_err(sql_error)?,
                        bytes: row.get(2).map_err(sql_error)?,
                    });
                }
                let metadata = if let [group] = groups.as_slice() {
                    if group.records == 0 || group.bytes == 0 {
                        return Err(invalid("invalid guarded metadata group declaration"));
                    }
                    MetadataGroupLayout::Single(*group)
                } else {
                    check_metadata_group_catalog(&groups)?;
                    MetadataGroupLayout::Multiple(groups)
                };
                SharedStorage::GuardedMetadata(metadata)
            }
            (2, READY_COMPACT) => {
                let (records, bytes) = c
                    .query_row(
                        "SELECT records, bytes FROM compact_storage WHERE singleton=1",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, Option<usize>>(0)?,
                                row.get::<_, Option<u64>>(1)?,
                            ))
                        },
                    )
                    .map_err(sql_error)?;
                let grouped = match (records, bytes) {
                    (None, None) => None,
                    (Some(records), Some(bytes)) if records > 0 && bytes > 0 => {
                        Some(GroupedMetadataStorage { records, bytes })
                    }
                    _ => {
                        return Err(invalid(
                            "inconsistent compact shared pool metadata declaration",
                        ));
                    }
                };
                SharedStorage::Compact(grouped)
            }
            (3, READY_GROUPS) => {
                let mut query = c.prepare(
                    "SELECT ordinal,records,bytes FROM compact_metadata_groups ORDER BY ordinal LIMIT ?1",
                ).map_err(sql_error)?;
                let mut rows = query.query([MAX_METADATA_GROUPS + 1]).map_err(sql_error)?;
                let mut groups = Vec::new();
                while let Some(row) = rows.next().map_err(sql_error)? {
                    let ordinal: usize = row.get(0).map_err(sql_error)?;
                    if ordinal != groups.len() || ordinal >= MAX_METADATA_GROUPS {
                        return Err(invalid(
                            "shared pool metadata group ordinals are not canonical",
                        ));
                    }
                    groups.push(GroupedMetadataStorage {
                        records: row.get(1).map_err(sql_error)?,
                        bytes: row.get(2).map_err(sql_error)?,
                    });
                }
                check_metadata_group_catalog(&groups)?;
                SharedStorage::CompactGroups(groups)
            }
            _ => return Err(invalid("unknown or mismatched shared pool format floor")),
        };
        let recorded: String = c
            .query_row("SELECT uid FROM shared_pool WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .map_err(sql_error)?;
        if recorded != id.to_string() {
            return Err(invalid("shared pool registry does not match its identity"));
        }
        Ok(Self {
            root,
            id,
            layout,
            lease,
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub(crate) fn allows_packed_rebind(&self) -> bool {
        self.compact_layout() || matches!(self.layout, SharedStorage::GuardedLoose)
    }

    pub(crate) fn compact_layout(&self) -> bool {
        !matches!(
            self.layout,
            SharedStorage::Ordinary | SharedStorage::GuardedLoose
        )
    }
    pub(crate) fn same_storage_layout(&self, other: &Self) -> bool {
        self.layout == other.layout
    }
    pub fn members(&self) -> io::Result<Vec<PoolMember>> {
        self.read_members(&database(&self.root, false)?, REGISTRY_MEMBER_LIMIT)
    }

    fn read_members(&self, c: &Connection, limit: usize) -> io::Result<Vec<PoolMember>> {
        let mut query = c
            .prepare("SELECT repository,root FROM members ORDER BY repository LIMIT ?1")
            .map_err(sql_error)?;
        let members = query
            .query_map([limit + 1], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sql_error)?
            .map(|row| {
                let (id, path) = row.map_err(sql_error)?;
                let repository = Uuid::parse_str(&id).map_err(io::Error::other)?;
                let root = PathBuf::from(path);
                if repository.get_version_num() != 4
                    || repository.to_string() != id
                    || !root.is_absolute()
                {
                    return Err(invalid("invalid shared pool member record"));
                }
                Ok(PoolMember { repository, root })
            })
            .collect::<io::Result<Vec<_>>>()?;
        if members.len() > limit {
            return Err(invalid(
                "shared pool enrollment exceeds its observation bound",
            ));
        }
        Ok(members)
    }

    /// Advisory inventory. Per-repository read transactions are coherent,
    /// but they do not freeze other participants or writers across the pool.
    pub fn audit(&self, deep: bool) -> io::Result<PoolAudit> {
        self.audit_with(deep, || {})
    }

    fn audit_with(&self, deep: bool, verified_read: impl FnMut()) -> io::Result<PoolAudit> {
        self.audit_observed(deep, false, 0, None, verified_read)
    }

    /// Capture one advisory root set across cooperating registered writers.
    /// Neither the later physical scan nor any reclamation is fenced.
    pub fn audit_frozen_roots(&self, deep: bool) -> io::Result<PoolAudit> {
        self.audit_observed(deep, true, 0, None, || {})
    }

    /// Advisory ranking of loose files unseen in one completed deep frozen
    /// root observation. It is not a deletion or reclamation decision.
    pub fn audit_frozen_largest_unseen(&self, limit: usize) -> io::Result<PoolAudit> {
        self.audit_frozen_largest_unseen_at(limit, None)
    }

    pub fn audit_frozen_largest_unseen_at(
        &self,
        limit: usize,
        expected: Option<ObjectId>,
    ) -> io::Result<PoolAudit> {
        if !(1..=64).contains(&limit) {
            return Err(invalid(
                "the unseen loose-file detail limit must be between 1 and 64",
            ));
        }
        self.audit_observed(true, true, limit, expected, || {})
    }

    /// Refuse a different captured root set before walking object payloads.
    /// A matching receipt is only about the bounded metadata observation.
    pub fn audit_frozen_roots_at(&self, deep: bool, expected: ObjectId) -> io::Result<PoolAudit> {
        self.audit_observed(deep, true, 0, Some(expected), || {})
    }

    fn audit_observed(
        &self,
        deep: bool,
        freeze: bool,
        limit: usize,
        expected: Option<ObjectId>,
        mut verified_read: impl FnMut(),
    ) -> io::Result<PoolAudit> {
        const VERIFIED_BLOB_MEMO: usize = 65_536;
        const LIMIT: usize = 1_000_000;
        let root = Dir::open_ambient_dir(&self.root, ambient_authority())?;
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        let identity = root.open_with("ID", &options)?;
        if !identity.metadata()?.is_file()
            || read_bounded(identity, 64)? != self.id.to_string().as_bytes()
        {
            return Err(invalid(
                "different pool occupies the requested inventory root",
            ));
        }
        let pack_directory = match root.open_dir_nofollow("packs") {
            Ok(directory) => Some(directory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let packed_layout_present = pack_directory.is_some();
        if limit != 0 && (packed_layout_present || self.compact_layout()) {
            return Err(invalid(
                "unseen file details are limited to loose-only pools",
            ));
        }
        let objects = root.open_dir_nofollow("objects").map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("open shared pool objects directory: {err}"),
            )
        })?;
        let identity = same_file::Handle::from_file(root.try_clone()?.into_std_file())?;
        let (members, uncertain, mut retained, frozen) = if freeze {
            let frozen = self.capture_frozen_roots(deep, &identity, || {})?;
            if let Some(expected) = expected.filter(|expected| *expected != frozen.root_set) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "captured shared pool root set changed: expected {expected}, observed {}",
                        frozen.receipt.root_set,
                    ),
                ));
            }
            let pool = self.objects()?;
            if pool.open_identity()? != identity {
                return Err(invalid(
                    "shared pool changed after capturing registered roots",
                ));
            }
            let mut retained = HashSet::new();
            crate::verify::walk_in_pool(
                &pool,
                frozen.roots,
                |_, id| {
                    retained.insert(id);
                    Ok(())
                },
                |id| {
                    if deep {
                        pool.verify_blob(id).map(|()| verified_read())
                    } else {
                        pool.blob_envelope(id)
                    }
                },
            )?;
            (frozen.members, Vec::new(), retained, Some(frozen.receipt))
        } else {
            let members = self.members()?;
            let mut checked_blobs = HashSet::new();
            let mut retained = HashSet::new();
            let mut uncertain = Vec::new();
            for member in &members {
                let result = Repository::open(&member.root).and_then(|repo| {
                    self.verify_observed_member(&repo, member, &identity)?;
                    if !deep {
                        return repo.retained_object_ids(false);
                    }
                    repo.retained_with_blob_check(true, |id| {
                        // Scope a positive proof to this physical pool and this
                        // audit only. Every member still walks its own typed graph.
                        if !checked_blobs.contains(&id) {
                            repo.pool().verify_blob(id)?;
                            verified_read();
                            if checked_blobs.len() < VERIFIED_BLOB_MEMO {
                                checked_blobs.insert(id);
                            }
                        }
                        Ok(())
                    })
                });
                match result {
                    Ok(ids) => {
                        extend_retained(&mut retained, ids, LIMIT)?;
                    }
                    Err(_) => uncertain.push(member.repository),
                }
            }
            (members, uncertain, retained, None)
        };
        let retained_root_count = retained.len();
        let mut physical_objects = 0usize;
        let mut retained_present = 0usize;
        let mut file_bytes = 0u64;
        let mut retained_file_bytes = 0u64;
        #[cfg(unix)]
        let mut allocated = Some(0u64);
        #[cfg(unix)]
        let mut allocated_retained = Some(0u64);
        #[cfg(not(unix))]
        let allocated = None;
        #[cfg(not(unix))]
        let allocated_retained = None;
        let mut unexpected = 0usize;
        let mut examined = 0usize;
        let mut largest = BinaryHeap::<Reverse<RankedLooseFile>>::with_capacity(limit);
        for shard in objects.entries()? {
            let shard = shard?;
            examined += 1;
            if examined > LIMIT {
                return Err(invalid("shared pool inventory exceeds its budget"));
            }
            let shard_name = shard.file_name();
            if self.layout.has_declared_metadata_file(&shard_name) {
                continue;
            }
            let Some(prefix) = shard_name
                .to_str()
                .and_then(|name| hex_byte(name.as_bytes()))
            else {
                unexpected += 1;
                continue;
            };
            if !shard.file_type()?.is_dir() {
                unexpected += 1;
                continue;
            }
            // Keep each scan anchored to an actual child directory, not a
            // path that could be replaced with a link after the type check.
            let shard_dir = objects.open_dir_nofollow(&shard_name)?;
            for entry in shard_dir.entries()? {
                let entry = entry?;
                examined += 1;
                if examined > LIMIT {
                    return Err(invalid("shared pool inventory exceeds its budget"));
                }
                let suffix = entry.file_name();
                let Some(id) = suffix
                    .to_str()
                    .and_then(|name| audit_object_id(prefix, name))
                else {
                    unexpected += 1;
                    continue;
                };
                let meta = entry.metadata()?;
                if !meta.is_file() {
                    unexpected += 1;
                    continue;
                }
                physical_objects += 1;
                let observed = retained.remove(&id);
                if observed {
                    retained_present += 1;
                }
                file_bytes = file_bytes
                    .checked_add(meta.len())
                    .ok_or_else(|| invalid("shared pool byte total overflow"))?;
                if observed {
                    // This prefix is bounded by the checked loose-file total.
                    retained_file_bytes += meta.len();
                }
                #[cfg(unix)]
                let physical = {
                    use cap_std::fs::MetadataExt;
                    meta.blocks().checked_mul(512)
                };
                #[cfg(not(unix))]
                let physical = None;
                #[cfg(unix)]
                {
                    let add = |bytes: u64| physical.and_then(|n| bytes.checked_add(n));
                    allocated = allocated.and_then(add);
                    if observed {
                        allocated_retained = allocated_retained.and_then(add);
                    }
                }
                if !observed && limit != 0 {
                    #[cfg(unix)]
                    let rank_bytes = physical.unwrap_or_else(|| meta.len());
                    #[cfg(not(unix))]
                    let rank_bytes = meta.len();
                    let candidate = RankedLooseFile {
                        rank_bytes,
                        object: Reverse(id),
                        file_bytes: meta.len(),
                        allocated_bytes: physical,
                    };
                    if largest.len() < limit {
                        largest.push(Reverse(candidate));
                    } else if let Some(mut smallest) = largest.peek_mut() {
                        if candidate > smallest.0 {
                            *smallest = Reverse(candidate);
                        }
                    }
                }
            }
        }
        let all_observed = uncertain.is_empty()
            && !members.is_empty()
            && !packed_layout_present
            && !self.compact_layout()
            && unexpected == 0
            && retained_present == retained_root_count;
        if limit != 0 && !all_observed {
            return Err(invalid(
                "unseen file details require a complete loose-root observation without packs or unexpected entries",
            ));
        }
        let largest_loose_unseen = (limit != 0).then(|| {
            largest
                .into_sorted_vec()
                .into_iter()
                .map(|Reverse(file)| UnseenLooseFile {
                    object: file.object.0.to_string(),
                    file_bytes: file.file_bytes,
                    allocated_bytes: file.allocated_bytes,
                })
                .collect()
        });
        // The loose scan removed only its in-memory membership probes
        // for IDs seen there. Match remaining exact roots while the packed
        // snapshot is alive, without retaining a second full locator table.
        let grouped_metadata = if self.layout.has_metadata() {
            let pool = self.objects()?;
            if pool.open_identity()? != identity {
                return Err(invalid(
                    "shared pool changed during grouped storage observation",
                ));
            }
            pool.observe_grouped_metadata(|id| retained.remove(&id))?
                .map(
                    |(physical, retained_grouped_only_observed)| GroupedPoolAudit {
                        physical,
                        retained_grouped_only_observed,
                    },
                )
        } else {
            None
        };
        let grouped_retained = grouped_metadata
            .as_ref()
            .map_or(0, |r| r.retained_grouped_only_observed);
        let (packed, retained_packed_only_observed) = match pack_directory {
            Some(directory) => {
                let (physical, logical) = if self.is_maintenance_owner() {
                    crate::pack_catalog::inventory_guarded(
                        &directory,
                        &self.root.join("packs"),
                        &retained,
                    )?
                } else {
                    crate::pack_catalog::inventory(
                        &directory,
                        &self.root.join("packs"),
                        deep,
                        &retained,
                    )?
                };
                (Some(physical), logical)
            }
            None => (None, 0),
        };
        Ok(PoolAudit {
            pool: self.id,
            deep,
            registered: members.len(),
            observed: members.len() - uncertain.len(),
            unverified_repositories: uncertain,
            physical_objects,
            object_file_bytes: file_bytes,
            allocated_object_bytes: allocated,
            unexpected_entries: unexpected,
            packed_layout_present,
            packed: packed.map(|physical| PackedPoolAudit {
                physical,
                retained_packed_only_observed,
                distinct_retained_objects_observed: retained_present
                    + retained_packed_only_observed
                    + grouped_retained,
            }),
            grouped_metadata,
            retained_objects_observed: retained_present,
            retained_loose_file_bytes_observed: retained_file_bytes,
            allocated_retained_loose_bytes_observed: allocated_retained,
            objects_unseen_in_observed_roots: all_observed
                .then_some(physical_objects - retained_present),
            loose_file_bytes_unseen_in_observed_roots: all_observed
                .then_some(file_bytes - retained_file_bytes),
            allocated_loose_bytes_unseen_in_observed_roots: all_observed
                .then(|| allocated?.checked_sub(allocated_retained?))
                .flatten(),
            frozen_root_capture: frozen,
            largest_unseen_loose_files: largest_loose_unseen,
        })
    }

    fn verify_observed_member(
        &self,
        repo: &Repository,
        member: &PoolMember,
        identity: &same_file::Handle,
    ) -> io::Result<()> {
        if repo.info().id != member.repository
            || repo.info().pool_id != self.id
            || &repo.pool().open_identity()? != identity
        {
            return Err(invalid(
                "shared pool observation found a different repository or physical pool",
            ));
        }
        Ok(())
    }

    fn capture_frozen_roots(
        &self,
        deep: bool,
        physical: &same_file::Handle,
        captured: impl FnOnce(),
    ) -> io::Result<FrozenRoots> {
        if self.is_maintenance_owner() {
            return self.capture_guarded_roots(deep, physical, captured);
        }
        const MAX_MEMBERS: usize = 16;
        const CAPTURE_CHECK: Duration = Duration::from_millis(250);
        let mut registry = database(&self.root, false)?;
        registry.busy_timeout(Duration::ZERO).map_err(sql_error)?;
        let members = self.read_members(&registry, MAX_MEMBERS)?;
        if members.is_empty() {
            return Err(invalid(
                "a frozen root capture requires registered repositories",
            ));
        }
        // Resolve and open physical peers before reserving any writer.
        let mut reservations = Vec::with_capacity(members.len());
        for member in &members {
            let repo = if self.is_maintenance_owner() {
                Repository::open_for_guarded_audit(&member.root, self)?
            } else {
                Repository::open(&member.root)?
            };
            self.verify_observed_member(&repo, member, physical)?;
            let member_db = database(&repo.info().root.join(".ravel"), false)?;
            member_db.busy_timeout(Duration::ZERO).map_err(sql_error)?;
            reservations.push((repo, member_db));
        }
        let membership = registry
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(root_lock_error)?;
        let started = Instant::now();
        if self.read_members(&membership, MAX_MEMBERS)? != members {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared pool enrollment changed; retry the root capture",
            ));
        }
        let check_time = || {
            if started.elapsed() > CAPTURE_CHECK {
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "shared root capture exceeded its observation window",
                ))
            } else {
                Ok(())
            }
        };
        for (_, member_db) in &reservations {
            check_time()?;
            member_db
                .execute_batch("BEGIN IMMEDIATE")
                .map_err(root_lock_error)?;
        }
        let mut roots = HashSet::new();
        // All reservations precede the first root read. Unlike the default
        // advisory scan, the selected DB states overlap in time.
        for (repo, c) in &reservations {
            check_time()?;
            crate::journal::ensure_idle(c)?;
            let (member_roots, _) = repo.capture_verification_roots(c, deep)?;
            extend_frozen_roots(&mut roots, member_roots)?;
        }
        captured();
        check_time()?;
        drop(reservations);
        drop(membership);
        let writer_reservation_us = started.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
        Ok(self.frozen_capture(roots, members, writer_reservation_us))
    }

    /// The already-held exclusive pool lease excludes both metadata writers
    /// and new enrollments for all cooperating repositories. Unlike the
    /// advisory freeze, it does not need a simultaneous SQLite reservation
    /// and open repository handle for every member.
    fn capture_guarded_roots(
        &self,
        deep: bool,
        physical: &same_file::Handle,
        captured: impl FnOnce(),
    ) -> io::Result<FrozenRoots> {
        let mut registry = database_read_only(&self.root)?;
        let snapshot = registry.transaction().map_err(sql_error)?;
        let members = self.read_members(&snapshot, REGISTRY_MEMBER_LIMIT)?;
        if members.is_empty() {
            return Err(invalid(
                "a frozen root capture requires registered repositories",
            ));
        }
        let mut roots = HashSet::new();
        for member in &members {
            let repo = Repository::open_for_guarded_audit(&member.root, self)?;
            self.verify_observed_member(&repo, member, physical)?;
            let mut database = database_read_only(&repo.info().root.join(".ravel"))?;
            let selected = database.transaction().map_err(sql_error)?;
            crate::journal::ensure_idle(&selected)?;
            let (member_roots, _) = repo.capture_verification_roots(&selected, deep)?;
            extend_frozen_roots(&mut roots, member_roots)?;
            selected.commit().map_err(sql_error)?;
        }
        captured();
        snapshot.commit().map_err(sql_error)?;
        Ok(self.frozen_capture(roots, members, 0))
    }

    fn frozen_capture(
        &self,
        roots: HashSet<(Kind, ObjectId)>,
        members: Vec<PoolMember>,
        writer_reservation_us: u64,
    ) -> FrozenRoots {
        let mut roots: Vec<_> = roots.into_iter().collect();
        roots.sort_unstable_by_key(|(kind, id)| (*kind as u8, *id));
        let root_set = observed_root_identity(self.id, &members, &roots);
        let receipt = FrozenRootCapture {
            typed_roots: roots.len(),
            root_set: root_set.to_string(),
            writer_reservation_us,
        };
        FrozenRoots {
            members,
            roots,
            root_set,
            receipt,
        }
    }

    pub(crate) fn objects(&self) -> io::Result<LoosePool> {
        let pool = LoosePool::open_existing_with_lease(&self.root, self.lease.clone())?;
        match &self.layout {
            SharedStorage::Ordinary
            | SharedStorage::GuardedLoose
            | SharedStorage::Compact(None) => {}
            SharedStorage::Compact(Some(group))
            | SharedStorage::GuardedMetadata(crate::pool::MetadataGroupLayout::Single(group)) => {
                pool.attach_declared_metadata_group(*group)?;
            }
            SharedStorage::CompactGroups(groups)
            | SharedStorage::GuardedMetadata(crate::pool::MetadataGroupLayout::Multiple(groups)) => {
                pool.attach_declared_metadata_groups(groups)?;
            }
        }
        Ok(pool)
    }
    pub(crate) fn enroll(&self, repository: Uuid, root: &Path) -> io::Result<()> {
        let root = member_path(root)?;
        let mut c = database(&self.root, false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO members VALUES(?1,?2) ON CONFLICT(repository) DO NOTHING",
            params![repository.to_string(), root],
        )
        .map_err(sql_error)?;
        require_member(&tx, repository, root)?;
        tx.commit().map_err(sql_error)
    }
    pub(crate) fn require_member(&self, repository: Uuid, root: &Path) -> io::Result<()> {
        require_member(
            &database(&self.root, false)?,
            repository,
            member_path(root)?,
        )
    }

    pub(crate) fn write_binding(&self, metadata: &Path, owner: &Path) -> io::Result<()> {
        self.require_independent(owner)?;
        member_path(&self.root)?;
        member_path(owner)?;
        publish_new(
            &metadata.join(BINDING),
            &serde_json::to_vec(&Binding {
                schema: 1,
                id: self.id,
                path: self.root.clone(),
            })
            .map_err(io::Error::other)?,
        )
    }
    pub(crate) fn observed_binding(metadata: &Path) -> io::Result<Option<(Binding, Vec<u8>)>> {
        let directory = Dir::open_ambient_dir(metadata, ambient_authority())?;
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        let existing = match directory.open_with(BINDING, &options) {
            Ok(file) if file.metadata()?.is_file() => file,
            Ok(_) => return Err(invalid("shared pool binding is not an ordinary file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let bytes = read_bounded(existing, 8192)?;
        let binding: Binding = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if binding.schema != 1 || !binding.path.is_absolute() {
            return Err(invalid("invalid shared pool binding"));
        }
        Ok(Some((binding, bytes)))
    }

    pub(crate) fn binding(metadata: &Path, owner: &Path) -> io::Result<Option<Self>> {
        let Some((binding, _)) = Self::observed_binding(metadata)? else {
            return Ok(None);
        };
        let pool = Self::open(&binding.path)?;
        pool.require_independent(owner)?;
        if pool.id != binding.id || pool.root != binding.path {
            return Err(invalid("different pool occupies the stored shared binding"));
        }
        Ok(Some(pool))
    }

    pub(crate) fn replace_binding(&self, metadata: &Path, expected: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let bytes = serde_json::to_vec(&Binding {
            schema: 1,
            id: self.id,
            path: self.root.clone(),
        })
        .map_err(io::Error::other)?;
        let mut file = tempfile::NamedTempFile::new_in(metadata)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        let (_, current) = Self::observed_binding(metadata)?
            .ok_or_else(|| invalid("shared binding disappeared during relocation"))?;
        if current != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared binding changed during validation",
            ));
        }
        relocation_cut("before-pointer");
        file.persist(metadata.join(BINDING))
            .map_err(|error| error.error)?;
        relocation_cut("after-pointer");
        #[cfg(unix)]
        File::open(metadata)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn require_independent(&self, owner: &Path) -> io::Result<()> {
        if self.root.starts_with(owner) || owner.starts_with(&self.root) {
            return Err(invalid(
                "shared pool and repository roots cannot contain each other",
            ));
        }
        Ok(())
    }
}
fn observed_root_identity(
    pool: Uuid,
    members: &[PoolMember],
    roots: &[(Kind, ObjectId)],
) -> ObjectId {
    let mut scope = blake3::Hasher::new();
    scope.update(b"RAVEL\0SHARED-POOL-OBSERVED-ROOT-SET\0");
    scope.update(&1u16.to_le_bytes());
    scope.update(pool.as_bytes());
    scope.update(&(members.len() as u64).to_le_bytes());
    for member in members {
        scope.update(member.repository.as_bytes());
    }
    scope.update(&(roots.len() as u64).to_le_bytes());
    for (kind, id) in roots {
        scope.update(&[*kind as u8]);
        scope.update(&id.0);
    }
    ObjectId(*scope.finalize().as_bytes())
}
fn root_lock_error(error: rusqlite::Error) -> io::Error {
    if let rusqlite::Error::SqliteFailure(detail, _) = &error {
        if matches!(
            detail.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
        ) {
            return io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared root capture refused a busy writer; retry after publication",
            );
        }
    }
    sql_error(error)
}

fn extend_retained(
    retained: &mut HashSet<ObjectId>,
    ids: HashSet<ObjectId>,
    limit: usize,
) -> io::Result<()> {
    if ids.len() <= limit.saturating_sub(retained.len()) {
        retained.extend(ids);
        return Ok(());
    }
    // Don't reserve space for an entire incompatible union only to reject it.
    for id in ids {
        if retained.len() == limit && !retained.contains(&id) {
            return Err(invalid("shared pool root union exceeds its budget"));
        }
        retained.insert(id);
    }
    Ok(())
}

fn hex_byte(pair: &[u8]) -> Option<u8> {
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        }
    }
    let [high, low] = pair else {
        return None;
    };
    Some((nibble(*high)? << 4) | nibble(*low)?)
}

fn audit_object_id(prefix: u8, suffix: &str) -> Option<ObjectId> {
    if suffix.len() != 62 {
        return None;
    }
    let mut raw = [0; 32];
    raw[0] = prefix;
    for (field, pair) in raw[1..].iter_mut().zip(suffix.as_bytes().chunks_exact(2)) {
        *field = hex_byte(pair)?;
    }
    Some(ObjectId(raw))
}
fn require_member(c: &rusqlite::Connection, repository: Uuid, root: &str) -> io::Result<()> {
    let stored: Option<String> = c
        .query_row(
            "SELECT root FROM members WHERE repository=?1",
            [repository.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if stored.as_deref() != Some(root) {
        return Err(invalid(
            "shared pool enrollment does not match this repository and path",
        ));
    }
    Ok(())
}
fn member_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("shared pool bindings require a portable absolute local path"))
}
fn relocation_cut(_phase: &str) {
    #[cfg(test)]
    if std::env::var("RAVEL_TEST_POOL_REBIND_CUT").ok().as_deref() == Some(_phase) {
        std::process::exit(93);
    }
}

#[cfg(unix)]
fn nonempty_parent(into: &Path) -> &Path {
    into.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn extend_frozen_roots(
    roots: &mut HashSet<(Kind, ObjectId)>,
    entries: Vec<(Kind, ObjectId)>,
) -> io::Result<()> {
    for entry in entries {
        if roots.insert(entry) && roots.len() > FROZEN_TYPED_ROOT_LIMIT {
            return Err(invalid(
                "frozen shared root capture exceeds its typed-root budget",
            ));
        }
    }
    Ok(())
}

fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

#[cfg(test)]
mod audit_names {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn advisory_top_files_rank_only_the_complete_frozen_loose_observation() {
        let temp = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&temp.path().join("storage")).unwrap();
        let root = temp.path().join("member");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize_shared(&root, &pool).unwrap();
        fs::write(root.join("retained"), vec![5; 80 << 10]).unwrap();
        repo.stage_files(vec!["retained".parse().unwrap()]).unwrap();
        let medium = vec![7; 13 << 10];
        let large = vec![11; 43 << 10];
        let loose = pool.objects().unwrap();
        loose.put_blob(b"smaller".as_slice(), 7).unwrap();
        let medium_id = loose
            .put_blob(medium.as_slice(), medium.len() as u64)
            .unwrap();
        let large_id = loose
            .put_blob(large.as_slice(), large.len() as u64)
            .unwrap();
        let ordinary = pool.audit_frozen_roots(true).unwrap();
        assert_eq!(ordinary.objects_unseen_in_observed_roots, Some(3));
        assert!(ordinary.largest_unseen_loose_files.is_none());
        let detailed = pool.audit_frozen_largest_unseen(2).unwrap();
        let rows = detailed.largest_unseen_loose_files.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].object, large_id.to_string());
        assert_eq!(rows[1].object, medium_id.to_string());
        assert_eq!(rows[0].file_bytes, large.len() as u64 + 24);
        assert_eq!(detailed.physical_objects, ordinary.physical_objects);
        assert!(pool.audit_frozen_largest_unseen(0).is_err());
        assert!(pool.audit_frozen_largest_unseen(65).is_err());

        // Incomplete physical evidence must not yield an apparently
        // authoritative shortlist. Nothing is deleted by either request.
        fs::write(pool.root().join("objects/unknown"), b"foreign").unwrap();
        assert!(pool.audit_frozen_largest_unseen(2).is_err());
        assert_eq!(
            fs::read(pool.root().join("objects/unknown")).unwrap(),
            b"foreign"
        );
        loose.verify_blob(large_id).unwrap();
    }

    #[test]
    fn advisory_detail_is_not_a_current_liveness_or_reclamation_proof() {
        let temp = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&temp.path().join("storage")).unwrap();
        let root = temp.path().join("member");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize_shared(&root, &pool).unwrap();
        fs::write(root.join("initial"), b"already retained").unwrap();
        repo.stage_files(vec!["initial".parse().unwrap()]).unwrap();
        let late_body = vec![19; 19 << 10];
        let late_id = crate::object::blob_id(&late_body);
        let mut changed = false;
        let advisory = pool
            .audit_observed(true, true, 1, None, || {
                if !changed {
                    // Frozen root reservations ended before these reads.
                    changed = true;
                    fs::write(root.join("late"), &late_body).unwrap();
                    repo.stage_files(vec!["late".parse().unwrap()]).unwrap();
                }
            })
            .unwrap();
        assert!(changed);
        assert_eq!(
            advisory.largest_unseen_loose_files.unwrap()[0].object,
            late_id.to_string()
        );
        assert!(
            repo.staged_entries()
                .unwrap()
                .iter()
                .any(|row| row.id == late_id)
        );
        let after = pool.audit_frozen_largest_unseen(1).unwrap();
        assert!(after.largest_unseen_loose_files.unwrap().is_empty());
    }

    #[test]
    fn repeated_member_blobs_are_verified_once_without_caching_across_audits() {
        let temp = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&temp.path().join("storage")).unwrap();
        for (name, extra) in [("first", b"x"), ("second", b"y")] {
            let root = temp.path().join(name);
            fs::create_dir(&root).unwrap();
            let repo = Repository::initialize_shared(&root, &pool).unwrap();
            fs::write(root.join("common"), b"jointly retained").unwrap();
            fs::write(root.join("specific"), extra).unwrap();
            repo.stage_files(vec!["common".parse().unwrap(), "specific".parse().unwrap()])
                .unwrap();
        }
        let mut reads = 0;
        let report = pool.audit_with(true, || reads += 1).unwrap();
        assert_eq!(
            (report.observed, report.retained_objects_observed, reads),
            (2, 3, 3)
        );
        let id = crate::object::blob_id(b"jointly retained").to_string();
        let entry = pool.root().join("objects").join(&id[..2]).join(&id[2..]);
        let mut bytes = fs::read(&entry).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(entry, bytes).unwrap();
        let report = pool.audit(true).unwrap();
        assert_eq!(report.observed, 0);
        assert_eq!(report.unverified_repositories.len(), 2);
        assert!(report.objects_unseen_in_observed_roots.is_none());
    }

    #[test]
    fn a_different_physical_pool_cannot_count_as_an_observed_member() {
        let temp = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&temp.path().join("storage")).unwrap();
        let member = temp.path().join("member");
        fs::create_dir(&member).unwrap();
        let repo = Repository::initialize_shared(&member, &pool).unwrap();
        let id = repo.info().id;
        drop(repo);
        let alternate = temp.path().join("alternate");
        fs::create_dir(&alternate).unwrap();
        fs::create_dir(alternate.join("objects")).unwrap();
        for name in ["ID", "READY", "state.sqlite"] {
            fs::copy(pool.root().join(name), alternate.join(name)).unwrap();
        }
        let alternate = SharedPool::open(&alternate).unwrap();
        assert_eq!(alternate.id(), pool.id());
        let metadata = member.join(".ravel");
        fs::remove_file(metadata.join(BINDING)).unwrap();
        alternate.write_binding(&metadata, &member).unwrap();
        assert!(Repository::open(&member).is_ok());
        let observed = pool.audit(true).unwrap();
        assert_eq!(observed.registered, 1);
        assert_eq!(observed.observed, 0);
        assert_eq!(observed.unverified_repositories, vec![id]);
        assert!(observed.objects_unseen_in_observed_roots.is_none());
    }

    #[test]
    fn budget_checks_a_union_before_adding_an_extra_distinct_root() {
        let one = ObjectId([1; 32]);
        let two = ObjectId([2; 32]);
        let three = ObjectId([3; 32]);
        let mut retained = HashSet::from([one, two]);
        extend_retained(&mut retained, HashSet::from([two]), 2).unwrap();
        assert!(extend_retained(&mut retained, HashSet::from([two, three]), 2).is_err());
        assert_eq!(retained, HashSet::from([one, two]));
    }

    #[test]
    fn split_names_match_canonical_object_ids_and_refuse_invalid_bytes() {
        for byte in 0..=255u8 {
            let prefix = format!("{byte:02x}");
            let mut suffix = String::with_capacity(62);
            for other in 0..31 {
                write!(suffix, "{:02x}", byte.wrapping_add(other)).unwrap();
            }
            assert_eq!(
                audit_object_id(hex_byte(prefix.as_bytes()).unwrap(), &suffix),
                Some(format!("{prefix}{suffix}").parse::<ObjectId>().unwrap())
            );
        }
        assert_eq!(hex_byte(b"Aa"), None);
        assert_eq!(hex_byte(b"a"), None);
        assert_eq!(hex_byte(b"000"), None);
        for bad in [
            "0".repeat(61),
            "0".repeat(63),
            "G0".repeat(31),
            "é".repeat(31),
        ] {
            assert_eq!(audit_object_id(0, &bad), None);
        }
    }
}

#[cfg(test)]
mod relocation_tests {
    use super::*;
    use crate::format::Identity;
    use std::process::Command;

    #[test]
    fn rebind_cut_child() {
        let Some(repo) = std::env::var_os("RAVEL_TEST_POOL_REBIND_REPO") else {
            return;
        };
        let moved = std::env::var_os("RAVEL_TEST_POOL_REBIND_MOVED").unwrap();
        let id = std::env::var("RAVEL_TEST_POOL_REBIND_ID")
            .unwrap()
            .parse()
            .unwrap();
        Repository::rebind_shared_pool(Path::new(&repo), Path::new(&moved), id).unwrap();
        panic!("expected a pool binding process cut");
    }

    #[test]
    fn exact_rebinding_is_restartable_on_both_sides_of_its_atomic_pointer() {
        for phase in ["before-pointer", "after-pointer"] {
            let t = tempfile::tempdir().unwrap();
            let old = t.path().join("before");
            let moved = t.path().join("after");
            let member = t.path().join("member");
            fs::create_dir(&member).unwrap();
            let original = SharedPool::initialize(&old).unwrap();
            let repo = Repository::initialize_shared(&member, &original).unwrap();
            fs::write(member.join("tracked"), b"exact native Blob").unwrap();
            repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
            let branch = "main".parse().unwrap();
            let tip = repo
                .commit_staged(
                    &branch,
                    Identity {
                        name: b"A".to_vec(),
                        email: b"a@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"original".to_vec(),
                )
                .unwrap();
            fs::rename(&old, &moved).unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "shared_pool::relocation_tests::rebind_cut_child"])
                .env("RAVEL_TEST_POOL_REBIND_REPO", &member)
                .env("RAVEL_TEST_POOL_REBIND_MOVED", &moved)
                .env("RAVEL_TEST_POOL_REBIND_ID", original.id().to_string())
                .env("RAVEL_TEST_POOL_REBIND_CUT", phase)
                .status()
                .unwrap();
            assert_eq!(output.code(), Some(93), "{phase}");
            assert_eq!(Repository::open(&member).is_ok(), phase == "after-pointer");
            let result = Repository::rebind_shared_pool(&member, &moved, original.id()).unwrap();
            assert_eq!(result.changed, phase == "before-pointer");
            assert_eq!(result.verified_retained_objects, 3);
            let reopened = Repository::open(&member).unwrap();
            assert_eq!(reopened.read_branch(&branch).unwrap(), Some(tip));
            assert_eq!(
                fs::read(member.join("tracked")).unwrap(),
                b"exact native Blob"
            );
        }
    }
}

#[cfg(test)]
mod frozen_root_tests {
    use super::*;
    use crate::{format::Identity, object::blob_id};

    fn fixture() -> (tempfile::TempDir, SharedPool, Vec<Repository>) {
        let t = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&t.path().join("shared")).unwrap();
        let mut repos = Vec::new();
        for name in ["app", "lib"] {
            let path = t.path().join(name);
            fs::create_dir(&path).unwrap();
            let repo = Repository::initialize_shared(&path, &pool).unwrap();
            fs::write(path.join("file"), name.as_bytes()).unwrap();
            repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                name.as_bytes().to_vec(),
            )
            .unwrap();
            repos.push(repo);
        }
        (t, pool, repos)
    }

    fn lock(db: &Path) -> Connection {
        let c = database(db, false).unwrap();
        c.busy_timeout(Duration::ZERO).unwrap();
        c
    }

    #[test]
    fn one_frozen_capture_reserves_all_registered_writers_but_not_future_publication() {
        let (_scope, pool, repos) = fixture();
        fs::write(repos[0].info().root.join("staged"), b"captured staged root").unwrap();
        repos[0]
            .stage_files(vec!["staged".parse().unwrap()])
            .unwrap();
        let prior_staged = blob_id(b"captured staged root");
        let identity = pool.objects().unwrap().open_identity().unwrap();
        let frozen = pool
            .capture_frozen_roots(true, &identity, || {
                let registry = lock(&pool.root);
                let e = registry.execute_batch("BEGIN IMMEDIATE").unwrap_err();
                assert_eq!(root_lock_error(e).kind(), io::ErrorKind::WouldBlock);
                for repo in &repos {
                    let c = lock(&repo.info().root.join(".ravel"));
                    let e = c.execute_batch("BEGIN IMMEDIATE").unwrap_err();
                    assert_eq!(root_lock_error(e).kind(), io::ErrorKind::WouldBlock);
                    let branches: usize = c
                        .query_row("SELECT COUNT(*) FROM refs", [], |r| r.get(0))
                        .unwrap();
                    assert_eq!(branches, 1);
                }
            })
            .unwrap();
        assert_eq!(frozen.members.len(), 2);
        assert!(frozen.roots.contains(&(Kind::Blob, prior_staged)));
        let future = blob_id(b"future staged root");
        fs::write(repos[1].info().root.join("future"), b"future staged root").unwrap();
        repos[1]
            .stage_files(vec!["future".parse().unwrap()])
            .unwrap();
        assert!(!frozen.roots.contains(&(Kind::Blob, future)));
        let current = pool.audit_frozen_roots(true).unwrap();
        let common = pool.audit(true).unwrap();
        assert_eq!(
            current.frozen_root_capture.unwrap().typed_roots,
            frozen.receipt.typed_roots + 1
        );
        assert_eq!(
            current.retained_objects_observed,
            common.retained_objects_observed
        );
        assert_eq!(current.physical_objects, common.physical_objects);
        assert_eq!(
            current.objects_unseen_in_observed_roots,
            common.objects_unseen_in_observed_roots
        );
    }

    #[test]
    fn frozen_refusal_releases_previously_acquired_writer_reservations() {
        let (_scope, pool, _) = fixture();
        let peers = pool.members().unwrap();
        let later = lock(&peers[1].root.join(".ravel"));
        later.execute_batch("BEGIN IMMEDIATE").unwrap();
        let error = pool.audit_frozen_roots(false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let earlier = lock(&peers[0].root.join(".ravel"));
        earlier.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
        let registry = lock(&pool.root);
        registry.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
        assert_eq!(pool.audit(false).unwrap().observed, 2);
        later.execute_batch("ROLLBACK").unwrap();
        assert_eq!(pool.audit_frozen_roots(false).unwrap().observed, 2);
    }
}

#[cfg(all(test, any(unix, windows)))]
mod frozen_pending_tests {
    use super::*;
    use crate::format::Identity;

    #[test]
    fn a_pending_worktree_removal_never_becomes_a_frozen_inventory_claim() {
        let t = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&t.path().join("shared")).unwrap();
        let root = t.path().join("repo");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize_shared(&root, &pool).unwrap();
        fs::write(root.join("file"), b"exact pending old file").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"one".to_vec(),
        )
        .unwrap();
        let (operation, _) = repo
            .record_worktree_removal(vec!["file".parse().unwrap()])
            .unwrap();
        assert_eq!(pool.audit(true).unwrap().observed, 1);
        assert_eq!(
            pool.audit_frozen_roots(true).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(root.join("file").is_file());
        assert!(repo.cancel_prepared_switch(operation).unwrap());
        assert!(
            pool.audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .is_some()
        );
    }
}

#[cfg(test)]
mod metadata_registry_tests {
    use super::*;

    #[test]
    fn guarded_metadata_registry_binds_disjoint_groups_to_its_exclusive_fence() {
        use crate::pool::MetadataGroupLayout;
        let temp = tempfile::tempdir().unwrap();
        let layout = SharedStorage::GuardedMetadata(MetadataGroupLayout::Multiple(vec![
            GroupedMetadataStorage {
                records: 2,
                bytes: 160,
            },
            GroupedMetadataStorage {
                records: 1,
                bytes: 120,
            },
        ]));
        let id = Uuid::new_v4();
        let live = SharedPool::initialize_at(temp.path(), id, layout).unwrap();
        assert!(SharedPool::check_maintenance_idle(temp.path(), id).is_err());
        drop(live);
        SharedPool::check_maintenance_idle(temp.path(), id).unwrap();
        let opened = SharedPool::open(temp.path()).unwrap();
        assert!(matches!(
            opened.layout,
            SharedStorage::GuardedMetadata(MetadataGroupLayout::Multiple(_))
        ));
        drop(opened);
        // Direct fixture-only damage, not a supported marker or catalog change.
        fs::write(temp.path().join("READY"), READY_GUARDED).unwrap();
        assert!(SharedPool::check_maintenance_idle(temp.path(), id).is_err());
        fs::write(temp.path().join("READY"), READY_GUARDED_METADATA).unwrap();
        SharedPool::check_maintenance_idle(temp.path(), id).unwrap();
        let database = database(temp.path(), false).unwrap();
        database
            .execute(
                "UPDATE guarded_metadata_groups SET ordinal=2 WHERE ordinal=1",
                [],
            )
            .unwrap();
        drop(database);
        assert!(SharedPool::open(temp.path()).is_err());
    }

    #[test]
    fn wide_shared_registry_requires_both_its_reader_marker_and_canonical_groups() {
        let t = tempfile::tempdir().unwrap();
        let groups = vec![
            GroupedMetadataStorage {
                records: 2,
                bytes: 160,
            },
            GroupedMetadataStorage {
                records: 1,
                bytes: 120,
            },
        ];
        let id = Uuid::new_v4();
        SharedPool::initialize_at(t.path(), id, SharedStorage::CompactGroups(groups.clone()))
            .unwrap();
        let opened = SharedPool::open(t.path()).unwrap();
        assert_eq!(opened.id(), id);
        assert_eq!(opened.layout, SharedStorage::CompactGroups(groups));
        assert!(opened.compact_layout());
        // A declared but missing group is not interpreted as a loose-only pool.
        assert!(opened.objects().is_err());
        let ready = t.path().join("READY");
        fs::write(&ready, READY_COMPACT).unwrap();
        assert!(SharedPool::open(t.path()).is_err());
        fs::write(&ready, READY_GROUPS).unwrap();
        let db = database(t.path(), false).unwrap();
        db.execute(
            "UPDATE compact_metadata_groups SET ordinal=3 WHERE ordinal=1",
            [],
        )
        .unwrap();
        assert!(SharedPool::open(t.path()).is_err());
    }
}
