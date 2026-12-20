//! Portable native file deltas: bind exact preimages, verify all replacement
//! bodies privately, then stage one index transaction without touching files.
use crate::{
    bundle::{self, HashReader, HashWriter, compact},
    format::{Kind, Mode},
    index,
    object::ObjectId,
    path::{PathScope, RepoPath},
    pool::LoosePool,
    refs::read_branch,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    transition::{Files, Transition, between},
    workspace::active_branch,
};
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};

mod preimages;
mod project_slice;
pub use project_slice::{
    ComponentPatch, ProjectComponentPreflight, ProjectEditReceipt, ProjectPatchPreflight,
    ProjectPatchReceipt, SealedProjectPatches,
};
mod slice;
pub use slice::EditSlice;

const MAGIC: &[u8] = b"RAVEL-PATCH\x01";
const MAX_HEADER: usize = 8 << 20;
const MAX_PATHS: usize = 16_384;
const COMPACT_LIMITS: compact::Limits = compact::Limits::with_header(MAX_HEADER);
type Node = (Mode, ObjectId);
type Edit = (RepoPath, Option<Node>, Option<Node>);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct NodeRecord {
    mode: u8,
    id: String,
}

impl NodeRecord {
    fn new(node: Node) -> Self {
        Self {
            mode: node.0 as u8,
            id: node.1.to_string(),
        }
    }

    fn decode(&self) -> io::Result<Node> {
        let mode = Mode::try_from(self.mode).map_err(io::Error::other)?;
        if !matches!(mode, Mode::File | Mode::Executable) {
            return invalid("native patch only stages regular and executable files");
        }
        Ok((mode, self.id.parse().map_err(io::Error::other)?))
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Row {
    path: String,
    before: Option<NodeRecord>,
    after: Option<NodeRecord>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    from: String,
    to: String,
    rows: Vec<Row>,
}

struct Changes {
    edits: Vec<Edit>,
    bodies: BTreeMap<ObjectId, Kind>,
}

impl Header {
    fn changes(&self) -> io::Result<Changes> {
        let (from, to): (ObjectId, ObjectId) = (
            self.from.parse().map_err(io::Error::other)?,
            self.to.parse().map_err(io::Error::other)?,
        );
        if from == to || !(1..=MAX_PATHS).contains(&self.rows.len()) {
            return invalid("native patch needs a nonempty bounded exact path delta");
        }
        let mut edits = Vec::<Edit>::with_capacity(self.rows.len());
        let mut bodies = BTreeMap::new();
        for row in &self.rows {
            let path: RepoPath = row.path.parse().map_err(io::Error::other)?;
            if edits
                .last()
                .is_some_and(|(previous, _, _)| previous >= &path)
            {
                return invalid("patch paths are not strictly canonical");
            }
            let before = row.before.as_ref().map(NodeRecord::decode).transpose()?;
            let after = row.after.as_ref().map(NodeRecord::decode).transpose()?;
            if before == after {
                return invalid("patch row does not change its exact preimage");
            }
            if let Some((_, id)) = after {
                bodies.insert(id, Kind::Blob);
            }
            edits.push((path, before, after));
        }
        // Renames and mode-only edits can reuse an exact preimage body.
        // Import checks all such bodies before changing the index.
        for (_, before, _) in &edits {
            if let Some((_, id)) = before {
                bodies.remove(id);
            }
        }
        Ok(Changes { edits, bodies })
    }
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchReceipt {
    pub id: String,
    pub source_from: String,
    pub source_to: String,
    pub paths: usize,
    pub bodies: usize,
    pub payload_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct StagedPatch {
    pub patch: PatchReceipt,
    pub destination: String,
    pub staged: bool,
}

impl Repository {
    /// Export only changed file paths and exact new Blob bodies, not ancestry.
    pub fn write_patch(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
    ) -> io::Result<PatchReceipt> {
        self.write_patch_wrapped(base, target, into, false, None)
    }

    /// Wrap the unchanged logical patch in one bounded Zstd transport frame.
    pub fn write_compact_patch(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
    ) -> io::Result<PatchReceipt> {
        self.write_patch_wrapped(base, target, into, true, None)
    }

    /// Export only exact file changes under the requested literal path roots.
    /// The wire remains a normal native patch: omitted rows are not changes.
    pub fn write_patch_under(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
        paths: &[RepoPath],
        compressed: bool,
    ) -> io::Result<PatchReceipt> {
        let scope = PathScope::new(paths, "patch needs 1–32 literal selected paths")?;
        self.write_patch_wrapped(base, target, into, compressed, Some(&scope))
    }

    fn write_patch_wrapped(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
        compressed: bool,
        scope: Option<&PathScope>,
    ) -> io::Result<PatchReceipt> {
        require_new_patch(into)?;
        let (base, target) = (
            self.inspect_revision(base)?.id,
            self.inspect_revision(target)?.id,
        );
        let (before, after) = if let Some(scope) = scope {
            (
                self.commit_files_under(Some(base), scope.roots())?,
                self.commit_files_under(Some(target), scope.roots())?,
            )
        } else {
            (self.tree_files(Some(base))?, self.tree_files(Some(target))?)
        };
        let mut rows = Vec::new();
        for (path, change) in between(&before, &after)? {
            if rows.len() >= MAX_PATHS {
                return invalid("native patch exceeds its path count limit");
            }
            let (before, after) = match change {
                Transition::Add { new } => (None, Some(new)),
                Transition::Remove { old } => (Some(old), None),
                Transition::Replace { old, new } => (Some(old), Some(new)),
            };
            rows.push(Row {
                path: path.as_str().to_owned(),
                before: before.map(NodeRecord::new),
                after: after.map(NodeRecord::new),
            });
        }
        let header = Header {
            from: base.to_string(),
            to: target.to_string(),
            rows,
        };
        self.publish_patch_header(header, into, compressed)
    }

    fn publish_patch_header(
        &self,
        header: Header,
        into: &Path,
        compressed: bool,
    ) -> io::Result<PatchReceipt> {
        require_new_patch(into)?;
        let changes = header.changes()?;
        let bytes = serde_json::to_vec(&header).map_err(io::Error::other)?;
        if bytes.len() > MAX_HEADER {
            return invalid("native patch header exceeds its byte bound");
        }
        let parent = into
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let (total, checksum) = if compressed {
            let mut encoded = compact::start(staged.as_file_mut())?;
            let total = write_stream(self, &bytes, &changes, &mut encoded)?;
            encoded.finish()?;
            compact::check_stored(staged.as_file(), COMPACT_LIMITS)?;
            total
        } else {
            write_stream(self, &bytes, &changes, staged.as_file_mut())?
        };
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(into)
            .map_err(|error| error.error)?;
        crate::pool::sync_dir(parent)?;
        Ok(receipt(header, &changes, total, checksum))
    }

    /// Verify or stage a patch against an explicit active tip. Deliberately
    /// keeps all current working bytes, and never publishes a commit or ref.
    pub fn stage_patch(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_inner(
            crate::io::open_regular_nofollow(input)?,
            expect,
            check_only,
            false,
            None,
        )
    }

    /// Check only the immutable tree paths directly affected by this patch.
    /// Unrelated pre-existing names and trees are not a worktree verification.
    pub fn stage_patch_selected(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_inner(
            crate::io::open_regular_nofollow(input)?,
            expect,
            check_only,
            true,
            None,
        )
    }

    /// Verify the caller's independent patch identity before any objects or
    /// index rows are published. The expected active tip remains separate.
    pub fn stage_pinned_patch(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
        selected: bool,
        expected_patch: ObjectId,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_inner(
            crate::io::open_regular_nofollow(input)?,
            expect,
            check_only,
            selected,
            Some(expected_patch),
        )
    }

    fn check_project_patch(
        &self,
        input: std::fs::File,
        expect: ObjectId,
        expected_patch: ObjectId,
    ) -> io::Result<StagedPatch> {
        let mut reader = native_input(input)?;
        let header = read_header(&mut reader)?;
        let changes = header.changes()?;
        preimages::check(self, expect, &changes.edits)?;
        self.verify_patch_preimage_bodies(&changes)?;
        let private = tempfile::tempdir()?;
        let temporary = LoosePool::open(private.path())?;
        let (total, checksum) = read_patch_bodies(&temporary, &changes, &mut reader)?;
        if expected_patch.0 != *checksum.as_bytes() {
            return invalid("patch does not match the independently expected logical ID");
        }
        Ok(StagedPatch {
            patch: receipt(header, &changes, total, checksum),
            destination: expect.to_string(),
            staged: false,
        })
    }

    fn verify_patch_preimage_bodies(&self, changes: &Changes) -> io::Result<()> {
        let mut previous = BTreeSet::new();
        for (_, before, _) in &changes.edits {
            if let Some((_, id)) = before {
                if previous.insert(*id) {
                    self.pool().verify_blob(*id)?;
                }
            }
        }
        Ok(())
    }

    fn stage_patch_inner(
        &self,
        input: std::fs::File,
        expect: &Revision,
        check_only: bool,
        selected: bool,
        expected_patch: Option<ObjectId>,
    ) -> io::Result<StagedPatch> {
        let mut reader = native_input(input)?;
        let header = read_header(&mut reader)?;
        let changes = header.changes()?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_idle(&read)?;
        let branch = active_branch(&read)?;
        let head = resolve(self, &read, expect)?;
        if read_branch(&read, &branch)? != Some(head) {
            return invalid("patch destination is not the expected active tip");
        }
        let (generation, staged) = index::snapshot(&read)?;
        if !staged.is_empty() || !index::removals(&read)?.is_empty() {
            return invalid("commit or unstage existing changes before staging a patch");
        }
        read.commit().map_err(sql_error)?;
        if selected {
            preimages::check(self, head, &changes.edits)?;
        } else {
            let files = self.tree_files(Some(head))?;
            validate_preimages(&files, &changes.edits)?;
        }
        self.verify_patch_preimage_bodies(&changes)?;
        let private = tempfile::tempdir()?;
        let temporary = LoosePool::open(private.path())?;
        let (total, checksum) = read_patch_bodies(&temporary, &changes, &mut reader)?;
        if expected_patch.is_some_and(|expected| expected.0 != *checksum.as_bytes()) {
            return invalid("patch does not match the independently expected logical ID");
        }
        let result = StagedPatch {
            patch: receipt(header, &changes, total, checksum),
            destination: head.to_string(),
            staged: !check_only,
        };
        if check_only {
            let check = db.transaction().map_err(sql_error)?;
            validate_destination(&check, &branch, head, generation)?;
            check.commit().map_err(sql_error)?;
            return Ok(result);
        }
        let mut population = self.pool().record_population();
        for &id in changes.bodies.keys() {
            population.copy_exact_blob(&temporary, id, |_| Ok(()))?;
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        validate_destination(&tx, &branch, head, generation)?;
        index::migrate(&tx)?;
        for (path, _, after) in changes.edits {
            if let Some((mode, id)) = after {
                tx.execute(
                    "INSERT INTO staged(path,mode,object_id) VALUES(?1,?2,?3)",
                    params![path.as_str(), mode as u8, &id.0[..]],
                )
                .map_err(sql_error)?;
            } else {
                tx.execute(
                    "INSERT INTO staged_removals(path) VALUES(?1)",
                    [path.as_str()],
                )
                .map_err(sql_error)?;
            }
        }
        index::bump(&tx)?;
        #[cfg(test)]
        if std::env::var_os("RAVEL_TEST_PATCH_INDEX_CUT").is_some() {
            std::process::exit(95);
        }
        tx.commit().map_err(sql_error)?;
        Ok(result)
    }
}

fn require_new_patch(into: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(into) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "patch destination exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    Ok(())
}

fn write_stream(
    repo: &Repository,
    header: &[u8],
    changes: &Changes,
    output: &mut impl Write,
) -> io::Result<(u64, blake3::Hash)> {
    let mut raw = BufWriter::new(output);
    let mut total = 0;
    let checksum = {
        let mut writer = HashWriter::new(&mut raw);
        writer.write_all(MAGIC)?;
        writer.write_all(&(header.len() as u32).to_le_bytes())?;
        writer.write_all(header)?;
        bundle::write_records(repo, &changes.bodies, &mut writer, &mut total)?;
        writer.hash.finalize()
    };
    raw.write_all(checksum.as_bytes())?;
    raw.flush()?;
    Ok((total, checksum))
}

type NativePatchInput = HashReader<BufReader<compact::Input>>;

fn native_input(file: std::fs::File) -> io::Result<NativePatchInput> {
    Ok(HashReader::new(BufReader::new(compact::Input::open(
        file,
        COMPACT_LIMITS,
    )?)))
}

fn read_patch_bodies(
    scratch: &LoosePool,
    changes: &Changes,
    reader: &mut NativePatchInput,
) -> io::Result<(u64, blake3::Hash)> {
    let mut total = 0;
    if !changes.bodies.is_empty()
        && bundle::read_private_records(scratch, changes.bodies.len(), reader, &mut total)?
            != changes.bodies
    {
        return invalid("native patch bodies differ from the exact selected replacement IDs");
    }
    let mut recorded = [0u8; 32];
    reader.source.read_exact(&mut recorded)?;
    let checksum = reader.hash.finalize();
    if checksum.as_bytes() != &recorded || reader.source.read(&mut [0])? != 0 {
        return invalid("native patch checksum differs or archive has trailing bytes");
    }
    Ok((total, checksum))
}

fn validate_destination(
    db: &rusqlite::Connection,
    branch: &crate::refs::BranchName,
    head: ObjectId,
    generation: i64,
) -> io::Result<()> {
    crate::journal::ensure_idle(db)?;
    if active_branch(db)? != *branch
        || read_branch(db, branch)? != Some(head)
        || index::existing_generation(db)? != generation
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "branch or index changed during patch verification",
        ));
    }
    Ok(())
}

fn validate_preimages(current: &Files, edits: &[Edit]) -> io::Result<()> {
    let mut next = current.clone();
    for (path, before, after) in edits {
        if current.get(path).copied() != *before {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "patch preimage differs at {}; nothing staged",
                    path.as_str()
                ),
            ));
        }
        if let Some(node) = after {
            next.insert(path.clone(), *node);
        } else {
            next.remove(path);
        }
    }
    between(current, &next)?;
    Ok(())
}

fn read_header(input: &mut impl Read) -> io::Result<Header> {
    let mut magic = [0u8; MAGIC.len()];
    input.read_exact(&mut magic)?;
    if magic != MAGIC {
        return invalid("unsupported native patch format");
    }
    let mut size = [0u8; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if !(1..=MAX_HEADER).contains(&size) {
        return invalid("native patch header exceeds its byte bound");
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    let header = serde_json::from_slice::<Header>(&bytes).map_err(io::Error::other)?;
    if serde_json::to_vec(&header).map_err(io::Error::other)? != bytes {
        return invalid("native patch header is not canonical");
    }
    Ok(header)
}

fn receipt(header: Header, changes: &Changes, bytes: u64, checksum: blake3::Hash) -> PatchReceipt {
    PatchReceipt {
        id: checksum.to_hex().to_string(),
        source_from: header.from,
        source_to: header.to,
        paths: changes.edits.len(),
        bodies: changes.bodies.len(),
        payload_bytes: bytes,
    }
}

fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, process::Command};

    fn author() -> Identity {
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        }
    }

    fn base_at(path: &Path) -> (Repository, ObjectId) {
        fs::create_dir(path).unwrap();
        let repo = Repository::initialize(path).unwrap();
        fs::write(path.join("old"), b"exact old file").unwrap();
        repo.stage_files(vec!["old".parse().unwrap()]).unwrap();
        let id = repo
            .commit_staged(&"main".parse().unwrap(), author(), b"base".to_vec())
            .unwrap();
        (repo, id)
    }

    #[test]
    fn patch_index_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_PATCH_REPO") else {
            return;
        };
        let file = std::env::var_os("RAVEL_TEST_PATCH_FILE").unwrap();
        let base = std::env::var("RAVEL_TEST_PATCH_BASE")
            .unwrap()
            .parse()
            .unwrap();
        Repository::open(Path::new(&root))
            .unwrap()
            .stage_patch(Path::new(&file), &Revision::Commit(base), false)
            .unwrap();
        panic!("patch staging did not reach its transaction boundary");
    }

    #[test]
    fn process_cut_rolls_back_all_index_edits_and_retry_is_exact() {
        let t = tempfile::tempdir().unwrap();
        let donor = t.path().join("donor");
        let target = t.path().join("target");
        let (source, before) = base_at(&donor);
        let (receiver, same) = base_at(&target);
        assert_eq!(before, same);
        fs::write(donor.join("new"), b"checked replacement file").unwrap();
        source.stage_files(vec!["new".parse().unwrap()]).unwrap();
        let main = "main".parse().unwrap();
        source
            .stage_removals(&main, vec!["old".parse().unwrap()])
            .unwrap();
        let after = source
            .commit_staged(&main, author(), b"target".to_vec())
            .unwrap();
        let file = t.path().join("exact.patch");
        source
            .write_patch(&Revision::Commit(before), &Revision::Commit(after), &file)
            .unwrap();
        let cut = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "patch::tests::patch_index_cut_child"])
            .env("RAVEL_TEST_PATCH_REPO", &target)
            .env("RAVEL_TEST_PATCH_FILE", &file)
            .env("RAVEL_TEST_PATCH_BASE", before.to_string())
            .env("RAVEL_TEST_PATCH_INDEX_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(95), "{cut:?}");
        assert_eq!(receiver.read_branch(&main).unwrap(), Some(before));
        assert!(receiver.staged_entries().unwrap().is_empty());
        let db = database(&target.join(".ravel"), false).unwrap();
        assert!(index::removals(&db).unwrap().is_empty());
        assert_eq!(fs::read(target.join("old")).unwrap(), b"exact old file");
        assert!(!target.join("new").exists());

        receiver
            .stage_patch(&file, &Revision::Commit(before), false)
            .unwrap();
        assert_eq!(
            receiver
                .commit_staged(&main, author(), b"target".to_vec())
                .unwrap(),
            after
        );
        receiver.verify(true).unwrap();
    }
}
