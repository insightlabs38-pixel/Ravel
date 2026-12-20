//! Independently verified recovery image of the frozen enrolled root set.
//! Never mutates or removes the source generation or any member's binding.
use super::*;
use crate::{bundle, verify};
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
}

impl DiskCheckpoint {
    fn receipt(&self, manifest: &[u8]) -> PoolCheckpoint {
        let mut hash = blake3::Hasher::new_derive_key("ravel retained shared pool checkpoint v1");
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
            grouped_metadata_records: self.grouped.map_or(0, |g| g.records),
        }
    }

    fn checked_roots(&self) -> io::Result<Vec<(Kind, ObjectId)>> {
        if self.schema != 1
            || self.pool.is_nil()
            || !self.source.is_absolute()
            || self.members.is_empty()
            || self.members.len() > 16
            || self.roots.len() > 1_000_000
            || self.objects > 1_000_000
            || self.payload_bytes > bundle::MAX_BYTES
            || self
                .grouped
                .is_some_and(|g| !self.packed || g.records > self.objects)
        {
            return Err(invalid(
                "retained checkpoint exceeds its format or scope bounds",
            ));
        }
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

fn inventory(
    pool: &LoosePool,
    roots: &[(Kind, ObjectId)],
    deep: bool,
) -> io::Result<(Inventory, u64)> {
    let mut inventory = BTreeMap::new();
    let mut bytes = 0;
    verify::walk_in_pool(
        pool,
        roots.to_vec(),
        |kind, id| {
            let size = match kind {
                Kind::Blob => pool.blob_length(id)?,
                _ => pool
                    .get_metadata(id, kind)?
                    .canonical()
                    .map_err(io::Error::other)?
                    .len() as u64,
            };
            bundle::add_budget(&mut bytes, size)?;
            inventory.insert(id, kind);
            Ok(())
        },
        |id| {
            if deep {
                pool.verify_blob(id)
            } else {
                pool.blob_envelope(id)
            }
        },
    )?;
    Ok((inventory, bytes))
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

fn read_image(path: &Path) -> io::Result<(DiskCheckpoint, PoolCheckpoint, LoosePool)> {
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
    let receipt = logical.receipt(&bytes);
    let pool = LoosePool::open_existing(&root)?;
    if let Some(group) = logical.grouped {
        pool.attach_declared_metadata_group(crate::pool::GroupedMetadataStorage {
            records: group.records,
            bytes: group.bytes,
        })?;
    }
    Ok((logical, receipt, pool))
}

impl SharedPool {
    /// Export only the complete exact retained closure of the enrolled members.
    /// The output is an inert checkpoint, never a second live pool.
    pub fn checkpoint_retained(
        &self,
        into: &Path,
        expected_roots: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        self.checkpoint_retained_with_layout(into, expected_roots, false)
    }

    /// Write the same retained closure into a compact inert checkpoint.
    pub fn checkpoint_retained_packed(
        &self,
        into: &Path,
        expected_roots: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        self.checkpoint_retained_with_layout(into, expected_roots, true)
    }

    fn checkpoint_retained_with_layout(
        &self,
        into: &Path,
        expected_roots: ObjectId,
        packed: bool,
    ) -> io::Result<PoolCheckpoint> {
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
        let (objects, payload_bytes) = inventory(&source, &capture.roots, false)?;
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
        };
        bundle::restore_new(
            &into,
            |staged| {
                let target = LoosePool::open(staged)?;
                let mut written = 0;
                if packed {
                    manifest.grouped =
                        pack_image(&source, &target, &objects, &mut written)?.map(|entry| Group {
                            records: entry.records,
                            bytes: entry.bytes,
                        });
                } else {
                    bundle::copy_private_pool_records(&source, &target, &objects, &mut written)?;
                }
                crate::bundle::restore_cut("pool-checkpoint-after-copy");
                let (found, canonical_bytes) = inventory(&target, &capture.roots, true)?;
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
        let (manifest, receipt, image) = read_image(path)?;
        check_image(&manifest, &image)?;
        Ok(receipt)
    }

    /// Install a second path for an offline pool recovery, never overwrite or
    /// occupy the original bound path. Each member still explicitly rebinds.
    pub fn recover_retained_checkpoint(
        path: &Path,
        into: &Path,
        expect: ObjectId,
    ) -> io::Result<PoolCheckpoint> {
        let image_path = fs::canonicalize(path)?;
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "pool checkpoints require native atomic directory publication",
            ));
        }
        let into = destination(into)?;
        independent(&image_path, &into)?;
        let (manifest, receipt, image) = read_image(&image_path)?;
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
                bundle::copy_private_pool_records(&image, &target, &objects, &mut written)?;
                if inventory(&target, &roots, true)? != (objects, manifest.payload_bytes)
                    || written != manifest.payload_bytes
                {
                    return Err(invalid("recovered shared pool retained closure differs"));
                }
                let recovered = Self::initialize_at(staged, manifest.pool)?;
                for member in &manifest.members {
                    recovered.enroll(member.repository, &member.root)?;
                }
                #[cfg(unix)]
                File::open(staged)?.sync_all()?;
                require_source_offline(&manifest.source)?;
                Ok(receipt)
            },
            || {},
        )
    }
}

fn pack_image(
    source: &LoosePool,
    target: &LoosePool,
    records: &Inventory,
    bytes: &mut u64,
) -> io::Result<Option<crate::pool::GroupedMetadataStorage>> {
    let grouped =
        target.group_fresh_clone_metadata(source, records, |n| bundle::add_budget(bytes, n))?;
    if grouped.is_none() {
        target.populate_provisional(|population| {
            bundle::copy_local_records(
                source,
                population,
                records.iter().filter(|(_, kind)| **kind != Kind::Blob),
                |n| bundle::add_budget(bytes, n),
            )
        })?;
    }
    if records.values().any(|&kind| kind == Kind::Blob) {
        let mut writer = target.begin_private_restore_pack()?;
        for (&id, &kind) in records {
            if kind == Kind::Blob {
                source.feed_provisional_blob(id, |len, mut input| {
                    bundle::add_budget(bytes, len)?;
                    writer.push(&mut input, id, len)
                })?;
            }
        }
        writer.publish()?;
    }
    Ok(grouped)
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
    let (objects, payload_bytes) = inventory(image, &roots, true)?;
    if objects.len() != manifest.objects || payload_bytes != manifest.payload_bytes {
        return Err(invalid(
            "retained checkpoint object inventory does not match",
        ));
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
}
