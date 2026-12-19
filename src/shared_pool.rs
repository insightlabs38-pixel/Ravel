//! An explicit machine-local immutable object pool with durable repository
//! enrollment. The registry is not yet a garbage-collection authority.
use crate::{
    io::{publish_new, read_bounded},
    object::ObjectId,
    pool::LoosePool,
    repository::{Repository, database, read_pool_id, sql_error},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub use crate::pack_catalog::PackedInventory;

const READY: &[u8] = b"RAVEL-SHARED-POOL 1\n";
const BINDING: &str = "POOL_BINDING";

pub struct SharedPool {
    root: PathBuf,
    id: Uuid,
}

#[derive(Debug, Serialize)]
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
    pub retained_objects_observed: usize,
    pub objects_unseen_in_observed_roots: Option<usize>,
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
struct Binding {
    schema: u8,
    id: Uuid,
    path: PathBuf,
}

impl SharedPool {
    pub fn initialize(into: &Path) -> io::Result<Self> {
        fs::create_dir(into)?;
        let root = fs::canonicalize(into)?;
        let id = Uuid::new_v4();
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
        tx.commit().map_err(sql_error)?;
        publish_new(&root.join("READY"), READY)?;
        #[cfg(unix)]
        File::open(nonempty_parent(into))?.sync_all()?;
        Ok(Self { root, id })
    }
    pub fn open(path: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(path)?;
        let ready = root.join("READY");
        if !fs::symlink_metadata(&ready)?.is_file()
            || read_bounded(File::open(ready)?, READY.len() as u64)? != READY
        {
            return Err(invalid("not a ready Ravel shared pool"));
        }
        let id = read_pool_id(&root)?;
        LoosePool::open_existing(&root)?;
        let c = database(&root, false)?;
        let version: u32 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        if version != 1 {
            return Err(invalid("unsupported shared pool registry version"));
        }
        let recorded: String = c
            .query_row("SELECT uid FROM shared_pool WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .map_err(sql_error)?;
        if recorded != id.to_string() {
            return Err(invalid("shared pool registry does not match its identity"));
        }
        Ok(Self { root, id })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn members(&self) -> io::Result<Vec<PoolMember>> {
        let c = database(&self.root, false)?;
        let mut query = c
            .prepare("SELECT repository,root FROM members ORDER BY repository LIMIT 4097")
            .map_err(sql_error)?;
        let members = query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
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
        if members.len() > 4096 {
            return Err(invalid("shared pool enrollment display exceeds its bound"));
        }
        Ok(members)
    }

    /// Advisory inventory. Per-repository read transactions are coherent,
    /// but they do not freeze other participants or writers across the pool.
    pub fn audit(&self, deep: bool) -> io::Result<PoolAudit> {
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
        let objects = root.open_dir_nofollow("objects").map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("open shared pool objects directory: {err}"),
            )
        })?;
        let members = self.members()?;
        let mut retained = HashSet::new();
        let mut uncertain = Vec::new();
        for member in &members {
            let result = Repository::open(&member.root).and_then(|repo| {
                if repo.info().id != member.repository || repo.info().pool_id != self.id {
                    return Err(invalid(
                        "shared pool observation found a different repository",
                    ));
                }
                repo.retained_object_ids(deep)
            });
            match result {
                Ok(ids) => {
                    extend_retained(&mut retained, ids, LIMIT)?;
                }
                Err(_) => uncertain.push(member.repository),
            }
        }
        let retained_root_count = retained.len();
        let mut physical_objects = 0usize;
        let mut retained_present = 0usize;
        let mut file_bytes = 0u64;
        #[cfg(unix)]
        let mut allocated = Some(0u64);
        #[cfg(not(unix))]
        let allocated = None;
        let mut unexpected = 0usize;
        let mut examined = 0usize;
        for shard in objects.entries()? {
            let shard = shard?;
            examined += 1;
            if examined > LIMIT {
                return Err(invalid("shared pool inventory exceeds its budget"));
            }
            let shard_name = shard.file_name();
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
                if retained.remove(&id) {
                    retained_present += 1;
                }
                file_bytes = file_bytes
                    .checked_add(meta.len())
                    .ok_or_else(|| invalid("shared pool byte total overflow"))?;
                #[cfg(unix)]
                {
                    use cap_std::fs::MetadataExt;
                    allocated = allocated.and_then(|bytes| {
                        meta.blocks()
                            .checked_mul(512)
                            .and_then(|n| bytes.checked_add(n))
                    });
                }
            }
        }
        let all_observed = uncertain.is_empty()
            && !members.is_empty()
            && !packed_layout_present
            && unexpected == 0
            && retained_present == retained_root_count;
        // The loose scan removed only its in-memory membership probes
        // for IDs seen there. Match remaining exact roots while the packed
        // snapshot is alive, without retaining a second full locator table.
        let (packed, retained_packed_only_observed) = match pack_directory {
            Some(directory) => {
                let (physical, logical) = crate::pack_catalog::inventory(
                    &directory,
                    &self.root.join("packs"),
                    deep,
                    &retained,
                )?;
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
                    + retained_packed_only_observed,
            }),
            retained_objects_observed: retained_present,
            objects_unseen_in_observed_roots: all_observed
                .then_some(physical_objects - retained_present),
        })
    }

    pub(crate) fn objects(&self) -> io::Result<LoosePool> {
        LoosePool::open_existing(&self.root)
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
    pub(crate) fn binding(metadata: &Path, owner: &Path) -> io::Result<Option<Self>> {
        let path = metadata.join(BINDING);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(invalid("shared pool binding is not an ordinary file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let bytes = read_bounded(File::open(path)?, 8192)?;
        let binding: Binding = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if binding.schema != 1 || !binding.path.is_absolute() {
            return Err(invalid("invalid shared pool binding"));
        }
        let pool = Self::open(&binding.path)?;
        pool.require_independent(owner)?;
        if pool.id != binding.id || pool.root != binding.path {
            return Err(invalid("different pool occupies the stored shared binding"));
        }
        Ok(Some(pool))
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
#[cfg(unix)]
fn nonempty_parent(into: &Path) -> &Path {
    into.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

#[cfg(test)]
mod audit_names {
    use super::*;
    use std::fmt::Write;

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
