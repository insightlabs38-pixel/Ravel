//! Explicit, bounded verified S3 part staging. Cache reuse optimizes transport
//! only: callers still check exact descriptors, reconstructed Blobs and closure.
use super::{ObjectId, PART, Uuid, blob_id, invalid};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs::File,
    io::{self, Write},
    path::Path,
};

const OWNER: &str = "project-resume.json";
const REPOSITORY_OWNER: &str = "repository-resume.json";
const OUTPUT_OWNER: &str = "immutable-output-resume.json";
const LEASE: &str = "resume.lock";
const PART_PREFIX: &str = "part-";
const TEMP_PREFIX: &str = "pending-";
const SUFFIX: usize = 32;
// UUID v4 stage names never use the nil UUID. One writer may leave this
// reserved part scratch after a process cut; it is not retained cache data.
const PART_SCRATCH: &str = "pending-00000000000000000000000000000000";
const RECORDS: usize = 64;
const LIMIT: u64 = 512 << 20;
const MARKER_LIMIT: u64 = 4096;

#[derive(Clone, Copy)]
pub(super) struct ResumeBudget {
    bytes: u64,
    records: usize,
    read_only: bool,
}

impl ResumeBudget {
    pub(super) fn new(bytes: u64) -> Self {
        let full_parts = usize::try_from(bytes.div_ceil(PART as u64)).unwrap_or(usize::MAX);
        Self {
            bytes,
            records: RECORDS.max(full_parts),
            read_only: false,
        }
    }

    pub(super) fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub(super) fn with_byte_limit(self, bytes: Option<u64>) -> Self {
        bytes
            .map_or_else(Self::default, Self::new)
            .with_read_only(self.read_only)
    }
}

impl Default for ResumeBudget {
    fn default() -> Self {
        Self::new(LIMIT)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResumePin {
    schema: u8,
    remote: Uuid,
    project: Uuid,
    snapshot: String,
    bank: String,
}

impl ResumePin {
    pub(super) fn new(remote: Uuid, project: Uuid, snapshot: ObjectId, bank: ObjectId) -> Self {
        Self {
            schema: 1,
            remote,
            project,
            snapshot: snapshot.to_string(),
            bank: bank.to_string(),
        }
    }
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RepositoryResumePin {
    schema: u8,
    remote: Uuid,
    source: Uuid,
    branch: String,
    head: String,
    generation: Uuid,
}

impl RepositoryResumePin {
    pub(super) fn new(remote: Uuid, branch: &super::BranchName, tip: &super::RemoteRef) -> Self {
        Self {
            schema: 1,
            remote,
            source: tip.record.source,
            branch: branch.as_str().to_owned(),
            head: tip.head.to_string(),
            generation: tip.record.generation,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ImmutableOutputKind {
    Artifact,
    Release,
    PinBackup,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImmutableOutputPin {
    schema: u8,
    remote: Uuid,
    kind: ImmutableOutputKind,
    content: String,
}
impl ImmutableOutputPin {
    pub(super) fn new(remote: Uuid, kind: ImmutableOutputKind, content: ObjectId) -> Self {
        Self {
            schema: 1,
            remote,
            kind,
            content: content.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct ResumePartStats {
    pub fetched_parts: u64,
    pub fetched_bytes: u64,
    pub reused_parts: u64,
    pub reused_bytes: u64,
    pub retained_bytes: u64,
}

pub(super) struct PartStage {
    directory: Dir,
    writer: Option<ResumeWriter>,
    usage: Cell<(usize, u64)>,
    budget: ResumeBudget,
    stats: Cell<ResumePartStats>,
}

struct ResumeWriter {
    root_sync: File,
    _lease: ResumeLease,
}

struct ResumeLease(File);

impl ResumeLease {
    fn acquire(file: File) -> io::Result<Self> {
        FileExt::try_lock_exclusive(&file).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "resume directory has another active writer",
                )
            } else {
                error
            }
        })?;
        Ok(Self(file))
    }
}

impl Drop for ResumeLease {
    fn drop(&mut self) {
        // Explicitly unlock even if a just-forked child temporarily shares
        // the descriptor. This also covers all failed opens after acquisition.
        let _ = FileExt::unlock(&self.0);
    }
}

pub(super) fn require_independent_paths(into: &Path, stage: &Path) -> io::Result<()> {
    fn slot(path: &Path) -> io::Result<std::path::PathBuf> {
        let name = path
            .file_name()
            .ok_or_else(|| invalid("resume and destination need explicit names"))?;
        // Existing aliases (including case-folding volumes) denote the
        // underlying entry, not a new slot with differently spelled bytes.
        match std::fs::canonicalize(path) {
            Ok(physical) => return Ok(physical),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Ok(std::fs::canonicalize(parent)?.join(name))
    }
    let into = slot(into)?;
    let stage = slot(stage)?;
    if into.starts_with(&stage) || stage.starts_with(&into) {
        return Err(invalid("destination and resume directory must be separate"));
    }
    Ok(())
}

impl PartStage {
    pub(super) fn open(path: &Path, pin: &ResumePin, budget: ResumeBudget) -> io::Result<Self> {
        Self::open_pinned(
            path,
            OWNER,
            pin,
            "different exact Project Snapshot or bank",
            budget,
        )
    }

    pub(super) fn open_repository(
        path: &Path,
        pin: &RepositoryResumePin,
        budget: ResumeBudget,
    ) -> io::Result<Self> {
        Self::open_pinned(
            path,
            REPOSITORY_OWNER,
            pin,
            "different exact repository ref or generation",
            budget,
        )
    }

    pub(super) fn open_immutable_output(
        path: &Path,
        pin: &ImmutableOutputPin,
        budget: ResumeBudget,
    ) -> io::Result<Self> {
        Self::open_pinned(
            path,
            OUTPUT_OWNER,
            pin,
            "different remote or exact immutable output",
            budget,
        )
    }

    fn open_pinned<P: serde::de::DeserializeOwned + Eq + Serialize>(
        path: &Path,
        owner: &str,
        pin: &P,
        mismatch: &str,
        budget: ResumeBudget,
    ) -> io::Result<Self> {
        if budget.read_only {
            return Self::open_existing_seed(path, owner, pin, mismatch, budget);
        }
        if !cfg!(unix) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Writable S3 resume requires a private Unix directory; a verified seed can be opened read-only",
            ));
        }
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .ok_or_else(|| invalid("resume directory needs an explicit name"))?;
        let parent = Dir::open_ambient_dir(parent_path, ambient_authority())?;
        let directory = match parent.open_dir_nofollow(name) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                #[cfg(unix)]
                {
                    use cap_std::fs::DirBuilder;
                    use cap_std::fs::DirBuilderExt;
                    let mut options = DirBuilder::new();
                    options.mode(0o700);
                    match parent.create_dir_with(name, &options) {
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                        result => result?,
                    }
                    crate::pool::sync_dir(parent_path)?;
                }
                parent.open_dir_nofollow(name)?
            }
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        {
            use cap_std::fs::{MetadataExt, PermissionsExt};
            let metadata = directory.dir_metadata()?;
            if metadata.permissions().mode() & 0o077 != 0
                || metadata.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(invalid(
                    "resume directory must be private and owned by the current user",
                ));
            }
        }

        // No lease creation in an unrelated, already populated directory.
        // A genuinely interrupted stage may have only its lock/temporary file.
        let before = inventory(&directory, owner, budget)?;
        if (before.records > 0 || before.part_scratch) && open_regular(&directory, owner)?.is_none()
        {
            return Err(invalid(
                "resume directory has parts but no complete owner marker",
            ));
        }
        let lease = ResumeLease::acquire(open_lease(&directory)?)?;
        let root_sync = File::open(path)?;
        if same_file::Handle::from_file(directory.try_clone()?.into_std_file())?
            != same_file::Handle::from_file(root_sync.try_clone()?)?
        {
            return Err(invalid(
                "resume directory changed while acquiring its lease",
            ));
        }
        let actual = inventory(&directory, owner, budget)?;
        if let Some(mut file) = open_regular(&directory, owner)? {
            let bytes = crate::io::read_bounded(&mut file, MARKER_LIMIT)?;
            let found: P = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if &found != pin {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("resume directory belongs to a {mismatch}"),
                ));
            }
            // The exact owner, full inventory and exclusive lease are all
            // checked. Never discard a committed part or arbitrary entry.
            if actual.part_scratch {
                directory.remove_file(PART_SCRATCH)?;
                root_sync.sync_all()?;
            }
        } else {
            if actual.records != 0 || actual.part_scratch {
                return Err(invalid(
                    "resume directory has parts but no complete owner marker",
                ));
            }
            let bytes = serde_json::to_vec(pin).map_err(io::Error::other)?;
            if actual.entries >= budget.records {
                return Err(invalid("resume directory has no room for its owner marker"));
            }
            let pending = format!("{TEMP_PREFIX}{}", Uuid::new_v4().simple());
            publish_private(&directory, &root_sync, &pending, owner, &bytes)?;
        }
        Ok(Self::from_inventory(
            directory,
            Some(ResumeWriter {
                root_sync,
                _lease: lease,
            }),
            actual,
            budget,
        ))
    }

    fn open_existing_seed<P: serde::de::DeserializeOwned + Eq>(
        path: &Path,
        owner: &str,
        pin: &P,
        mismatch: &str,
        budget: ResumeBudget,
    ) -> io::Result<Self> {
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .ok_or_else(|| invalid("resume directory needs an explicit name"))?;
        let parent = Dir::open_ambient_dir(parent_path, ambient_authority())?;
        let directory = parent.open_dir_nofollow(name)?;
        let mut marker = open_regular(&directory, owner)?
            .ok_or_else(|| invalid("read-only resume needs a complete existing owner marker"))?;
        let bytes = crate::io::read_bounded(&mut marker, MARKER_LIMIT)?;
        let found: P = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if &found != pin {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("resume directory belongs to a {mismatch}"),
            ));
        }
        // No lock, directory, or file creation. A mutable external seed is
        // never authority: fetch checks every byte against the pinned part ID.
        let actual = inventory(&directory, owner, budget)?;
        Ok(Self::from_inventory(directory, None, actual, budget))
    }

    fn from_inventory(
        directory: Dir,
        writer: Option<ResumeWriter>,
        actual: Inventory,
        budget: ResumeBudget,
    ) -> Self {
        Self {
            directory,
            writer,
            usage: Cell::new((actual.entries, actual.bytes)),
            budget,
            stats: Cell::new(ResumePartStats {
                retained_bytes: actual.bytes,
                ..ResumePartStats::default()
            }),
        }
    }

    pub(super) fn fetch(
        &self,
        id: ObjectId,
        length: usize,
        load: impl FnOnce() -> io::Result<Vec<u8>>,
    ) -> io::Result<Vec<u8>> {
        if length == 0 || length > PART {
            return Err(invalid("invalid resume part length"));
        }
        let name = format!("{PART_PREFIX}{id}");
        if let Some(mut file) = open_regular(&self.directory, &name)? {
            let bytes = crate::io::read_bounded(&mut file, length as u64)?;
            if bytes.len() != length || blob_id(&bytes) != id {
                return Err(invalid(
                    "saved S3 part does not match its exact size and identity",
                ));
            }
            let mut stats = self.stats.get();
            stats.reused_parts += 1;
            stats.reused_bytes += length as u64;
            self.stats.set(stats);
            return Ok(bytes);
        }
        let bytes = load()?;
        if bytes.len() != length || blob_id(&bytes) != id {
            return Err(invalid(
                "downloaded S3 part does not match its exact size and identity",
            ));
        }
        let (files, used) = self.usage.get();
        let mut stats = self.stats.get();
        stats.fetched_parts += 1;
        stats.fetched_bytes += length as u64;
        let admissible = used
            .checked_add(length as u64)
            .filter(|&n| n <= self.budget.bytes && files < self.budget.records);
        if let Some((writer, next)) = self.writer.as_ref().zip(admissible) {
            publish_private(
                &self.directory,
                &writer.root_sync,
                PART_SCRATCH,
                &name,
                &bytes,
            )?;
            self.usage.set((files + 1, next));
            stats.retained_bytes = next;
            #[cfg(test)]
            if std::env::var_os("RAVEL_TEST_PROJECT_RESUME_CUT").is_some()
                && stats.fetched_parts == 2
            {
                std::process::exit(96);
            }
        }
        self.stats.set(stats);
        Ok(bytes)
    }

    pub(super) fn stats(&self) -> ResumePartStats {
        self.stats.get()
    }
}

#[derive(Default)]
struct Inventory {
    entries: usize,
    records: usize,
    bytes: u64,
    part_scratch: bool,
}

fn inventory(dir: &Dir, owner: &str, budget: ResumeBudget) -> io::Result<Inventory> {
    let mut sum = Inventory::default();
    for row in dir.entries()? {
        let row = row?;
        let name = row.file_name();
        let text = name
            .to_str()
            .ok_or_else(|| invalid("unexpected non-UTF-8 resume entry"))?;
        if text == owner || text == LEASE {
            if !dir.symlink_metadata(&name)?.is_file() {
                return Err(invalid("resume control is not an ordinary file"));
            }
            continue;
        }
        let record = text
            .strip_prefix(PART_PREFIX)
            .is_some_and(|v| v.parse::<ObjectId>().is_ok_and(|id| id.to_string() == v));
        let pending = text
            .strip_prefix(TEMP_PREFIX)
            .is_some_and(|v| v.len() == SUFFIX && v.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !record && !pending {
            return Err(invalid("unrecognized entry in resume directory"));
        }
        let meta = dir.symlink_metadata(&name)?;
        if !meta.is_file() || meta.len() > PART as u64 {
            return Err(invalid("resume cache entry is not a bounded regular file"));
        }
        if text == PART_SCRATCH {
            sum.part_scratch = true;
            continue;
        }
        if sum.entries >= budget.records {
            return Err(invalid(
                "resume directory exceeds its verified record budget",
            ));
        }
        sum.entries += 1;
        sum.records += usize::from(record);
        sum.bytes = sum
            .bytes
            .checked_add(meta.len())
            .filter(|&size| size <= budget.bytes)
            .ok_or_else(|| invalid("resume directory exceeds the approved cache byte budget"))?;
    }
    Ok(sum)
}

fn file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options
}

/// Publish a checked immutable seed as one fresh directory. This is not
/// the writable per-part cache: no lock, resume writer, or existing names
/// are ever adopted. Windows can use the same read-only seed format.
pub(super) fn publish_output_seed(
    destination: &Path,
    pin: &ImmutableOutputPin,
    parts: &[(ObjectId, usize)],
    budget: ResumeBudget,
    mut load: impl FnMut(ObjectId, usize) -> io::Result<Vec<u8>>,
) -> io::Result<()> {
    let mut total = 0u64;
    let mut ids = std::collections::BTreeSet::new();
    for &(id, length) in parts {
        if length == 0 || length > PART || !ids.insert(id) {
            return Err(invalid("seed needs distinct bounded part witnesses"));
        }
        total = total
            .checked_add(length as u64)
            .ok_or_else(|| invalid("resume seed length overflow"))?;
    }
    if parts.is_empty() || parts.len() > budget.records || total > budget.bytes {
        return Err(invalid(
            "resume seed does not fit its private retention budget",
        ));
    }
    crate::bundle::restore_new(
        destination,
        |stage| {
            for &(id, length) in parts {
                let bytes = load(id, length)?;
                if bytes.len() != length || blob_id(&bytes) != id {
                    return Err(invalid("resume seed part differs from its exact witness"));
                }
                let mut output = File::create_new(stage.join(format!("{PART_PREFIX}{id}")))?;
                output.write_all(&bytes)?;
                output.sync_all()?;
            }
            crate::io::publish_new(
                &stage.join(OUTPUT_OWNER),
                &serde_json::to_vec(pin).map_err(io::Error::other)?,
            )?;
            crate::io::sync_directory(stage)
        },
        || crate::bundle::restore_cut("before-immutable-output-seed"),
    )
}

pub(super) fn plan_output_seed(
    parts: impl IntoIterator<Item = (ObjectId, usize)>,
    budget: ResumeBudget,
    transfer_left: u64,
) -> Vec<(ObjectId, usize)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut left = budget.bytes.min(transfer_left);
    let mut chosen = Vec::new();
    for (id, bytes) in parts {
        if chosen.len() >= budget.records {
            break;
        }
        if bytes as u64 <= left && seen.insert(id) {
            chosen.push((id, bytes));
            left -= bytes as u64;
        }
    }
    chosen
}

fn open_regular(dir: &Dir, name: &str) -> io::Result<Option<File>> {
    match dir.open_with(name, &file_options()) {
        Ok(file) if file.metadata()?.is_file() => Ok(Some(file.into_std())),
        Ok(_) => Err(invalid("resume entry is not an ordinary file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_lease(dir: &Dir) -> io::Result<File> {
    let mut options = file_options();
    options.write(true);
    let answer = match dir.open_with(LEASE, &options) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut exclusive = options.clone();
            exclusive.create_new(true);
            match dir.open_with(LEASE, &exclusive) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    dir.open_with(LEASE, &options)
                }
                result => result,
            }
        }
        result => result,
    }?;
    if !answer.metadata()?.is_file() {
        return Err(invalid("resume lease is not an ordinary file"));
    }
    Ok(answer.into_std())
}

fn publish_private(
    dir: &Dir,
    sync_directory: &File,
    pending: &str,
    name: &str,
    data: &[u8],
) -> io::Result<()> {
    let mut options = file_options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = dir.open_with(pending, &options)?;
    let result = (|| {
        #[cfg(test)]
        if pending == PART_SCRATCH && part_scratch_test_boundary("partial") {
            file.write_all(&data[..1])?;
            std::process::exit(97);
        }
        file.write_all(data)?;
        file.sync_all()?;
        #[cfg(test)]
        if pending == PART_SCRATCH && part_scratch_test_boundary("ready") {
            std::process::exit(97);
        }
        // linkat refuses replacement, and both names are relative to the
        // same already opened private directory rather than ambient paths.
        dir.hard_link(pending, dir, name)?;
        #[cfg(test)]
        if pending == PART_SCRATCH && part_scratch_test_boundary("linked") {
            std::process::exit(97);
        }
        Ok::<(), io::Error>(())
    })();
    drop(file);
    let removal = dir.remove_file(pending);
    result?;
    removal?;
    sync_directory.sync_all()
}

#[cfg(test)]
fn part_scratch_test_boundary(expected: &str) -> bool {
    std::env::var("RAVEL_TEST_RESUME_PART_SCRATCH").as_deref() == Ok(expected)
}

#[cfg(test)]
mod portable_seed_tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_seed_reuses_only_checked_bytes_without_a_writer_or_new_cache_files() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("portable-seed");
        fs::create_dir(&source).unwrap();
        let pin = ResumePin::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            blob_id(b"snapshot"),
            blob_id(b"bank"),
        );
        let owned = serde_json::to_vec(&pin).unwrap();
        fs::write(source.join(OWNER), &owned).unwrap();
        let reused = blob_id(b"seed");
        let missing = blob_id(b"network");
        let path = source.join(format!("{PART_PREFIX}{reused}"));
        fs::write(&path, b"seed").unwrap();
        let budget = ResumeBudget::new(4).with_read_only(true);
        let view = PartStage::open(&source, &pin, budget).unwrap();
        assert_eq!(
            view.fetch(reused, 4, || panic!("already verified seed bytes"))
                .unwrap(),
            b"seed"
        );
        for _ in 0..2 {
            assert_eq!(
                view.fetch(missing, 7, || Ok(b"network".to_vec())).unwrap(),
                b"network"
            );
        }
        let stats = view.stats();
        assert_eq!(
            (
                stats.reused_parts,
                stats.fetched_parts,
                stats.retained_bytes
            ),
            (1, 2, 4)
        );
        assert!(!source.join(LEASE).exists());
        assert!(!source.join(PART_SCRATCH).exists());
        assert!(!source.join(format!("{PART_PREFIX}{missing}")).exists());
        assert_eq!(fs::read(source.join(OWNER)).unwrap(), owned);
        assert_eq!(fs::read(&path).unwrap(), b"seed");
        // Concurrent or copied changes are never accepted as cached content.
        fs::write(&path, b"torn").unwrap();
        assert!(
            view.fetch(reused, 4, || panic!("damage is not bypassed"))
                .is_err()
        );
    }

    #[test]
    fn seed_and_destination_must_refer_to_independent_entries() {
        let scratch = tempfile::tempdir().unwrap();
        let seed = scratch.path().join("PartSeed");
        fs::create_dir(&seed).unwrap();
        assert!(require_independent_paths(&seed, &seed).is_err());
        assert!(require_independent_paths(&seed.join("new-target"), &seed).is_err());
        assert!(require_independent_paths(&scratch.path().join("new-target"), &seed).is_ok());

        let alternate = scratch.path().join("partseed");
        if alternate.is_dir() {
            assert!(require_independent_paths(&alternate, &seed).is_err());
            assert!(require_independent_paths(&alternate.join("nested"), &seed).is_err());
        }
    }

    #[test]
    fn read_only_seed_requires_exact_preexisting_owner_and_checks_the_budget() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("seed");
        let pin = ResumePin::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            blob_id(b"snapshot"),
            blob_id(b"bank"),
        );
        let other = ResumePin::new(
            pin.remote,
            pin.project,
            blob_id(b"other snapshot"),
            blob_id(b"bank"),
        );
        let budget = ResumeBudget::new(3).with_read_only(true);
        assert!(PartStage::open(&source, &pin, budget).is_err());
        assert!(!source.exists());
        fs::create_dir(&source).unwrap();
        assert!(PartStage::open(&source, &pin, budget).is_err());
        assert!(fs::read_dir(&source).unwrap().next().is_none());
        let marker = serde_json::to_vec(&pin).unwrap();
        fs::write(source.join(OWNER), &marker).unwrap();
        assert!(PartStage::open(&source, &other, budget).is_err());
        fs::write(
            source.join(format!("{PART_PREFIX}{}", blob_id(b"four"))),
            b"four",
        )
        .unwrap();
        assert!(PartStage::open(&source, &pin, budget).is_err());
        assert!(!source.join(LEASE).exists());
        assert_eq!(fs::read(source.join(OWNER)).unwrap(), marker);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        format::Identity,
        object::blob_hasher,
        project::{ComponentSpec, Project},
        repository::Repository,
        s3_remote::{Key, S3Remote, Transport},
        snapshots::SnapshotSelector,
    };
    use std::{collections::BTreeMap, fs, process::Command};

    #[test]
    fn immutable_output_resume_is_owned_by_exact_remote_kind_and_content() {
        let home = tempfile::tempdir().unwrap();
        let at = home.path().join("resume");
        let remote = Uuid::new_v4();
        let data = b"exact staged bytes";
        let id = blob_id(data);
        let content = blob_id(b"one archive ID");
        let pin = ImmutableOutputPin::new(remote, ImmutableOutputKind::Release, content);
        {
            let stage =
                PartStage::open_immutable_output(&at, &pin, ResumeBudget::default()).unwrap();
            assert_eq!(
                stage.fetch(id, data.len(), || Ok(data.to_vec())).unwrap(),
                data
            );
            assert_eq!(stage.stats().fetched_bytes, data.len() as u64);
        }
        let other = [
            ImmutableOutputPin::new(remote, ImmutableOutputKind::Artifact, content),
            ImmutableOutputPin::new(Uuid::new_v4(), ImmutableOutputKind::Release, content),
            ImmutableOutputPin::new(
                remote,
                ImmutableOutputKind::Release,
                blob_id(b"other archive"),
            ),
        ];
        for wrong in &other {
            assert!(PartStage::open_immutable_output(&at, wrong, ResumeBudget::default()).is_err());
        }
        let stage = PartStage::open_immutable_output(&at, &pin, ResumeBudget::default()).unwrap();
        assert_eq!(
            stage
                .fetch(id, data.len(), || panic!(
                    "exact part should already be retained"
                ))
                .unwrap(),
            data
        );
        assert_eq!(stage.stats().fetched_bytes, 0);
        assert_eq!(stage.stats().reused_bytes, data.len() as u64);
    }

    fn remote() -> S3Remote {
        S3Remote {
            profile: crate::s3_remote::SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(object_store::memory::InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("resume-proof").unwrap(),
            },
            id: Uuid::from_u128(80),
        }
    }

    // Freeze the synthetic provider's exact bytes so a separate child can
    // read the same bank without needing a network service for a cut test.
    fn store_provider_fixture(remote: &S3Remote, directory: &Path) {
        use futures_util::TryStreamExt;
        let rows: Vec<_> = remote
            .transport
            .runtime
            .block_on(remote.transport.store.list(None).try_collect())
            .unwrap();
        for row in rows {
            let path = directory.join(row.location.as_ref());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = remote
                .transport
                .get(&row.location, row.size as usize)
                .unwrap()
                .unwrap()
                .bytes;
            fs::write(path, bytes).unwrap();
        }
    }

    fn read_provider_fixture(directory: &Path) -> S3Remote {
        let remote = remote();
        let mut dirs = vec![directory.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(path);
                } else {
                    let key = Key::parse(path.strip_prefix(directory).unwrap().to_str().unwrap())
                        .unwrap();
                    remote
                        .transport
                        .put(&key, fs::read(path).unwrap(), object_store::PutMode::Create)
                        .unwrap();
                }
            }
        }
        remote
    }

    #[test]
    fn project_resume_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_PROJECT_RESUME_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let project: Uuid = std::env::var("RAVEL_TEST_PROJECT_RESUME_ID")
            .unwrap()
            .parse()
            .unwrap();
        let branch = "main".parse().unwrap();
        read_provider_fixture(&root.join("provider"))
            .clone_project_resuming(
                project,
                &branch,
                &root.join("retry"),
                &branch,
                &root.join("cache"),
            )
            .unwrap();
        panic!("expected interruption after the second durable part");
    }

    #[test]
    fn project_clone_recovers_two_verified_parts_after_a_real_process_exit() {
        let scope = tempfile::tempdir().unwrap();
        let root = scope.path();
        let donor = root.join("donor");
        let project_root = root.join("project");
        let provider = root.join("provider");
        for path in [&donor, &project_root, &provider] {
            fs::create_dir(path).unwrap();
        }
        let remote = remote();
        let owner = Repository::initialize(&donor).unwrap();
        let length = (8 * PART + 129) as u64;
        let mut hash = blob_hasher(length);
        let mut asset = File::create(donor.join("asset")).unwrap();
        let mut part_ids = Vec::new();
        for value in [200, 211, 222, 222, 222, 222, 222, 222] {
            let part = vec![value; PART];
            part_ids.push(blob_id(&part));
            asset.write_all(&part).unwrap();
            hash.update(&part);
        }
        let tail = [18u8; 129];
        asset.write_all(&tail).unwrap();
        hash.update(&tail);
        drop(asset);
        let expected = ObjectId(*hash.finalize().as_bytes());
        let branch = "main".parse().unwrap();
        owner.stage_files(vec!["asset".parse().unwrap()]).unwrap();
        owner
            .commit_staged(
                &branch,
                Identity {
                    name: b"Resume fixture".to_vec(),
                    email: b"resume@example.test".to_vec(),
                    seconds: 11,
                    offset_minutes: 0,
                },
                b"segmented source".to_vec(),
            )
            .unwrap();
        let project = Project::initialize(&project_root, "resume-proof").unwrap();
        project
            .add_component(
                &owner,
                ComponentSpec {
                    name: "assets".into(),
                    mount: "assets".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        let prepared = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let pin = project.resume_snapshot(prepared.operation).unwrap();
        let id = project.info().id;
        remote
            .push_project(&project, &SnapshotSelector::Id(pin.id), &branch, None)
            .unwrap();
        let (head, _) = remote.read_project_ref(id, &branch).unwrap().unwrap();
        let bank = head.bank.unwrap().parse().unwrap();
        store_provider_fixture(&remote, &provider);
        drop(project);
        drop(owner);
        fs::remove_dir_all(donor).unwrap();
        fs::remove_dir_all(project_root).unwrap();

        let proc = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "s3_remote::resume::tests::project_resume_cut_child",
            ])
            .env("RAVEL_TEST_PROJECT_RESUME_ROOT", root)
            .env("RAVEL_TEST_PROJECT_RESUME_ID", id.to_string())
            .env("RAVEL_TEST_PROJECT_RESUME_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(proc.status.code(), Some(96), "{proc:?}");
        assert!(!root.join("retry").exists());
        let cache = root.join("cache");
        assert_eq!(
            fs::metadata(cache.join(format!("part-{}", part_ids[0])))
                .unwrap()
                .len(),
            PART as u64
        );
        assert_eq!(
            fs::metadata(cache.join(format!("part-{}", part_ids[1])))
                .unwrap()
                .len(),
            PART as u64
        );
        let wrong_pin = ResumePin::new(remote.id, id, blob_id(b"other Snapshot"), bank);
        assert!(PartStage::open(&cache, &wrong_pin, ResumeBudget::default()).is_err());

        // These fixture provider keys no longer serve either checked part.
        for part in &part_ids[..2] {
            let key = remote.part_key(*part).unwrap();
            remote
                .transport
                .runtime
                .block_on(remote.transport.store.delete(&key))
                .unwrap();
        }
        let fresh = root.join("fresh-no-resume");
        assert!(remote.clone_project(id, &branch, &fresh, &branch).is_err());
        assert!(!fresh.exists());

        let first_cache = cache.join(format!("part-{}", part_ids[0]));
        fs::write(&first_cache, vec![0; PART]).unwrap();
        let bad = root.join("corrupted-local-cache");
        let error = remote
            .clone_project_resuming(id, &branch, &bad, &branch, &cache)
            .unwrap_err();
        assert!(error.to_string().contains("saved S3 part does not match"));
        assert!(!bad.exists());
        fs::write(&first_cache, vec![200; PART]).unwrap();

        let retry = root.join("retry");
        let (finished, stats) = remote
            .clone_project_resuming(id, &branch, &retry, &branch, &cache)
            .unwrap();
        assert_eq!(finished.snapshot, pin.id.to_string());
        assert_eq!(stats.fetched_parts, 2);
        assert_eq!(stats.fetched_bytes, (PART + 129) as u64);
        assert_eq!(stats.reused_parts, 7);
        assert_eq!(stats.reused_bytes, (7 * PART) as u64);
        assert_eq!(stats.retained_bytes, (3 * PART + 129) as u64);
        let restored = Project::open(&retry).unwrap();
        let out = root.join("materialized");
        restored
            .materialize_snapshot(&SnapshotSelector::Id(pin.id), &out)
            .unwrap();
        let file = File::open(out.join("assets").join("asset")).unwrap();
        assert_eq!(file.metadata().unwrap().len(), length);
        assert_eq!(
            crate::pool::copy_hashed(&mut &file, &mut io::sink(), length).unwrap(),
            expected
        );
    }

    #[test]
    fn repository_resume_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_REPOSITORY_RESUME_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let remote = read_provider_fixture(&root.join("provider"));
        let main = "main".parse().unwrap();
        if let Ok(head) = std::env::var("RAVEL_TEST_REPOSITORY_FETCH_HEAD") {
            let repo = Repository::open(&root.join("fetch-target")).unwrap();
            remote
                .fetch_resuming_at(
                    &main,
                    &repo,
                    &"tracking".parse().unwrap(),
                    None,
                    head.parse().unwrap(),
                    &root.join("fetch-cache"),
                )
                .unwrap();
        } else {
            remote
                .clone_to_resuming(&main, &root.join("retry"), &root.join("cache"))
                .unwrap();
        }
        panic!("expected interruption after the second durable part");
    }

    #[test]
    fn repository_clone_resumes_checked_parts_after_process_exit_and_refuses_wrong_stage() {
        use std::io::Read;
        let scope = tempfile::tempdir().unwrap();
        let root = scope.path();
        let source = root.join("source");
        let provider = root.join("provider");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&provider).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let remote = remote();
        let branch = "main".parse().unwrap();
        let data = source.join("body");
        let mut file = File::create(&data).unwrap();
        let mut hash = blob_hasher((8 * PART + 19) as u64);
        let mut first_parts = Vec::new();
        for value in [1, 2, 3, 3, 3, 3, 3, 3] {
            let bytes = vec![value; PART];
            if first_parts.len() < 2 {
                first_parts.push(blob_id(&bytes));
            }
            file.write_all(&bytes).unwrap();
            hash.update(&bytes);
        }
        file.write_all(&[7; 19]).unwrap();
        hash.update(&[7; 19]);
        drop(file);
        repo.stage_files(vec!["body".parse().unwrap()]).unwrap();
        let head = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Resume fixture".to_vec(),
                    email: b"resume@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"repository cut".to_vec(),
            )
            .unwrap();
        remote
            .push(&repo, &crate::selector::Revision::Current, &branch, None)
            .unwrap();
        let other_branch = "other".parse().unwrap();
        remote
            .push(
                &repo,
                &crate::selector::Revision::Current,
                &other_branch,
                None,
            )
            .unwrap();
        store_provider_fixture(&remote, &provider);
        drop(repo);
        fs::remove_dir_all(source).unwrap();

        let proc = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "s3_remote::resume::tests::repository_resume_cut_child",
            ])
            .env("RAVEL_TEST_REPOSITORY_RESUME_ROOT", root)
            .env("RAVEL_TEST_PROJECT_RESUME_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(proc.status.code(), Some(96), "{proc:?}");
        let receiver = root.join("fetch-target");
        fs::create_dir(&receiver).unwrap();
        let client = Repository::initialize(&receiver).unwrap();
        fs::write(receiver.join("untracked"), b"do not touch").unwrap();
        let tracking = "tracking".parse().unwrap();
        let proc = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "s3_remote::resume::tests::repository_resume_cut_child",
            ])
            .env("RAVEL_TEST_REPOSITORY_RESUME_ROOT", root)
            .env("RAVEL_TEST_PROJECT_RESUME_CUT", "1")
            .env("RAVEL_TEST_REPOSITORY_FETCH_HEAD", head.to_string())
            .output()
            .unwrap();
        assert_eq!(proc.status.code(), Some(96), "{proc:?}");
        assert_eq!(client.read_branch(&tracking).unwrap(), None);
        assert_eq!(client.read_branch(&branch).unwrap(), None);
        let fetch_cache = root.join("fetch-cache");
        assert!(fetch_cache.join(REPOSITORY_OWNER).is_file());
        assert_eq!(
            fs::read(receiver.join("untracked")).unwrap(),
            b"do not touch"
        );
        let untouched = root.join("stale-fetch");
        let stale = remote
            .fetch_resuming_at(
                &branch,
                &client,
                &tracking,
                None,
                blob_id(b"different head"),
                &untouched,
            )
            .unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::WouldBlock);
        assert!(!untouched.exists());

        let cache = root.join("cache");
        assert!(cache.join(REPOSITORY_OWNER).is_file());
        assert!(!root.join("retry").exists());
        let wrong = root.join("wrong-ref");
        assert!(
            remote
                .clone_to_resuming(&other_branch, &wrong, &cache)
                .is_err()
        );
        assert!(!wrong.exists());
        let project = ResumePin::new(
            remote.id,
            Uuid::new_v4(),
            blob_id(b"snapshot"),
            blob_id(b"bank"),
        );
        assert!(PartStage::open(&cache, &project, ResumeBudget::default()).is_err());
        assert!(!cache.join(OWNER).exists());
        for id in &first_parts {
            let key = remote.part_key(*id).unwrap();
            remote
                .transport
                .runtime
                .block_on(remote.transport.store.delete(&key))
                .unwrap();
        }
        let (received, ran) = remote
            .fetch_resuming_at(&branch, &client, &tracking, None, head, &fetch_cache)
            .unwrap();
        assert_eq!(received.commit, head.to_string());
        assert_eq!(ran.reused_bytes, (7 * PART) as u64);
        assert_eq!(ran.fetched_bytes, (PART + 19) as u64);
        assert_eq!(client.read_branch(&tracking).unwrap(), Some(head));
        assert_eq!(client.read_branch(&branch).unwrap(), None);
        assert_eq!(client.current_branch().unwrap(), branch);
        assert!(!receiver.join("body").exists());
        assert_eq!(
            fs::read(receiver.join("untracked")).unwrap(),
            b"do not touch"
        );
        client.verify_commit_closure(head).unwrap();
        drop(client);
        fs::remove_dir_all(receiver).unwrap(); // Only the disposable fetch test target.
        fs::remove_dir_all(fetch_cache).unwrap();

        let fresh = root.join("fresh");
        assert!(remote.clone_to(&branch, &fresh).is_err());
        assert!(!fresh.exists());
        let damaged = cache.join(format!("part-{}", first_parts[0]));
        fs::write(&damaged, vec![0; PART]).unwrap();
        let retry = root.join("retry");
        let err = remote
            .clone_to_resuming(&branch, &retry, &cache)
            .unwrap_err();
        assert!(err.to_string().contains("saved S3 part does not match"));
        assert!(!retry.exists());
        fs::write(damaged, vec![1; PART]).unwrap();
        let (result, stats) = remote.clone_to_resuming(&branch, &retry, &cache).unwrap();
        assert_eq!(result.commit, head.to_string());
        assert_eq!(stats.reused_bytes, (7 * PART) as u64);
        assert_eq!(stats.fetched_bytes, (PART + 19) as u64);
        let mut recovered = File::open(retry.join("body")).unwrap();
        assert_eq!(
            crate::pool::copy_hashed(&mut recovered, &mut io::sink(), (8 * PART + 19) as u64)
                .unwrap(),
            ObjectId(*hash.finalize().as_bytes())
        );
        assert_eq!(recovered.read(&mut [0]).unwrap(), 0);
        Repository::open(&retry).unwrap().verify(true).unwrap();
    }

    #[test]
    fn resume_rejects_unrelated_owner_paths_without_installing_a_lease() {
        let temp = tempfile::tempdir().unwrap();
        use std::os::unix::fs::{DirBuilderExt, symlink};
        let local = temp.path().join("user-documents");
        fs::DirBuilder::new().mode(0o700).create(&local).unwrap();
        fs::write(local.join("important"), b"not Ravel state").unwrap();
        let shared = ResumePin::new(Uuid::new_v4(), Uuid::new_v4(), blob_id(b"s"), blob_id(b"b"));
        assert!(PartStage::open(&local, &shared, ResumeBudget::default()).is_err());
        assert!(!local.join(LEASE).exists());
        let redirected = temp.path().join("link");
        symlink(&local, &redirected).unwrap();
        assert!(PartStage::open(&redirected, &shared, ResumeBudget::default()).is_err());
        assert!(!local.join(OWNER).exists());
        assert_eq!(
            fs::read(local.join("important")).unwrap(),
            b"not Ravel state"
        );
        assert!(require_independent_paths(&local, &local).is_err());
        assert!(require_independent_paths(&local.join("inside"), &local).is_err());
    }

    #[test]
    fn cache_lease_drop_unlocks_even_with_an_inherited_descriptor() {
        let temporary = tempfile::tempdir().unwrap();
        let directory = Dir::open_ambient_dir(temporary.path(), ambient_authority()).unwrap();
        let first = ResumeLease::acquire(open_lease(&directory).unwrap()).unwrap();
        let inherited = first.0.try_clone().unwrap();
        assert!(ResumeLease::acquire(open_lease(&directory).unwrap()).is_err());
        drop(first);
        let second = ResumeLease::acquire(open_lease(&directory).unwrap()).unwrap();
        drop(inherited);
        assert!(ResumeLease::acquire(open_lease(&directory).unwrap()).is_err());
        drop(second);
    }

    #[test]
    fn an_explicit_cache_budget_can_grow_but_does_not_change_identity_or_admit_wrong_parts() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("private");
        let pin = ResumePin::new(Uuid::new_v4(), Uuid::new_v4(), blob_id(b"s"), blob_id(b"b"));
        let one = b"123";
        let two = b"456";
        let stage = PartStage::open(&path, &pin, ResumeBudget::new(3)).unwrap();
        stage.fetch(blob_id(one), 3, || Ok(one.to_vec())).unwrap();
        stage.fetch(blob_id(two), 3, || Ok(two.to_vec())).unwrap();
        assert_eq!(stage.stats().retained_bytes, 3);
        drop(stage);
        assert!(PartStage::open(&path, &pin, ResumeBudget::new(2)).is_err());
        let stage = PartStage::open(&path, &pin, ResumeBudget::new(6)).unwrap();
        stage
            .fetch(blob_id(one), 3, || panic!("verified first part exists"))
            .unwrap();
        assert!(
            stage
                .fetch(blob_id(two), 3, || Ok(b"bad".to_vec()))
                .is_err()
        );
        assert_eq!(stage.stats().retained_bytes, 3);
        stage.fetch(blob_id(two), 3, || Ok(two.to_vec())).unwrap();
        assert_eq!(stage.stats().retained_bytes, 6);
        drop(stage);
        let wrong = ResumePin::new(Uuid::new_v4(), Uuid::new_v4(), blob_id(b"s"), blob_id(b"b"));
        assert!(PartStage::open(&path, &wrong, ResumeBudget::new(6)).is_err());
        let stage = PartStage::open(&path, &pin, ResumeBudget::new(6)).unwrap();
        stage
            .fetch(blob_id(two), 3, || panic!("verified second part exists"))
            .unwrap();
        assert_eq!(stage.stats().reused_bytes, 3);
        assert_eq!(ResumeBudget::new((PART as u64) * 72).records, 72);
        assert_eq!(ResumeBudget::default().records, 64);
    }

    #[test]
    fn resume_part_scratch_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_RESUME_PART_SCRATCH_PATH") else {
            return;
        };
        let stage =
            PartStage::open(Path::new(&path), &scratch_test_pin(), scratch_test_budget()).unwrap();
        stage
            .fetch(blob_id(b"two"), 3, || Ok(b"two".to_vec()))
            .unwrap();
        panic!("child did not reach its selected publication boundary");
    }

    fn scratch_test_pin() -> ResumePin {
        ResumePin::new(Uuid::nil(), Uuid::nil(), blob_id(b"s"), blob_id(b"b"))
    }

    fn scratch_test_budget() -> ResumeBudget {
        ResumeBudget {
            bytes: 6,
            records: 2,
            read_only: false,
        }
    }

    #[test]
    fn exact_full_cache_recovers_at_all_part_publication_boundaries() {
        let temp = tempfile::tempdir().unwrap();
        for cut in ["partial", "ready", "linked"] {
            let path = temp.path().join(cut);
            let pin = scratch_test_pin();
            let budget = scratch_test_budget();
            let stage = PartStage::open(&path, &pin, budget).unwrap();
            stage
                .fetch(blob_id(b"one"), 3, || Ok(b"one".to_vec()))
                .unwrap();
            drop(stage);
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "s3_remote::resume::tests::resume_part_scratch_child",
                ])
                .env("RAVEL_TEST_RESUME_PART_SCRATCH", cut)
                .env("RAVEL_TEST_RESUME_PART_SCRATCH_PATH", &path)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(97), "{cut}: {child:?}");
            assert!(path.join(PART_SCRATCH).is_file());
            let wrong = ResumePin::new(Uuid::new_v4(), Uuid::nil(), blob_id(b"s"), blob_id(b"b"));
            assert!(PartStage::open(&path, &wrong, budget).is_err());
            assert!(path.join(PART_SCRATCH).is_file());
            let stage = PartStage::open(&path, &pin, budget).unwrap();
            assert!(!path.join(PART_SCRATCH).exists());
            assert_eq!(
                stage
                    .fetch(blob_id(b"one"), 3, || panic!("verified first part"))
                    .unwrap(),
                b"one"
            );
            assert_eq!(
                stage
                    .fetch(blob_id(b"two"), 3, || {
                        assert_ne!(cut, "linked", "verified committed part must be reused");
                        Ok(b"two".to_vec())
                    })
                    .unwrap(),
                b"two"
            );
            assert_eq!(stage.stats().retained_bytes, 6);
            assert_eq!(
                stage.stats().reused_parts,
                if cut == "linked" { 2 } else { 1 }
            );
        }
    }

    #[test]
    fn resume_scratch_recovery_refuses_ownerless_and_unknown_entries() {
        use std::os::unix::fs::{DirBuilderExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other");
        let path = temp.path().join("cache");
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let scratch = path.join(PART_SCRATCH);
        fs::write(&scratch, b"unknown bytes").unwrap();
        let pin = scratch_test_pin();
        let budget = ResumeBudget::default();
        assert!(PartStage::open(&path, &pin, budget).is_err());
        assert_eq!(fs::read(&scratch).unwrap(), b"unknown bytes");
        assert!(!path.join(LEASE).exists());
        fs::remove_file(&scratch).unwrap();
        drop(PartStage::open(&path, &pin, budget).unwrap());
        fs::write(&other, b"keep the target").unwrap();
        symlink(&other, &scratch).unwrap();
        assert!(PartStage::open(&path, &pin, budget).is_err());
        assert!(fs::symlink_metadata(&scratch).unwrap().is_symlink());
        assert_eq!(fs::read(&other).unwrap(), b"keep the target");
        fs::remove_file(&scratch).unwrap();
        let legacy = path.join(format!("{TEMP_PREFIX}{}", Uuid::new_v4().simple()));
        fs::write(&legacy, b"legacy state").unwrap();
        drop(PartStage::open(&path, &pin, budget).unwrap());
        assert_eq!(fs::read(&legacy).unwrap(), b"legacy state");
    }

    #[test]
    fn a_full_resume_stage_still_reads_checked_parts_without_exceeding_its_cap() {
        let temporary = tempfile::tempdir().unwrap();
        let cache = temporary.path().join("stage");
        let pin = ResumePin::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            blob_id(b"snapshot"),
            blob_id(b"bank"),
        );
        let stage = PartStage::open(&cache, &pin, ResumeBudget::default()).unwrap();
        for v in 0..RECORDS {
            let bytes = v.to_le_bytes();
            stage
                .fetch(blob_id(&bytes), bytes.len(), || Ok(bytes.to_vec()))
                .unwrap();
        }
        let extra = b"outside the optional part budget";
        let id = blob_id(extra);
        assert_eq!(
            stage.fetch(id, extra.len(), || Ok(extra.to_vec())).unwrap(),
            extra
        );
        assert!(!cache.join(format!("{PART_PREFIX}{id}")).exists());
        let recorded = stage.stats();
        assert_eq!(recorded.fetched_parts, RECORDS as u64 + 1);
        assert_eq!(
            recorded.retained_bytes,
            (RECORDS * std::mem::size_of::<usize>()) as u64
        );
        drop(stage);
        let reopened = PartStage::open(&cache, &pin, ResumeBudget::default()).unwrap();
        let first = 0usize.to_le_bytes();
        assert_eq!(
            reopened
                .fetch(blob_id(&first), first.len(), || panic!("should be cached"))
                .unwrap(),
            first
        );
        assert_eq!(reopened.stats().reused_bytes, first.len() as u64);
    }
}

#[cfg(all(test, any(unix, windows)))]
mod fresh_seed_tests {
    use super::*;

    #[test]
    fn seed_budget_selects_distinct_whole_parts_without_writing() {
        let a = ObjectId([1; 32]);
        let b = ObjectId([2; 32]);
        let c = ObjectId([3; 32]);
        let parts = [(a, 10), (b, 9), (a, 10), (c, 3)];
        let keep = plan_output_seed(parts, ResumeBudget::new(13), 13);
        assert_eq!(keep, [(a, 10), (c, 3)]);
        assert!(plan_output_seed(parts, ResumeBudget::new(13), 2).is_empty());
    }

    #[test]
    fn failed_seed_payload_never_exposes_destination_and_exact_seed_is_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("new");
        let pin = ImmutableOutputPin::new(
            Uuid::new_v4(),
            ImmutableOutputKind::PinBackup,
            ObjectId([2; 32]),
        );
        let bytes = b"verified part bytes";
        let part = (blob_id(bytes), bytes.len());
        let budget = ResumeBudget::new(bytes.len() as u64);
        assert!(
            publish_output_seed(&seed, &pin, &[part], budget, |_, _| Ok(vec![
                0;
                bytes.len()
            ]))
            .is_err()
        );
        assert!(!seed.exists());
        publish_output_seed(&seed, &pin, &[part], budget, |_, _| Ok(bytes.to_vec())).unwrap();
        assert!(
            publish_output_seed(&seed, &pin, &[part], budget, |_, _| Ok(bytes.to_vec())).is_err()
        );
        let reader =
            PartStage::open_immutable_output(&seed, &pin, budget.with_read_only(true)).unwrap();
        assert_eq!(
            reader
                .fetch(part.0, part.1, || panic!(
                    "verified part should already be in the seed"
                ))
                .unwrap(),
            bytes
        );
        assert_eq!(std::fs::read_dir(seed).unwrap().count(), 2);
    }
}
