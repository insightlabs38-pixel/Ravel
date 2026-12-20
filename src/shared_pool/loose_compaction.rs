//! Retire only redundant loose representations. Published Blob IDs, both
//! catalogue routes, physical packs, metadata and root ownership are unchanged.
use super::{SharedPool, invalid, maintenance};
use crate::{object::ObjectId, pack_catalog, pool};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions, OpenOptionsExt},
};
use serde::Serialize;
use std::{io, os::unix::fs::MetadataExt, path::Path};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct LooseCompaction {
    pub pool: Uuid,
    pub root_set: String,
    pub pack: String,
    pub selected: usize,
    pub already_packed: usize,
    pub redundant_loose_files: usize,
    /// Wire bytes of the loose names, not a physical block allocation promise.
    pub redundant_loose_bytes: u64,
    pub removed_loose_files: usize,
    pub applied: bool,
}

#[derive(PartialEq, Eq)]
struct Entry {
    id: ObjectId,
    device: u64,
    inode: u64,
    length: u64,
}

impl SharedPool {
    pub fn compact_guarded_loose_blobs(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        expected_pack: ObjectId,
        selected: Vec<ObjectId>,
        apply: bool,
    ) -> io::Result<LooseCompaction> {
        Self::compact_guarded_loose_blobs_with(
            path,
            expected_pool,
            expected_roots,
            expected_pack,
            selected,
            apply,
            |_| {},
        )
    }

    fn compact_guarded_loose_blobs_with(
        path: &Path,
        expected_pool: Uuid,
        expected_roots: ObjectId,
        expected_pack: ObjectId,
        mut selected: Vec<ObjectId>,
        apply: bool,
        mut after_remove: impl FnMut(usize),
    ) -> io::Result<LooseCompaction> {
        selected.sort_unstable();
        if selected.is_empty() || selected.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(invalid("name one or more distinct exact Blobs"));
        }
        let lease = maintenance::exclusive(path, expected_pool)?;
        let pool = Self::open_with_lease(path, Some(lease.clone()))?;
        if pool.id != expected_pool || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded shared pool changed during compaction opening",
            ));
        }
        // Keep the exclusive reader fence across both phases. The existing
        // guarded audit checks every retained root and complete pack identity,
        // not just the loose representation that currently shadows the pack.
        pool.audit_frozen_roots_at(true, expected_roots)?;
        pack_catalog::require_shared_compaction_routes(&pool.root, expected_pack, &selected)?;
        let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
        if !lease.covers_directory(&root)? {
            return Err(invalid("guarded pool moved after its compaction proof"));
        }
        let objects = root.open_dir_nofollow("objects")?;
        let mut entries = Vec::new();
        let mut report = LooseCompaction {
            pool: expected_pool,
            root_set: expected_roots.to_string(),
            pack: expected_pack.to_string(),
            selected: selected.len(),
            already_packed: 0,
            redundant_loose_files: 0,
            redundant_loose_bytes: 0,
            removed_loose_files: 0,
            applied: apply,
        };
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        for id in selected {
            if let Some((_, _, entry)) = open_entry(&objects, &options, id, true)? {
                report.redundant_loose_bytes = report
                    .redundant_loose_bytes
                    .checked_add(entry.length)
                    .ok_or_else(|| invalid("loose compaction byte count overflow"))?;
                entries.push(entry);
            } else {
                report.already_packed += 1;
            }
        }
        report.redundant_loose_files = entries.len();
        if apply {
            // Every selected entry was checked before any change. Each unlink
            // is independently safe and idempotent if interrupted: the same
            // checked pack remains reachable on both reader routes.
            let mut touched = [false; 256];
            for expected in entries {
                let (dir, name, observed) = open_entry(&objects, &options, expected.id, false)?
                    .ok_or_else(|| invalid("verified loose copy moved during compaction"))?;
                if observed != expected {
                    return Err(invalid("verified loose copy changed during compaction"));
                }
                dir.remove_file(name)?;
                touched[expected.id.0[0] as usize] = true;
                report.removed_loose_files += 1;
                after_remove(report.removed_loose_files);
            }
            for (n, changed) in touched.into_iter().enumerate() {
                if changed {
                    let shard = objects.open_dir_nofollow(format!("{n:02x}"))?;
                    sync_open_dir(&shard)?;
                }
            }
        }
        Ok(report)
    }
}

fn sync_open_dir(directory: &Dir) -> io::Result<()> {
    // cap-std's original directory may be an O_PATH handle on Linux.
    directory.open(".")?.into_std().sync_all()
}

fn open_entry(
    objects: &Dir,
    options: &OpenOptions,
    id: ObjectId,
    verify: bool,
) -> io::Result<Option<(Dir, String, Entry)>> {
    let hex = id.to_string();
    let shard = match objects.open_dir_nofollow(&hex[..2]) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let name = &hex[2..];
    let mut file = match shard.open_with(name, options) {
        Ok(file) => file.into_std(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid("loose compaction target is not an ordinary file"));
    }
    if verify {
        pool::verify_blob_bytes(&mut file, id, None, &mut io::sink())?;
    }
    Ok(Some((
        shard,
        name.to_owned(),
        Entry {
            id,
            device: meta.dev(),
            inode: meta.ino(),
            length: meta.len(),
        },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{blob_pack::BlobPack, format::Identity, object::blob_id, repository::Repository};
    use std::{fs, path::PathBuf, process::Command};

    struct Fixture {
        temp: tempfile::TempDir,
        pool: Uuid,
        roots: ObjectId,
        pack: ObjectId,
        commit: ObjectId,
        payloads: [ObjectId; 2],
        unique: ObjectId,
    }

    impl Fixture {
        fn build() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let at = temp.path();
            let work = at.join("member");
            let root = at.join("bank");
            fs::create_dir(&work).unwrap();
            let pool = SharedPool::initialize_guarded(&root).unwrap();
            let repo = Repository::initialize_shared(&work, &pool).unwrap();
            let large = vec![7; 24 << 20];
            let second = b"another independent Blob";
            let unique = b"loose only remains";
            for (name, bytes) in [
                ("large", large.as_slice()),
                ("second", second),
                ("unique", unique),
            ] {
                fs::write(work.join(name), bytes).unwrap();
            }
            let payloads = [blob_id(&large), blob_id(second)];
            repo.stage_files(
                ["large", "second", "unique"]
                    .into_iter()
                    .map(|x| x.parse().unwrap())
                    .collect(),
            )
            .unwrap();
            let commit = repo
                .commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"Exact retained files".to_vec(),
                )
                .unwrap();
            let source = at.join("source.pack");
            BlobPack::write(repo.pool(), payloads.to_vec(), &source).unwrap();
            let pack = repo
                .pool()
                .attach_blob_pack(&source)
                .unwrap()
                .pack
                .parse()
                .unwrap();
            let roots = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            let id = pool.id();
            drop(repo);
            drop(pool);
            Self {
                temp,
                pool: id,
                roots,
                pack,
                commit,
                payloads,
                unique: blob_id(unique),
            }
        }

        fn bank(&self) -> PathBuf {
            self.temp.path().join("bank")
        }

        fn location(&self, id: ObjectId) -> PathBuf {
            let hex = id.to_string();
            self.bank().join("objects").join(&hex[..2]).join(&hex[2..])
        }

        fn compact(&self, selected: Vec<ObjectId>, apply: bool) -> io::Result<LooseCompaction> {
            SharedPool::compact_guarded_loose_blobs(
                &self.bank(),
                self.pool,
                self.roots,
                self.pack,
                selected,
                apply,
            )
        }

        fn verify(&self) {
            let repo = Repository::open(&self.temp.path().join("member")).unwrap();
            repo.verify_commit_closure(self.commit).unwrap();
            assert_eq!(
                repo.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(self.commit)
            );
            assert!(self.location(self.unique).is_file());
            assert!(
                self.bank()
                    .join("packs")
                    .join(format!("{}.pack", self.pack))
                    .is_file()
            );
        }
    }

    #[test]
    fn retains_exact_packed_blobs_even_when_interrupted_between_unlinks() {
        let fixture = Fixture::build();
        let copy = fixture.location(fixture.payloads[0]);
        let plan = fixture.compact(fixture.payloads.to_vec(), false).unwrap();
        assert_eq!(plan.redundant_loose_files, 2);
        assert_eq!(plan.removed_loose_files, 0);
        assert!(plan.redundant_loose_bytes > 24 << 20);
        assert!(copy.is_file());

        let open = Repository::open(&fixture.temp.path().join("member")).unwrap();
        assert_eq!(
            fixture
                .compact(fixture.payloads.to_vec(), true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        drop(open);
        assert!(
            fixture
                .compact(vec![fixture.payloads[0], fixture.unique], true)
                .is_err()
        );
        assert!(copy.is_file());

        let path = fixture.bank();
        assert!(
            SharedPool::compact_guarded_loose_blobs(
                &path,
                fixture.pool,
                blob_id(b"a different root set"),
                fixture.pack,
                fixture.payloads.to_vec(),
                true,
            )
            .is_err()
        );
        let physical = path.join("packs").join(format!("{}.pack", fixture.pack));
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut damaged = fs::OpenOptions::new().write(true).open(&physical).unwrap();
            damaged.seek(SeekFrom::Start(0)).unwrap();
            damaged.write_all(b"unreadable").unwrap();
            damaged.sync_all().unwrap();
        }
        assert!(fixture.compact(fixture.payloads.to_vec(), true).is_err());
        assert!(
            fixture
                .payloads
                .iter()
                .all(|&id| fixture.location(id).is_file())
        );
        fs::copy(fixture.temp.path().join("source.pack"), &physical).unwrap();

        let pins = format!(
            "{},{},{},{},{}",
            fixture.pool, fixture.roots, fixture.pack, fixture.payloads[0], fixture.payloads[1]
        );
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shared_pool::loose_compaction::tests::loose_compaction_cut_child",
            ])
            .env("RAVEL_TEST_COMPACT_LOOSE_PATH", &path)
            .env("RAVEL_TEST_COMPACT_LOOSE_PINS", pins)
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(98), "{cut:?}");
        assert_eq!(
            fixture
                .payloads
                .iter()
                .filter(|&id| fixture.location(*id).is_file())
                .count(),
            1
        );
        fixture.verify();
        let retry = fixture.compact(fixture.payloads.to_vec(), true).unwrap();
        assert_eq!(retry.already_packed, 1);
        assert_eq!(retry.removed_loose_files, 1);
        assert!(
            fixture
                .payloads
                .iter()
                .all(|&id| !fixture.location(id).exists())
        );
        fixture.verify();
        let exact = SharedPool::audit_guarded(&path, fixture.pool, fixture.roots, 0).unwrap();
        assert_eq!(
            exact.frozen_root_capture.unwrap().root_set,
            fixture.roots.to_string()
        );
        assert_eq!(
            fixture
                .compact(fixture.payloads.to_vec(), true)
                .unwrap()
                .already_packed,
            2
        );
    }

    #[test]
    fn loose_compaction_cut_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_COMPACT_LOOSE_PATH") else {
            return;
        };
        let pins = std::env::var("RAVEL_TEST_COMPACT_LOOSE_PINS").unwrap();
        let mut fields = pins.split(',');
        let pool = fields.next().unwrap().parse().unwrap();
        let roots = fields.next().unwrap().parse().unwrap();
        let pack = fields.next().unwrap().parse().unwrap();
        let blobs = fields.map(|x| x.parse().unwrap()).collect();
        SharedPool::compact_guarded_loose_blobs_with(
            Path::new(&path),
            pool,
            roots,
            pack,
            blobs,
            true,
            |removed| {
                if removed == 1 {
                    std::process::exit(98);
                }
            },
        )
        .unwrap();
        panic!("compaction child did not reach first unlink");
    }
}
