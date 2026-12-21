//! Portable native file deltas: bind exact preimages, verify all replacement
//! bodies privately, then stage one index transaction without touching files.
use crate::{
    bundle::{self, HashReader, HashWriter, compact},
    format::{Kind, MetadataObject, Mode},
    index,
    object::ObjectId,
    path::{PathScope, RepoPath},
    pool::LoosePool,
    refs::read_branch,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    transition::{Files, Transition, patch_between},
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
    ProjectPatchPreparation, ProjectPatchReceipt, SealedProjectPatches,
};
mod slice;
mod topology;
pub use slice::{EditCaptureOptions, EditSlice};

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
struct TreeBefore {
    path: String,
    tree: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    from: String,
    to: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    topology: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tree_preimages: Vec<TreeBefore>,
    rows: Vec<Row>,
}

struct ReadyPatch {
    changes: Changes,
    pool: LoosePool,
    _private: tempfile::TempDir,
    receipt: PatchReceipt,
}

struct Changes {
    edits: Vec<Edit>,
    bodies: BTreeMap<ObjectId, Kind>,
    trees: BTreeMap<RepoPath, ObjectId>,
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
        let mut trees = BTreeMap::new();
        let mut last = None;
        for proof in &self.tree_preimages {
            if !self.topology || last.is_some_and(|prev: &str| prev >= proof.path.as_str()) {
                return invalid("patch Tree preimages are not canonical");
            }
            last = Some(proof.path.as_str());
            let path = proof.path.parse::<RepoPath>().map_err(io::Error::other)?;
            let pos = edits
                .binary_search_by(|(current, _, _)| current.cmp(&path))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Tree preimage has no patch row")
                })?;
            if !matches!(edits[pos], (_, None, Some(_))) {
                return invalid("a Tree preimage must bind an added leaf");
            }
            require_removals(&edits, &path)?;
            trees.insert(path, proof.tree.parse().map_err(io::Error::other)?);
        }
        Ok(Changes {
            edits,
            bodies,
            trees,
        })
    }
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchReceipt {
    pub id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub topology: bool,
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

#[derive(Default)]
pub struct PatchWriteOptions<'a> {
    pub paths: &'a [RepoPath],
    pub compact: bool,
    pub topology: bool,
    pub payload_byte_budget: Option<u64>,
}

#[derive(Default)]
pub struct PatchStageOptions {
    pub check_only: bool,
    pub selected_only: bool,
    pub expected_patch: Option<ObjectId>,
    pub payload_byte_budget: Option<u64>,
}

impl Repository {
    /// Export only changed file paths and exact new Blob bodies, not ancestry.
    pub fn write_patch(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
    ) -> io::Result<PatchReceipt> {
        self.write_patch_with_options(base, target, into, PatchWriteOptions::default())
    }

    /// Wrap the unchanged logical patch in one bounded Zstd transport frame.
    pub fn write_compact_patch(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
    ) -> io::Result<PatchReceipt> {
        self.write_patch_with_options(
            base,
            target,
            into,
            PatchWriteOptions {
                compact: true,
                ..Default::default()
            },
        )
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
        if paths.is_empty() {
            return invalid("patch needs 1–32 literal selected paths");
        }
        self.write_patch_with_options(
            base,
            target,
            into,
            PatchWriteOptions {
                paths,
                compact: compressed,
                ..Default::default()
            },
        )
    }

    /// Write a patch with caller-selected payload bytes. Raw and compact
    /// representations carry the same logical ID and charge the same bytes.
    pub fn write_patch_with_options(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
        options: PatchWriteOptions<'_>,
    ) -> io::Result<PatchReceipt> {
        let scope = (!options.paths.is_empty())
            .then(|| PathScope::new(options.paths, "patch needs 1–32 literal selected paths"))
            .transpose()?;
        self.write_patch_wrapped(base, target, into, scope.as_ref(), options)
    }

    fn write_patch_wrapped(
        &self,
        base: &Revision,
        target: &Revision,
        into: &Path,
        scope: Option<&PathScope>,
        options: PatchWriteOptions<'_>,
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
        for (path, change) in patch_between(&before, &after, options.topology)? {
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
        let mut tree_preimages = Vec::new();
        if options.topology {
            let root = crate::history::load_commit(self, base)?.root;
            let target_root = crate::history::load_commit(self, target)?.root;
            let mut checked = BTreeSet::new();
            for row in &rows {
                let path: RepoPath = row.path.parse().map_err(io::Error::other)?;
                if row.before.is_none() {
                    if let Some((Mode::Directory, tree)) =
                        crate::restore::tree_entry(self, root, &path)?
                    {
                        verify_representable_tree(self, tree, &mut checked)?;
                        tree_preimages.push(TreeBefore {
                            path: row.path.clone(),
                            tree: tree.to_string(),
                        });
                    }
                } else if row.after.is_none() {
                    if let Some((Mode::Directory, tree)) =
                        crate::restore::tree_entry(self, target_root, &path)?
                    {
                        verify_representable_tree(self, tree, &mut checked)?;
                    }
                }
            }
        }
        let header = Header {
            from: base.to_string(),
            to: target.to_string(),
            topology: options.topology,
            tree_preimages,
            rows,
        };
        self.publish_patch_header(header, into, options.compact, options.payload_byte_budget)
    }

    fn publish_patch_header(
        &self,
        header: Header,
        into: &Path,
        compressed: bool,
        payload_budget: Option<u64>,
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
            let limits = wire_limits(payload_budget)?;
            let total = write_stream(self, &bytes, &changes, &mut encoded, payload_budget)?;
            encoded.finish()?;
            compact::check_stored(staged.as_file(), limits)?;
            total
        } else {
            write_stream(self, &bytes, &changes, staged.as_file_mut(), payload_budget)?
        };
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(into)
            .map_err(|error| error.error)?;
        crate::pool::sync_dir(parent)?;
        Ok(receipt(header, &changes, total, checksum))
    }

    /// Verify or stage a patch against an explicit active tip.
    pub fn stage_patch(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_with_options(
            input,
            expect,
            PatchStageOptions {
                check_only,
                ..PatchStageOptions::default()
            },
        )
    }

    /// Check only affected tree paths, without a complete worktree traversal.
    pub fn stage_patch_selected(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_with_options(
            input,
            expect,
            PatchStageOptions {
                check_only,
                selected_only: true,
                ..PatchStageOptions::default()
            },
        )
    }

    /// Bind the exact patch ID separately from its recipient active tip.
    pub fn stage_pinned_patch(
        &self,
        input: &Path,
        expect: &Revision,
        check_only: bool,
        selected_only: bool,
        expected_patch: ObjectId,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_with_options(
            input,
            expect,
            PatchStageOptions {
                check_only,
                selected_only,
                expected_patch: Some(expected_patch),
                ..PatchStageOptions::default()
            },
        )
    }

    /// Stage or check an explicitly admitted native patch.
    pub fn stage_patch_with_options(
        &self,
        input: &Path,
        expect: &Revision,
        options: PatchStageOptions,
    ) -> io::Result<StagedPatch> {
        self.stage_patch_inner(crate::io::open_regular_nofollow(input)?, expect, options)
    }

    fn check_project_patch(
        &self,
        input: std::fs::File,
        expect: ObjectId,
        expected_patch: ObjectId,
    ) -> io::Result<StagedPatch> {
        let mut reader = native_input(input, None)?;
        let header = read_header(&mut reader)?;
        let changes = header.changes()?;
        self.check_patch_preimages(expect, &changes, true, header.topology)?;
        self.verify_patch_preimage_bodies(&changes)?;
        let (total, checksum) = verify_patch_bodies(&changes, &mut reader, None)?;
        check_patch_id(Some(expected_patch), checksum)?;
        Ok(StagedPatch {
            patch: receipt(header, &changes, total, checksum),
            destination: expect.to_string(),
            staged: false,
        })
    }

    // Consume and check the exact opened patch once. Staged body bytes
    // remain private until every selected owner admits its input.
    fn prepare_project_patch(
        &self,
        input: std::fs::File,
        source: ObjectId,
        parent: ObjectId,
        expected: ObjectId,
        budget: u64,
    ) -> io::Result<ReadyPatch> {
        let mut reader = native_input(input, Some(budget))?;
        let header = read_header(&mut reader)?;
        if header.from.parse::<ObjectId>().map_err(io::Error::other)? != source {
            return invalid("Project patch does not start at its exact source pin");
        }
        let changes = header.changes()?;
        self.check_patch_preimages(parent, &changes, true, header.topology)?;
        self.verify_patch_preimage_bodies(&changes)?;
        let private = tempfile::Builder::new()
            .prefix(".project-patch-ready-")
            .tempdir_in(self.pool().root())?;
        let pool = LoosePool::open(private.path())?;
        let (total, checksum) = read_patch_bodies(&pool, &changes, &mut reader, Some(budget))?;
        check_patch_id(Some(expected), checksum)?;
        Ok(ReadyPatch {
            receipt: receipt(header, &changes, total, checksum),
            changes,
            pool,
            _private: private,
        })
    }

    fn write_project_patch_child(
        &self,
        parent: ObjectId,
        tree: ObjectId,
        ready: ReadyPatch,
        author: crate::format::Identity,
        message: Vec<u8>,
    ) -> io::Result<ObjectId> {
        let mut population = self.pool().record_population();
        for &id in ready.changes.bodies.keys() {
            population.install_private_patch_blob(&ready.pool, id)?;
        }
        let mut replacements = Vec::new();
        let mut removals = Vec::new();
        for (path, _, after) in ready.changes.edits {
            if let Some((mode, id)) = after {
                replacements.push(index::StagedEntry { path, mode, id });
            } else {
                removals.push(path);
            }
        }
        let root = self.edit_tree(Some(tree), replacements, removals)?;
        if root == tree {
            return invalid("Project patch leaves its pinned root unchanged");
        }
        self.pool()
            .put_metadata(&MetadataObject::Commit(crate::format::Commit {
                git_witness: None,
                root,
                parents: vec![parent],
                committer: author.clone(),
                author,
                message,
            }))
    }

    fn check_patch_preimages(
        &self,
        head: ObjectId,
        changes: &Changes,
        selected_only: bool,
        topology: bool,
    ) -> io::Result<()> {
        if topology && selected_only {
            return topology::check_selected(self, head, changes);
        }
        if selected_only {
            return preimages::check(self, head, &changes.edits);
        }
        let files = self.tree_files(Some(head))?;
        validate_preimages(&files, &changes.edits, topology)?;
        if topology {
            let root = crate::history::load_commit(self, head)?.root;
            let mut checked = BTreeSet::new();
            for (path, _, _) in changes.edits.iter().filter(|(_, old, _)| old.is_none()) {
                let actual = crate::restore::tree_entry(self, root, path)?;
                match actual {
                    Some((Mode::Directory, tree)) if changes.trees.get(path) == Some(&tree) => {
                        verify_representable_tree(self, tree, &mut checked)?;
                    }
                    None if !changes.trees.contains_key(path) => {}
                    _ => {
                        return invalid(
                            "structural patch directory differs from its exact preimage",
                        );
                    }
                }
            }
        }
        Ok(())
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
        options: PatchStageOptions,
    ) -> io::Result<StagedPatch> {
        let PatchStageOptions {
            check_only,
            selected_only,
            expected_patch,
            payload_byte_budget: budget,
        } = options;
        let mut reader = native_input(input, budget)?;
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
        self.check_patch_preimages(head, &changes, selected_only, header.topology)?;
        self.verify_patch_preimage_bodies(&changes)?;
        if check_only {
            let (total, checksum) = verify_patch_bodies(&changes, &mut reader, budget)?;
            check_patch_id(expected_patch, checksum)?;
            let check = db.transaction().map_err(sql_error)?;
            validate_destination(&check, &branch, head, generation)?;
            check.commit().map_err(sql_error)?;
            return Ok(StagedPatch {
                patch: receipt(header, &changes, total, checksum),
                destination: head.to_string(),
                staged: false,
            });
        }
        let private = tempfile::Builder::new()
            .prefix(".patch-ready-")
            .tempdir_in(self.pool().root())?;
        let temporary = LoosePool::open(private.path())?;
        let (total, checksum) = read_patch_bodies(&temporary, &changes, &mut reader, budget)?;
        check_patch_id(expected_patch, checksum)?;
        let result = StagedPatch {
            patch: receipt(header, &changes, total, checksum),
            destination: head.to_string(),
            staged: true,
        };
        let mut population = self.pool().record_population();
        for &id in changes.bodies.keys() {
            population.install_private_patch_blob(&temporary, id)?;
        }
        drop(temporary);
        drop(private);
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
    payload_budget: Option<u64>,
) -> io::Result<(u64, blake3::Hash)> {
    let mut raw = BufWriter::new(output);
    let mut total = 0;
    let checksum = {
        let mut writer = HashWriter::new(&mut raw);
        writer.write_all(MAGIC)?;
        writer.write_all(&(header.len() as u32).to_le_bytes())?;
        writer.write_all(header)?;
        bundle::write_records_with_budget(
            repo,
            &changes.bodies,
            &mut writer,
            &mut total,
            payload_budget,
        )?;
        writer.hash.finalize()
    };
    raw.write_all(checksum.as_bytes())?;
    raw.flush()?;
    Ok((total, checksum))
}

type NativePatchInput = HashReader<BufReader<compact::Input>>;

fn wire_limits(budget: Option<u64>) -> io::Result<compact::Limits> {
    match budget {
        Some(bytes) => compact::Limits::with_header_budget(MAX_HEADER, bytes),
        None => Ok(COMPACT_LIMITS),
    }
}

fn native_input(file: std::fs::File, budget: Option<u64>) -> io::Result<NativePatchInput> {
    Ok(HashReader::new(BufReader::new(compact::Input::open(
        file,
        wire_limits(budget)?,
    )?)))
}

fn read_patch_bodies(
    scratch: &LoosePool,
    changes: &Changes,
    reader: &mut NativePatchInput,
    budget: Option<u64>,
) -> io::Result<(u64, blake3::Hash)> {
    let mut total = 0;
    if !changes.bodies.is_empty()
        && bundle::read_private_records_with_budget(
            scratch,
            changes.bodies.len(),
            reader,
            &mut total,
            budget,
        )? != changes.bodies
    {
        return invalid("native patch bodies differ from the exact selected replacement IDs");
    }
    Ok((total, read_footer(reader)?))
}

fn verify_patch_bodies(
    changes: &Changes,
    reader: &mut NativePatchInput,
    budget: Option<u64>,
) -> io::Result<(u64, blake3::Hash)> {
    let mut total = 0;
    if !changes.bodies.is_empty() {
        bundle::verify_blob_records(&changes.bodies, reader, &mut total, budget)?;
    }
    Ok((total, read_footer(reader)?))
}

fn read_footer(reader: &mut NativePatchInput) -> io::Result<blake3::Hash> {
    let mut recorded = [0u8; 32];
    reader.source.read_exact(&mut recorded)?;
    let checksum = reader.hash.finalize();
    if checksum.as_bytes() != &recorded || reader.source.read(&mut [0])? != 0 {
        return invalid("native patch checksum differs or archive has trailing bytes");
    }
    Ok(checksum)
}

fn check_patch_id(expect: Option<ObjectId>, checksum: blake3::Hash) -> io::Result<()> {
    if expect.is_some_and(|id| id.0 != *checksum.as_bytes()) {
        return invalid("patch does not match the independently expected logical ID");
    }
    Ok(())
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

fn verify_representable_tree(
    repo: &Repository,
    root: ObjectId,
    seen: &mut BTreeSet<ObjectId>,
) -> io::Result<()> {
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let crate::format::MetadataObject::Tree(entries) =
            repo.pool().get_metadata(id, Kind::Tree)?
        else {
            return invalid("structural patch route does not contain its expected Tree");
        };
        if entries.is_empty() {
            return invalid(
                "native patch cannot represent an empty directory in a file topology change",
            );
        }
        pending.extend(
            entries
                .into_iter()
                .filter(|entry| entry.mode == Mode::Directory)
                .map(|entry| entry.child),
        );
    }
    Ok(())
}

fn require_removals(edits: &[Edit], path: &RepoPath) -> io::Result<()> {
    let prefix = format!("{}/", path.as_str());
    let first = edits.partition_point(|(candidate, _, _)| candidate.as_str() < prefix.as_str());
    if !edits.get(first).is_some_and(|(candidate, before, after)| {
        candidate.as_str().starts_with(&prefix) && before.is_some() && after.is_none()
    }) {
        return invalid("structural patch collapse requires explicit descendant removals");
    }
    Ok(())
}

fn validate_preimages(current: &Files, edits: &[Edit], topology: bool) -> io::Result<()> {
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
    patch_between(current, &next, topology)?;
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
        topology: header.topology,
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
        // A verified immutable body can survive a cut without an index
        // reference or a private staging directory.
        assert!(
            receiver
                .pool()
                .verify_blob(crate::object::blob_id(b"checked replacement file"))
                .is_ok()
        );
        assert!(
            !std::fs::read_dir(receiver.pool().root())
                .unwrap()
                .flatten()
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".patch-ready-"))
        );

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

#[cfg(test)]
mod wide_budget_tests {
    use super::*;
    use crate::format::Identity;
    use tempfile::tempdir;

    #[test]
    fn private_patch_blob_uses_one_record_and_never_replaces_an_existing_name() {
        let root = tempdir().unwrap();
        let target = LoosePool::open(root.path()).unwrap();
        let directory = tempfile::tempdir_in(root.path()).unwrap();
        let private = LoosePool::open(directory.path()).unwrap();
        let bytes = b"owned independently verified temporary Blob";
        let id = private.put_blob(&bytes[..], bytes.len() as u64).unwrap();
        target
            .record_population()
            .install_private_patch_blob(&private, id)
            .unwrap();
        target.verify_blob(id).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let hex = id.to_string();
            let relative = Path::new("objects").join(&hex[..2]).join(&hex[2..]);
            let before = std::fs::metadata(directory.path().join(&relative)).unwrap();
            let installed = std::fs::metadata(root.path().join(relative)).unwrap();
            assert_eq!(
                (before.dev(), before.ino()),
                (installed.dev(), installed.ino())
            );
            assert_eq!(installed.nlink(), 2);
        }
        let mut saved = Vec::new();
        target.copy_blob(id, &mut saved).unwrap();
        assert_eq!(saved, bytes);
        target
            .record_population()
            .install_private_patch_blob(&private, id)
            .unwrap();
        drop(private);
        drop(directory);
        assert!(target.verify_blob(id).is_ok());
    }

    #[test]
    #[ignore = "streams more than 2 GiB of verified patch payload"]
    fn streams_a_real_compact_patch_past_the_default_limit_without_scratch_objects() {
        let root = tempdir().unwrap();
        let work = root.path().join("repo");
        std::fs::create_dir(&work).unwrap();
        let repo = Repository::initialize(&work).unwrap();
        std::fs::write(work.join("file"), b"small independent retained file").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 2026,
            offset_minutes: 0,
        };
        let base = repo
            .commit_staged(&"main".parse().unwrap(), who, b"base".to_vec())
            .unwrap();
        let block = vec![0x44u8; 1 << 20];
        let len = bundle::MAX_BYTES + block.len() as u64;
        let mut blob_hasher = crate::object::blob_hasher(len);
        for _ in 0..(len / block.len() as u64) {
            blob_hasher.update(&block);
        }
        let id = ObjectId(*blob_hasher.finalize().as_bytes());
        let header = Header {
            from: base.to_string(),
            to: crate::object::blob_id(b"test immutable target identity").to_string(),
            topology: false,
            tree_preimages: vec![],
            rows: vec![Row {
                path: "huge".into(),
                before: None,
                after: Some(NodeRecord::new((Mode::File, id))),
            }],
        };
        let bytes = serde_json::to_vec(&header).unwrap();
        let path = root.path().join("wide.rvp");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut compressed = compact::start(&mut file).unwrap();
        let checksum = {
            let mut logical = HashWriter::new(&mut compressed);
            logical.write_all(MAGIC).unwrap();
            logical
                .write_all(&(bytes.len() as u32).to_le_bytes())
                .unwrap();
            logical.write_all(&bytes).unwrap();
            logical.write_all(&id.0).unwrap();
            logical.write_all(&[Kind::Blob as u8]).unwrap();
            logical.write_all(&len.to_le_bytes()).unwrap();
            for _ in 0..(len / block.len() as u64) {
                logical.write_all(&block).unwrap();
            }
            logical.hash.finalize()
        };
        compressed.write_all(checksum.as_bytes()).unwrap();
        compressed.finish().unwrap();
        drop(file);
        assert!(
            repo.stage_patch(&path, &Revision::Commit(base), true)
                .unwrap_err()
                .to_string()
                .contains("2 GiB")
        );
        assert!(
            repo.stage_patch_with_options(
                &path,
                &Revision::Commit(base),
                PatchStageOptions {
                    check_only: true,
                    payload_byte_budget: Some(len - 1),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .to_string()
            .contains("decoded byte budget")
        );
        let check = repo
            .stage_patch_with_options(
                &path,
                &Revision::Commit(base),
                PatchStageOptions {
                    check_only: true,
                    selected_only: true,
                    expected_patch: Some(ObjectId(*checksum.as_bytes())),
                    payload_byte_budget: Some(len),
                },
            )
            .unwrap();
        assert_eq!(check.patch.payload_bytes, len);
        assert_eq!(check.patch.id, checksum.to_hex().to_string());
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(repo.pool().verify_blob(id).is_err());
        let applied = repo
            .stage_patch_with_options(
                &path,
                &Revision::Commit(base),
                PatchStageOptions {
                    check_only: false,
                    selected_only: true,
                    expected_patch: Some(ObjectId(*checksum.as_bytes())),
                    payload_byte_budget: Some(len),
                },
            )
            .unwrap();
        assert!(applied.staged);
        assert_eq!(repo.staged_entries().unwrap()[0].id, id);
        assert!(repo.pool().verify_blob(id).is_ok());
        assert!(!work.join("huge").exists());
        assert!(
            !std::fs::read_dir(repo.pool().root())
                .unwrap()
                .flatten()
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".patch-ready-"))
        );
        eprintln!(
            "stream-checked {len} exact payload bytes from {} stored bytes without staging, then applied with one receiving pool record",
            std::fs::metadata(path).unwrap().len()
        );
    }
}
