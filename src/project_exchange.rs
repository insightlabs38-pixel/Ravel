//! Portable exchange of published Project refs and their exact ancestor closure.
//! No workstation paths, runtime runs, or uncommitted bytes enter the archive.
use crate::{
    bundle::{self, HashReader, HashWriter},
    format::Kind,
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    project::{METADATA, ManifestVersion, Project},
    project_manifest::{Component, Manifest},
    refs::BranchName,
    repository::Repository,
    snapshot_identity::{Pin, Snapshot},
    snapshots::{MAX_EXCHANGE_REFS, SnapshotSelector, bound_repository},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::Path,
};
use uuid::Uuid;

pub mod delta;
pub mod family_frames;
mod fetch;
mod offline_paths;
#[cfg(feature = "s3")]
pub(crate) use fetch::ProjectReceivePlan;
pub(crate) use fetch::fetch_filesystem_project;
pub use fetch::{ProjectFetchProvider, ProjectFetchReceipt};
pub use offline_paths::{
    ArchivePathSelection, ArchiveWorkspacePathExport, ArchiveWorkspaceSelection,
    ProjectArchivePathExport, export_archive_paths, export_archive_workspace_paths,
};

const MAGIC: &[u8] = b"RAVEL-PROJECT-BUNDLE\x01";
const REF_MAGIC: &[u8] = b"RAVEL-PROJECT-BUNDLE\x02";
pub(crate) const MAX_HEADER: usize = 16 << 20;
// Every canonical row contains three fixed-width IDs. A pin contains two
// UUIDs and two IDs. Accounting excludes parent and escaping overhead, which
// the final canonical header check handles exactly. Leave one delimiter-free
// slot of slack per array so the lower bound never rejects a fitting header.
const SNAPSHOT_ROW_BYTES: usize = 238;
const PIN_ROW_BYTES: usize = 254;
pub(crate) fn admit_snapshot_rows(
    snapshots: usize,
    pins: usize,
    manifest_bytes: usize,
) -> io::Result<()> {
    let floor = snapshots
        .checked_mul(SNAPSHOT_ROW_BYTES)
        .and_then(|n| n.checked_add(pins.checked_mul(PIN_ROW_BYTES)?))
        .and_then(|n| n.checked_add(manifest_bytes))
        .filter(|&n| n <= MAX_HEADER);
    if floor.is_none() {
        return Err(invalid(
            "Project exchange history exceeds its header byte budget",
        ));
    }
    Ok(())
}
pub(crate) const MAX_OBJECTS: usize = 1_000_000;
const MAX_REPOSITORIES: usize = 1024;
pub(super) const MAX_WIRE: u64 =
    bundle::MAX_BYTES + (MAX_HEADER + MAX_OBJECTS * 41 + MAX_REPOSITORIES * 20 + 64) as u64;
const COMPACT_LIMITS: bundle::compact::Limits = bundle::compact::Limits::with_native(MAX_WIRE);

fn archive_wire_limit(budget: Option<u64>) -> io::Result<u64> {
    budget
        .unwrap_or(bundle::MAX_BYTES)
        .checked_add(MAX_WIRE - bundle::MAX_BYTES)
        .ok_or_else(|| invalid("Project decoded archive budget overflows its wire limit"))
}

fn archive_compact_limits(budget: Option<u64>) -> io::Result<bundle::compact::Limits> {
    if budget.is_none() {
        return Ok(COMPACT_LIMITS);
    }
    bundle::compact::Limits::with_wire_budget(archive_wire_limit(budget)?)
}

#[derive(Clone, Copy, Default)]
pub struct ProjectArchiveBudget {
    pub payload_bytes: Option<u64>,
    pub objects: Option<usize>,
}

impl From<Option<u64>> for ProjectArchiveBudget {
    fn from(payload_bytes: Option<u64>) -> Self {
        Self {
            payload_bytes,
            objects: None,
        }
    }
}

impl ProjectArchiveBudget {
    fn objects(self) -> io::Result<usize> {
        let objects = crate::verify::graph_budget(self.objects)?;
        u32::try_from(objects)
            .map_err(|_| invalid("Project archive object budget exceeds the wire count"))?;
        Ok(objects)
    }

    fn compact_limits(self, objects: usize) -> io::Result<bundle::compact::Limits> {
        if objects == MAX_OBJECTS {
            return archive_compact_limits(self.payload_bytes);
        }
        bundle::compact::Limits::with_wire_budget(self.wire_limit(objects)?)
    }

    fn wire_limit(self, objects: usize) -> io::Result<u64> {
        if objects == MAX_OBJECTS {
            return archive_wire_limit(self.payload_bytes);
        }
        let wire_overhead = (MAX_HEADER + MAX_REPOSITORIES * 20 + 64) as u64 + objects as u64 * 41;
        self.payload_bytes
            .unwrap_or(bundle::MAX_BYTES)
            .checked_add(wire_overhead)
            .ok_or_else(|| invalid("Project decoded archive budget overflows its wire limit"))
    }
}

#[derive(Debug, Serialize)]
pub struct PackedArchiveRepository {
    pub repository: Uuid,
    pub packs: Vec<crate::pool::PackAttachment>,
    pub minimum_repository_schema: u32,
}

#[derive(Debug, Serialize)]
pub struct ProjectExchangeReceipt {
    pub project: Uuid,
    pub snapshot: String,
    pub snapshots: usize,
    pub repositories: usize,
    pub objects: usize,
    pub object_bytes: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packed_repositories: Vec<PackedArchiveRepository>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_ref: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_transfer: Option<ProjectObjectTransfer>,
}

#[derive(Debug, Default, Serialize)]
pub struct ProjectObjectTransfer {
    pub copied_records: usize,
    pub copied_bytes: u64,
    pub verified_reused_records: usize,
    pub verified_reused_bytes: u64,
    #[serde(skip_serializing_if = "zero_usize")]
    pub provider_head_reuses: usize,
    #[serde(skip_serializing_if = "zero_u64")]
    pub provider_object_read_bytes: u64,
}

fn zero_u64(n: &u64) -> bool {
    *n == 0
}
fn zero_usize(n: &usize) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    project: Uuid,
    manifests: BTreeMap<String, String>,
    snapshots: Vec<SnapshotRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refs: Option<RefTable>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefTable {
    primary: String,
    heads: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotRow {
    id: String,
    content: String,
    manifest: String,
    pins: Vec<PinRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinRow {
    component: Uuid,
    repository: Uuid,
    commit: String,
    tree: String,
}

struct NativeGroup {
    component: Uuid,
    trees: BTreeMap<ObjectId, ObjectId>,
}
impl NativeGroup {
    fn verify(&self, repo: &Repository) -> io::Result<()> {
        for (&commit, &tree) in &self.trees {
            if load_commit(repo, commit)?.root != tree {
                return Err(invalid("Project bundle pin/tree disagreement"));
            }
        }
        Ok(())
    }
    fn closure(&self, repo: &Repository) -> io::Result<BTreeMap<ObjectId, crate::format::Kind>> {
        bundle::closure_many(repo, &self.trees.keys().copied().collect::<Vec<_>>())
    }
    fn archive_closure(
        &self,
        repo: &Repository,
        limit: usize,
        emission: bool,
    ) -> io::Result<BTreeMap<ObjectId, Kind>> {
        let mut records = BTreeMap::new();
        crate::verify::walk_with_blob_check_and_budget(
            repo,
            self.trees.keys().map(|&id| (Kind::Commit, id)).collect(),
            limit,
            |kind, id| {
                if records.insert(id, kind).is_some_and(|prior| prior != kind) {
                    return Err(invalid("Project archive has inconsistent object kinds"));
                }
                Ok(())
            },
            |id| {
                if emission {
                    // The provisional writer verifies all emitted Blob bodies.
                    Ok(())
                } else {
                    repo.pool().blob_envelope(id)
                }
            },
        )?;
        Ok(records)
    }
}

struct Selection {
    project: Uuid,
    manifests: BTreeMap<ObjectId, ManifestVersion>,
    snapshots: Vec<Snapshot>,
    refs: Option<NamedRefs>,
}
struct NamedRefs {
    primary: BranchName,
    heads: Vec<(BranchName, ObjectId)>,
}

#[cfg(feature = "s3")]
pub(crate) struct RemoteBankPlan {
    pub(crate) header: Vec<u8>,
    pub(crate) groups: Vec<RemoteBankGroup>,
    pub(crate) receipt: ProjectExchangeReceipt,
}

#[cfg(feature = "s3")]
pub(crate) struct RemoteBankGroup {
    pub(crate) source: Repository,
    pub(crate) records: BTreeMap<ObjectId, Kind>,
}

impl Project {
    pub fn write_snapshot_bundle(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_snapshot_bundle_with_budget(snapshot, into, false, None)
    }

    pub fn write_snapshot_bundle_compact(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_snapshot_bundle_with_budget(snapshot, into, true, None)
    }

    pub fn write_snapshot_bundle_with_budget(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
        compact: bool,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_snapshot_bundle_with_admission(snapshot, into, compact, byte_budget.into())
    }

    pub fn write_snapshot_bundle_with_admission(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
        compact: bool,
        admission: ProjectArchiveBudget,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.with_snapshot_archive(snapshot, |input, bindings| {
            write_bundle(input, bindings, into, compact, admission)
        })
    }

    pub fn write_snapshot_backup_automatically(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
        admission: ProjectArchiveBudget,
    ) -> io::Result<family_frames::AutomaticProjectBackup> {
        self.with_snapshot_archive(snapshot, |input, bindings| {
            family_frames::write_automatic(input, bindings, into, admission)
        })
    }

    fn with_snapshot_archive<T>(
        &self,
        snapshot: &SnapshotSelector,
        write: impl FnOnce(&Selection, &ArchiveBindings) -> io::Result<T>,
    ) -> io::Result<T> {
        let (snapshots, manifests, bindings) = self.exchange_selection(snapshot)?;
        let input = Selection {
            project: self.info().id,
            manifests,
            snapshots,
            refs: None,
        };
        write(&input, &bindings)
    }

    #[cfg(feature = "s3")]
    pub(crate) fn plan_remote_object_bank(
        &self,
        snapshot: ObjectId,
        expected: Option<ObjectId>,
    ) -> io::Result<RemoteBankPlan> {
        let (snapshots, manifests, bindings) =
            self.exchange_selection(&SnapshotSelector::Id(snapshot))?;
        if expected.is_some_and(|base| !snapshots.iter().any(|candidate| candidate.id == base)) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "S3 Project publish requires exact fast-forward Snapshot ancestry",
            ));
        }
        let selection = Selection {
            project: self.info().id,
            snapshots,
            manifests,
            refs: None,
        };
        let header = serde_json::to_vec(&selection.header()?).map_err(io::Error::other)?;
        if header.len() > MAX_HEADER {
            return Err(invalid("Project bank header exceeds byte limit"));
        }
        let roots = selection.roots()?;
        let mut count = 0;
        let mut groups = Vec::with_capacity(roots.len());
        for (repository, group) in roots {
            let source = bound_repository(&bindings, group.component, repository)?;
            group.verify(&source)?;
            let roots = group.trees.keys().copied().collect::<Vec<_>>();
            let records = bundle::closure_for_full_emission(&source, &roots)?;
            count = budget(count, records.len())?;
            groups.push(RemoteBankGroup { source, records });
        }
        let receipt = selection.receipt(groups.len(), count, 0)?;
        Ok(RemoteBankPlan {
            header,
            groups,
            receipt,
        })
    }

    pub(crate) fn populate_remote_object_bank(
        &self,
        snapshot: ObjectId,
        bank: &crate::pool::LoosePool,
        byte_budget: Option<u64>,
    ) -> io::Result<(Vec<u8>, ProjectExchangeReceipt)> {
        let (snapshots, manifests, bindings) =
            self.exchange_selection(&SnapshotSelector::Id(snapshot))?;
        let selection = Selection {
            project: self.info().id,
            snapshots,
            manifests,
            refs: None,
        };
        let encoded = serde_json::to_vec(&selection.header()?).map_err(io::Error::other)?;
        if encoded.len() > MAX_HEADER {
            return Err(invalid("Project bank header exceeds byte limit"));
        }
        let groups = selection.roots()?;
        let mut transfer = ProjectObjectTransfer::default();
        let mut known = BTreeMap::new();
        let mut bytes = 0;
        let mut objects = 0;
        let mut population = bank.record_population();
        for (&repository, group) in &groups {
            let source = bound_repository(&bindings, group.component, repository)?;
            group.verify(&source)?;
            let roots = group.trees.keys().copied().collect::<Vec<_>>();
            let records = bundle::closure_for_full_emission(&source, &roots)?;
            objects = budget(objects, records.len())?;
            for (id, kind) in records {
                let length = match known.entry(id) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let prior = bank.contains_record(id)?;
                        let length = if prior {
                            if kind == Kind::Blob {
                                let mut projected = bytes;
                                charge_local_bank_bytes(
                                    &mut projected,
                                    bank.blob_length(id)?,
                                    byte_budget,
                                )?;
                            }
                            verified_bank_length(bank, id, kind)?
                        } else {
                            copy_bank_record(
                                source.pool(),
                                &mut population,
                                id,
                                kind,
                                &mut transfer.copied_bytes,
                                bytes,
                                byte_budget,
                            )?
                        };
                        if prior {
                            transfer.verified_reused_records += 1;
                            charge_local_bank_bytes(
                                &mut transfer.verified_reused_bytes,
                                length,
                                byte_budget,
                            )?;
                        } else {
                            transfer.copied_records += 1;
                        }
                        entry.insert((kind, length, prior));
                        length
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        let &(actual, size, _) = entry.get();
                        if kind != actual {
                            return Err(invalid("inconsistent Project bank object kind"));
                        }
                        size
                    }
                };
                charge_local_bank_bytes(&mut bytes, length, byte_budget)?;
            }
        }
        bank.flush_verified_shards(
            known
                .iter()
                .filter_map(|(&id, &(_, _, reused))| reused.then_some(id)),
        )?;
        let mut receipt = selection.receipt(groups.len(), objects, bytes)?;
        receipt.object_transfer = Some(transfer);
        Ok((encoded, receipt))
    }

    pub fn write_ref_bundle(
        &self,
        primary: &BranchName,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_ref_bundle_with_budget(primary, into, false, None)
    }

    pub fn write_ref_bundle_compact(
        &self,
        primary: &BranchName,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_ref_bundle_with_budget(primary, into, true, None)
    }

    pub fn write_ref_bundle_with_budget(
        &self,
        primary: &BranchName,
        into: &Path,
        compact: bool,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_selected_ref_bundle(primary, &[], into, compact, byte_budget)
    }

    /// Capture explicit ref names and their exact closure in one database
    /// view. An empty selection keeps the existing all-ref backup policy.
    pub fn write_selected_ref_bundle(
        &self,
        primary: &BranchName,
        refs: &[BranchName],
        into: &Path,
        compact: bool,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.write_selected_ref_bundle_with_admission(
            primary,
            refs,
            into,
            compact,
            byte_budget.into(),
        )
    }

    pub fn write_selected_ref_bundle_with_admission(
        &self,
        primary: &BranchName,
        refs: &[BranchName],
        into: &Path,
        compact: bool,
        admission: ProjectArchiveBudget,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.with_archive_refs(primary, refs, |input, bindings| {
            write_bundle(input, bindings, into, compact, admission)
        })
    }

    pub fn write_ref_backup_automatically(
        &self,
        primary: &BranchName,
        refs: &[BranchName],
        into: &Path,
        admission: ProjectArchiveBudget,
    ) -> io::Result<family_frames::AutomaticProjectBackup> {
        self.with_archive_refs(primary, refs, |input, bindings| {
            family_frames::write_automatic(input, bindings, into, admission)
        })
    }

    /// Produce an increment directly from the exact published named refs.
    /// A full target archive is never staged.
    pub fn write_ref_delta(
        &self,
        primary: &BranchName,
        base: &Path,
        into: &Path,
    ) -> io::Result<delta::DeltaReceipt> {
        self.write_ref_delta_with_budgets(primary, base, into, delta::DeltaBudgets::default())
    }

    pub fn write_ref_delta_with_budgets(
        &self,
        primary: &BranchName,
        base: &Path,
        into: &Path,
        admission: delta::DeltaBudgets,
    ) -> io::Result<delta::DeltaReceipt> {
        self.write_selected_ref_delta(primary, &[], base, into, admission)
    }

    /// Increment from an exact base to a selected current ref closure.
    pub fn write_selected_ref_delta(
        &self,
        primary: &BranchName,
        refs: &[BranchName],
        base: &Path,
        into: &Path,
        admission: delta::DeltaBudgets,
    ) -> io::Result<delta::DeltaReceipt> {
        self.with_archive_refs(primary, refs, |input, bindings| {
            delta::create_live(input, bindings, base, into, admission)
        })
    }

    fn with_archive_refs<T>(
        &self,
        primary: &BranchName,
        refs: &[BranchName],
        write: impl FnOnce(&Selection, &ArchiveBindings) -> io::Result<T>,
    ) -> io::Result<T> {
        if !refs.is_empty() && !refs.contains(primary) {
            return Err(invalid("primary Project ref must be explicitly selected"));
        }
        let (heads, (snapshots, manifests, bindings)) = self.exchange_named_refs(refs)?;
        let input = Selection {
            project: self.info().id,
            manifests,
            snapshots,
            refs: Some(NamedRefs {
                primary: primary.clone(),
                heads,
            }),
        };
        input.head()?;
        write(&input, &bindings)
    }
}

type ArchiveBindings = BTreeMap<Uuid, (Uuid, std::path::PathBuf)>;

trait ArchiveOutput {
    fn literal(&mut self, pieces: &[&[u8]]) -> io::Result<()>;
    fn records(
        &mut self,
        repository: Uuid,
        repo: &Repository,
        members: &BTreeMap<ObjectId, Kind>,
        bytes: &mut u64,
    ) -> io::Result<()>;
}

struct FullArchiveWriter<W> {
    writer: HashWriter<W>,
    byte_budget: Option<u64>,
}

impl<W: Write> ArchiveOutput for FullArchiveWriter<W> {
    fn literal(&mut self, pieces: &[&[u8]]) -> io::Result<()> {
        for bytes in pieces {
            self.writer.write_all(bytes)?;
        }
        Ok(())
    }

    fn records(
        &mut self,
        _repository: Uuid,
        repo: &Repository,
        members: &BTreeMap<ObjectId, Kind>,
        bytes: &mut u64,
    ) -> io::Result<()> {
        bundle::write_records_with_budget(repo, members, &mut self.writer, bytes, self.byte_budget)
    }
}

fn write_selection(
    input: &Selection,
    bindings: &ArchiveBindings,
    out: &mut impl ArchiveOutput,
    object_limit: usize,
) -> io::Result<ProjectExchangeReceipt> {
    let repos = input.roots()?;
    let encoded = serde_json::to_vec(&input.header()?).map_err(io::Error::other)?;
    if encoded.len() > MAX_HEADER {
        return Err(invalid("Project exchange manifest exceeds its byte limit"));
    }
    out.literal(&[
        if input.refs.is_some() {
            REF_MAGIC
        } else {
            MAGIC
        },
        &(encoded.len() as u32).to_le_bytes(),
        &encoded,
    ])?;
    let mut bytes = 0;
    let mut objects = 0;
    for (repository, group) in &repos {
        let repo = bound_repository(bindings, group.component, *repository)?;
        group.verify(&repo)?;
        let members = group.archive_closure(&repo, object_limit, true)?;
        objects = admit_objects(objects, members.len(), object_limit)?;
        out.literal(&[repository.as_bytes(), &(members.len() as u32).to_le_bytes()])?;
        out.records(*repository, &repo, &members, &mut bytes)?;
    }
    input.receipt(repos.len(), objects, bytes)
}

fn write_bundle(
    input: &Selection,
    bindings: &ArchiveBindings,
    into: &Path,
    compact: bool,
    admission: ProjectArchiveBudget,
) -> io::Result<ProjectExchangeReceipt> {
    let object_limit = admission.objects()?;
    let limits = compact
        .then(|| admission.compact_limits(object_limit))
        .transpose()?;
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    let receipt = if let Some(limits) = limits {
        let mut encoded = bundle::compact::start(staging.as_file_mut())?;
        let receipt = write_archive_body(
            input,
            bindings,
            &mut encoded,
            admission.payload_bytes,
            object_limit,
        )?;
        encoded.finish()?;
        bundle::compact::check_stored(staging.as_file(), limits)?;
        receipt
    } else {
        write_archive_body(
            input,
            bindings,
            staging.as_file_mut(),
            admission.payload_bytes,
            object_limit,
        )?
    };
    staging.as_file().sync_all()?;
    staging.persist_noclobber(into).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(receipt)
}

fn write_archive_body(
    selection: &Selection,
    bindings: &ArchiveBindings,
    sink: &mut impl Write,
    byte_budget: Option<u64>,
    object_limit: usize,
) -> io::Result<ProjectExchangeReceipt> {
    let (receipt, hash) = {
        let mut out = FullArchiveWriter {
            writer: HashWriter::new(&mut *sink),
            byte_budget,
        };
        let receipt = write_selection(selection, bindings, &mut out, object_limit)?;
        (receipt, out.writer.hash.finalize())
    };
    sink.write_all(hash.as_bytes())?;
    Ok(receipt)
}

pub fn restore_snapshot_bundle(
    input: &Path,
    into: &Path,
    reference: &BranchName,
) -> io::Result<ProjectExchangeReceipt> {
    restore_snapshot_bundle_with_budget(input, into, reference, None)
}

pub fn restore_snapshot_bundle_with_budget(
    input: &Path,
    into: &Path,
    reference: &BranchName,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with(input, into, Some(reference), None, byte_budget, || {})
}

pub fn restore_ref_bundle(input: &Path, into: &Path) -> io::Result<ProjectExchangeReceipt> {
    restore_ref_bundle_with_budget(input, into, None)
}

pub fn restore_ref_bundle_with_budget(
    input: &Path,
    into: &Path,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with(input, into, None, None, byte_budget, || {})
}

/// Restore existing full Project archive bytes directly into independent
/// per-repository Blob packs. No loose Blob staging and no remote reads.
pub fn restore_packed_archive(
    input: &Path,
    into: &Path,
    reference: Option<&BranchName>,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    restore_archive_with_admission(input, into, reference, true, byte_budget.into())
}

pub fn restore_archive_with_admission(
    input: &Path,
    into: &Path,
    reference: Option<&BranchName>,
    packed: bool,
    admission: ProjectArchiveBudget,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with_layout(
        input,
        into,
        reference,
        None,
        FullArchiveRestore {
            byte_budget: admission.payload_bytes,
            object_limit: admission.objects()?,
            packed,
        },
        || {},
    )
}

/// Restore published refs from an exact base and increment without writing
/// a reconstructed archive. The Project is not ready until both verify.
pub fn restore_ref_delta(
    base: &Path,
    increment: &Path,
    into: &Path,
) -> io::Result<ProjectExchangeReceipt> {
    restore_ref_delta_with_budgets(base, increment, into, delta::DeltaBudgets::default())
}

pub fn restore_ref_delta_with_budgets(
    base: &Path,
    increment: &Path,
    into: &Path,
    admission: delta::DeltaBudgets,
) -> io::Result<ProjectExchangeReceipt> {
    restore_delta_with(base, increment, into, admission, || {})
}

pub fn restore_ref_delta_with_packing(
    base: &Path,
    increment: &Path,
    into: &Path,
    admission: delta::DeltaBudgets,
    packed: bool,
) -> io::Result<ProjectExchangeReceipt> {
    restore_delta_with_layout(base, increment, into, admission, packed, || {})
}

fn restore_delta_with(
    base: &Path,
    increment: &Path,
    into: &Path,
    admission: delta::DeltaBudgets,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    restore_delta_with_layout(base, increment, into, admission, false, before_ready)
}

fn restore_delta_with_layout(
    base: &Path,
    increment: &Path,
    into: &Path,
    admission: delta::DeltaBudgets,
    packed: bool,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    let scratch = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let source = delta::Reconstructed::open(base, increment, scratch, admission)?;
    let project = source.project();
    restore_from(
        BufReader::new(source),
        into,
        None,
        FullArchiveRestore {
            byte_budget: admission.target,
            object_limit: admission.target_archive().objects()?,
            packed,
        },
        |actual, _| {
            if actual != project {
                return Err(invalid("Project increment does not match its base Project"));
            }
            Ok(())
        },
        |_, _| Ok(()),
        before_ready,
    )
}

#[cfg(feature = "s3")]
pub(crate) fn restore_bound_snapshot(
    input: &Path,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with(
        input,
        into,
        Some(reference),
        Some((project, snapshot)),
        None,
        || {},
    )
}

fn verified_bank_length(
    pool: &crate::pool::LoosePool,
    id: ObjectId,
    kind: Kind,
) -> io::Result<u64> {
    if kind == Kind::Blob {
        pool.verified_blob_length(id)
    } else {
        let object = pool.get_metadata(id, kind)?;
        Ok(object.canonical().map_err(io::Error::other)?.len() as u64)
    }
}

pub(crate) fn charge_local_bank_bytes(
    total: &mut u64,
    bytes: u64,
    budget: Option<u64>,
) -> io::Result<()> {
    let Some(limit) = budget else {
        return bundle::add_budget(total, bytes);
    };
    let after = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("Project bank decoded byte count overflow"))?;
    if after > limit {
        return Err(invalid("Project bank exceeds the decoded byte budget"));
    }
    *total = after;
    Ok(())
}

fn copy_bank_record(
    source: &crate::pool::LoosePool,
    target: &mut crate::pool::RecordPopulation<'_>,
    id: ObjectId,
    kind: Kind,
    total: &mut u64,
    mut logical: u64,
    byte_budget: Option<u64>,
) -> io::Result<u64> {
    if kind == Kind::Blob {
        let mut length = 0;
        target.copy_exact_blob(source, id, |size| {
            length = size;
            charge_local_bank_bytes(&mut logical, size, byte_budget)?;
            charge_local_bank_bytes(total, size, byte_budget)
        })?;
        Ok(length)
    } else {
        let object = source.get_metadata(id, kind)?;
        let size = object.canonical().map_err(io::Error::other)?.len() as u64;
        if size > bundle::MAX_METADATA {
            return Err(invalid("Project bank metadata exceeds decoded limit"));
        }
        charge_local_bank_bytes(&mut logical, size, byte_budget)?;
        charge_local_bank_bytes(total, size, byte_budget)?;
        target.put_metadata(&object, id)?;
        Ok(size)
    }
}

pub(crate) fn restore_bound_project_bank(
    data: &[u8],
    bank: &crate::pool::LoosePool,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    if byte_budget.is_none() {
        return restore_project_bank_checked(data, bank, into, reference, project, snapshot, None);
    }
    let selection = checked_bank_header(data, project, snapshot)?;
    let groups = selection.roots()?;
    restore_project_groups(
        selection,
        groups,
        BTreeMap::new(),
        bank,
        into,
        reference,
        |_, pool, records, count| {
            pool.populate_provisional(|population| {
                bundle::copy_local_records(bank, population, records.iter(), |n| {
                    charge_local_bank_bytes(count, n, byte_budget)
                })
            })
        },
    )
}

fn checked_bank_header(data: &[u8], project: Uuid, snapshot: ObjectId) -> io::Result<Selection> {
    if data.is_empty() || data.len() > MAX_HEADER {
        return Err(invalid("invalid Project bank header length"));
    }
    let selection = Selection::parse(
        serde_json::from_slice(data).map_err(io::Error::other)?,
        false,
    )?;
    crate::io::require_canonical_json(
        &selection.header()?,
        data,
        "Project bank header is not canonical",
    )?;
    let head = selection.head()?.id;
    if (selection.project, head) != (project, snapshot) {
        return Err(invalid(
            "Project bank header does not match the requested Snapshot",
        ));
    }
    Ok(selection)
}

#[cfg(feature = "s3")]
pub(crate) fn verify_project_bank_header(
    data: &[u8],
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<()> {
    checked_bank_header(data, project, snapshot).map(|_| ())
}

pub(crate) fn require_remote_project_snapshot(
    actual: ObjectId,
    expected: Option<ObjectId>,
) -> io::Result<()> {
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("remote Project ref points to Snapshot {actual}, expected {expected}"),
        ));
    }
    Ok(())
}

/// Metadata verified from a published object-bank head; no component objects are read.
#[derive(Debug, Serialize)]
pub struct RemoteProjectInventory {
    pub scope: &'static str,
    pub project: Uuid,
    pub snapshot: String,
    pub content: String,
    pub manifest: String,
    pub components: Vec<RemoteProjectComponent>,
}

#[derive(Debug, Serialize)]
pub struct RemoteProjectComponent {
    pub component: Uuid,
    pub name: String,
    pub mount: String,
    pub repository: Uuid,
    pub commit: String,
    pub tree: String,
    pub requires: Vec<String>,
}

pub(crate) fn inspect_banked_project(
    header: &[u8],
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<RemoteProjectInventory> {
    let selection = checked_bank_header(header, project, snapshot)?;
    let head = selection.head()?;
    let manifest = selection
        .manifests
        .get(&head.manifest)
        .ok_or_else(|| invalid("Project bank lacks its current manifest"))?;
    let names: BTreeMap<_, _> = manifest
        .manifest
        .components
        .iter()
        .map(|row| (row.id, row.name.as_str()))
        .collect();
    let pins: BTreeMap<_, _> = head.pins.iter().map(|pin| (pin.component, pin)).collect();
    let mut components = manifest
        .manifest
        .components
        .iter()
        .map(|row| {
            let pin = pins
                .get(&row.id)
                .ok_or_else(|| invalid("Project bank component has no pin"))?;
            if pin.repository != row.repository {
                return Err(invalid(
                    "Project bank component repository disagrees with pin",
                ));
            }
            let mut requires = row
                .requires
                .iter()
                .map(|id| {
                    names.get(id).map(|name| (*name).to_owned()).ok_or_else(|| {
                        invalid("Project bank component requires an absent component")
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            requires.sort_unstable();
            Ok(RemoteProjectComponent {
                component: row.id,
                name: row.name.clone(),
                mount: row.mount.clone(),
                repository: row.repository,
                commit: pin.commit.to_string(),
                tree: pin.tree.to_string(),
                requires,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    components.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(RemoteProjectInventory {
        scope: "verified_snapshot_metadata",
        project,
        snapshot: head.id.to_string(),
        content: head.content.to_string(),
        manifest: head.manifest.to_string(),
        components,
    })
}

/// Exact standalone projection of a component at one published Snapshot.
#[derive(Debug, serde::Serialize)]
pub struct ComponentProjection {
    pub project: Uuid,
    pub snapshot: String,
    pub component: Uuid,
    pub name: String,
    pub repository: Uuid,
    pub commit: String,
    pub tree: String,
    pub requires: Vec<String>,
    pub objects: usize,
    pub object_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_storage: Option<bundle::PackedRestoreReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_bytes: Option<usize>,
}

pub(crate) struct SelectedComponent {
    project: Uuid,
    snapshot: ObjectId,
    component: Uuid,
    name: String,
    repository: Uuid,
    commit: ObjectId,
    tree: ObjectId,
    requires: Vec<String>,
}

#[cfg(feature = "s3")]
pub(crate) fn restore_streamed_packed_component(
    selected: SelectedComponent,
    into: &Path,
    fill: impl FnOnce(&Repository, ObjectId) -> io::Result<PackedComponentRecords>,
) -> io::Result<ComponentProjection> {
    let mut packed = None;
    bundle::restore_new(
        into,
        |target| {
            Repository::initialize_bundle_restore(target, Some(selected.repository), |repo| {
                let data = fill(repo, selected.commit)?;
                let schema = bundle::fence_reader_with_layout(repo, data.metadata.as_ref())?;
                if load_commit(repo, selected.commit)?.root != selected.tree
                    || repo.publish_exact_initial_inventory(
                        &"main".parse().map_err(io::Error::other)?,
                        selected.commit,
                        &data.records,
                    )? != crate::refs::RefUpdate::Applied
                {
                    return Err(invalid(
                        "packed remote component differs from its exact Snapshot pin",
                    ));
                }
                bundle::restore_cut("packed-component-before-ready");
                let mut packs = data.blobs.into_iter();
                let pack = packs
                    .next()
                    .ok_or_else(|| invalid("missing packed component Blob pack"))?;
                packed = Some(bundle::PackedRestoreReceipt {
                    bundle: bundle::BundleReceipt {
                        commit: selected.commit.to_string(),
                        source_repository: selected.repository,
                        objects: data.records.len(),
                        base: None,
                        payload_bytes: data.bytes,
                    },
                    pack,
                    additional_packs: packs.collect(),
                    minimum_repository_schema: schema,
                    metadata_pack: data.metadata.as_ref().map(|layout| layout.summary()),
                    metadata_groups: data
                        .metadata
                        .as_ref()
                        .map(|layout| layout.group_count())
                        .filter(|&count| count > 1),
                    reused_blob_pack: false,
                });
                Ok(())
            })?;
            Ok(())
        },
        || bundle::restore_cut("packed-component-before-visible"),
    )?;
    let storage = packed.ok_or_else(|| invalid("missing packed remote component receipt"))?;
    Ok(selected.receipt(
        storage.bundle.objects,
        storage.bundle.payload_bytes,
        Some(storage),
    ))
}

#[cfg(feature = "s3")]
pub(crate) struct PackedComponentRecords {
    pub(crate) records: BTreeMap<ObjectId, Kind>,
    pub(crate) bytes: u64,
    pub(crate) blobs: Vec<crate::pool::PackAttachment>,
    pub(crate) metadata: Option<crate::pool::MetadataGroupLayout>,
}

impl SelectedComponent {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn exact_pin(&self) -> (ObjectId, ObjectId) {
        (self.commit, self.tree)
    }

    pub(crate) fn path_receipt(
        self,
        materialized: crate::materialize::Materialized,
    ) -> ComponentPathExport {
        ComponentPathExport {
            project: self.project,
            snapshot: self.snapshot.to_string(),
            component: self.component,
            name: self.name,
            repository: self.repository,
            materialized,
        }
    }

    pub(crate) fn owner_identity(&self) -> (Uuid, Uuid) {
        (self.component, self.repository)
    }
}

#[derive(Debug, Serialize)]
pub struct ComponentPathExport {
    pub project: Uuid,
    pub snapshot: String,
    pub component: Uuid,
    pub name: String,
    pub repository: Uuid,
    pub materialized: crate::materialize::Materialized,
}

/// Read a bounded literal mounted-path manifest without following a link.
/// Ordering and duplicates are preserved for the exact selection planner.
pub fn read_workspace_path_manifest(
    manifest: &Path,
    path_byte_budget: u64,
) -> io::Result<Vec<RepoPath>> {
    let mut input = crate::io::open_regular_nofollow(manifest)?;
    let before = input.metadata()?;
    if before.len() > path_byte_budget {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path manifest exceeds --paths-byte-budget",
        ));
    }
    let paths = crate::path::read_literal_path_manifest(
        std::io::BufReader::new(&mut input),
        path_byte_budget,
    )?;
    let after = input.metadata()?;
    if (before.len(), before.modified()?) != (after.len(), after.modified()?) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "path manifest changed while it was read",
        ));
    }
    Ok(paths)
}

/// Explicit selected composition for a fresh working export, not a live Project.
pub struct RemoteWorkspaceSelection<'a> {
    pub components: &'a [String],
    pub include_dependencies: bool,
    pub expect_snapshot: Option<ObjectId>,
}

pub(crate) enum BankWorkspaceScope<'a> {
    Components(&'a RemoteWorkspaceSelection<'a>),
    Paths(&'a [RepoPath]),
    PathManifest(&'a [RepoPath]),
}

pub(crate) struct SelectedBankWorkspace {
    project: Uuid,
    snapshot: ObjectId,
    content: ObjectId,
    selected_paths: Vec<String>,
    manifest_selection: Option<WorkspaceManifestSelection>,
    components: Vec<BankWorkspaceMount>,
}

struct BankWorkspaceMount {
    mount: String,
    component: SelectedComponent,
    paths: Option<Vec<RepoPath>>,
}

impl SelectedBankWorkspace {
    pub(crate) fn uses_path_manifest(&self) -> bool {
        self.manifest_selection.is_some()
    }

    pub(crate) fn owners(&self) -> impl Iterator<Item = (Uuid, Uuid)> + '_ {
        self.components
            .iter()
            .map(|entry| entry.component.owner_identity())
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn exact_file_scopes(
        &self,
    ) -> impl Iterator<Item = (&SelectedComponent, Option<&[RepoPath]>)> {
        self.components
            .iter()
            .map(|entry| (&entry.component, entry.paths.as_deref()))
    }

    #[cfg(feature = "s3")]
    pub(crate) fn can_reuse_outputs(&self) -> bool {
        self.manifest_selection.is_some()
            || !self.selected_paths.is_empty()
            || self.components.len() > 1
    }
}

#[derive(Debug, Serialize)]
pub struct RemoteWorkspaceExport {
    pub project: Uuid,
    pub snapshot: String,
    pub source_content: String,
    pub scope: &'static str,
    pub components: Vec<RemoteWorkspaceExportComponent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selected_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_selection: Option<WorkspaceManifestSelection>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceManifestSelection {
    pub paths: usize,
    pub selection: String,
}

/// A plain exact Project workspace export, regardless of source transport.
pub type WorkspaceExport = RemoteWorkspaceExport;

#[derive(Debug, Serialize)]
pub struct RemoteWorkspaceExportComponent {
    pub mount: String,
    #[serde(flatten)]
    pub selection: ComponentPathExport,
}

pub(crate) fn select_banked_workspace(
    header: &[u8],
    project: Uuid,
    snapshot: ObjectId,
    scope: BankWorkspaceScope<'_>,
) -> io::Result<SelectedBankWorkspace> {
    let input = checked_bank_header(header, project, snapshot)?;
    let head = input.head()?;
    let manifest = input
        .manifests
        .get(&head.manifest)
        .ok_or_else(|| invalid("Project bank lacks its current manifest"))?;
    select_snapshot_workspace(head, &manifest.manifest.components, scope)
}

pub(crate) fn select_local_workspace_paths(
    head: &Snapshot,
    manifest: &crate::project::ManifestVersion,
    paths: &[RepoPath],
) -> io::Result<SelectedBankWorkspace> {
    select_local_workspace(head, manifest, BankWorkspaceScope::Paths(paths))
}

pub(crate) fn select_local_workspace_manifest(
    head: &Snapshot,
    manifest: &crate::project::ManifestVersion,
    paths: &[RepoPath],
) -> io::Result<SelectedBankWorkspace> {
    select_local_workspace(head, manifest, BankWorkspaceScope::PathManifest(paths))
}

fn select_local_workspace(
    head: &Snapshot,
    manifest: &crate::project::ManifestVersion,
    scope: BankWorkspaceScope<'_>,
) -> io::Result<SelectedBankWorkspace> {
    if head.manifest != manifest.id || head.project != manifest.manifest.id {
        return Err(invalid(
            "workspace manifest disagrees with its exact Snapshot",
        ));
    }
    select_snapshot_workspace(head, &manifest.manifest.components, scope)
}

fn select_snapshot_workspace(
    head: &Snapshot,
    rows: &[Component],
    scope: BankWorkspaceScope<'_>,
) -> io::Result<SelectedBankWorkspace> {
    let project = head.project;
    let snapshot = head.id;
    let pins: BTreeMap<_, _> = head.pins.iter().map(|pin| (pin.component, pin)).collect();
    let mut selected_paths = Vec::new();
    let mut manifest_selection = None;
    let pending = match scope {
        BankWorkspaceScope::Components(request) => select_workspace_components(rows, request)?
            .into_iter()
            .map(|row| (row, None))
            .collect(),
        BankWorkspaceScope::Paths(paths) => {
            select_workspace_paths(rows, paths, 1024, &mut selected_paths)?
        }
        BankWorkspaceScope::PathManifest(paths) => {
            let chosen = select_workspace_paths(
                rows,
                paths,
                crate::materialize::MAX_ENTRIES,
                &mut selected_paths,
            )?;
            let mut hash = blake3::Hasher::new();
            hash.update(b"RAVEL\0PROJECT-PATH-SELECTION\0v1\0");
            for path in &selected_paths {
                hash.update(&(path.len() as u32).to_le_bytes());
                hash.update(path.as_bytes());
            }
            manifest_selection = Some(WorkspaceManifestSelection {
                paths: selected_paths.len(),
                selection: hash.finalize().to_hex().to_string(),
            });
            selected_paths.clear();
            chosen
        }
    };
    let mut components = pending
        .into_iter()
        .map(|(row, paths)| {
            let pin = pins
                .get(&row.id)
                .ok_or_else(|| invalid("Project bank workspace component has no pin"))?;
            if pin.repository != row.repository {
                return Err(invalid(
                    "Project bank workspace repository disagrees with pin",
                ));
            }
            Ok(BankWorkspaceMount {
                mount: row.mount.clone(),
                component: SelectedComponent {
                    project,
                    snapshot,
                    component: row.id,
                    name: row.name.clone(),
                    repository: row.repository,
                    commit: pin.commit,
                    tree: pin.tree,
                    requires: Vec::new(),
                },
                paths,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    components.sort_unstable_by(|a, b| a.mount.cmp(&b.mount));
    Ok(SelectedBankWorkspace {
        project,
        snapshot,
        content: head.content,
        selected_paths,
        manifest_selection,
        components,
    })
}

fn select_workspace_components<'a>(
    rows: &'a [Component],
    request: &RemoteWorkspaceSelection<'_>,
) -> io::Result<Vec<&'a Component>> {
    if !(1..=1024).contains(&request.components.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "select 1–1024 Project components",
        ));
    }
    let by_name: BTreeMap<_, _> = rows.iter().map(|row| (row.name.as_str(), row)).collect();
    let by_id: BTreeMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
    let mut chosen = BTreeSet::new();
    let mut pending = Vec::new();
    for name in request.components {
        let named = by_name.get(name.as_str()).copied();
        let identified = name
            .parse::<Uuid>()
            .ok()
            .and_then(|id| by_id.get(&id).copied());
        if named
            .zip(identified)
            .is_some_and(|(name, id)| name.id != id.id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "component name is ambiguous with another component ID",
            ));
        }
        let row = named.or(identified).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("selected component {name:?} is absent from this Snapshot"),
            )
        })?;
        if !chosen.insert(row.id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "selected component is repeated by name or identity",
            ));
        }
        pending.push(row);
    }
    if request.include_dependencies {
        let mut i = 0;
        while i < pending.len() {
            for dependency in &pending[i].requires {
                let row = by_id
                    .get(dependency)
                    .ok_or_else(|| invalid("Project bank dependency is absent"))?;
                if chosen.insert(row.id) {
                    pending.push(row);
                }
            }
            i += 1;
        }
    }
    Ok(pending)
}

type WorkspacePathPlan<'a> = Vec<(&'a Component, Option<Vec<RepoPath>>)>;

fn select_workspace_paths<'a>(
    rows: &'a [Component],
    paths: &[RepoPath],
    limit: usize,
    selected_paths: &mut Vec<String>,
) -> io::Result<WorkspacePathPlan<'a>> {
    if !(1..=limit).contains(&paths.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("select 1–{limit} exact Project paths"),
        ));
    }
    let exact: BTreeSet<_> = paths.iter().map(RepoPath::as_str).collect();
    if exact.len() != paths.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Project workspace repeats a selected path",
        ));
    }
    // A Project manifest requires nonoverlapping mounts. Walk only the
    // supplied path prefixes against the exact mount names, not payloads.
    let mounts: BTreeMap<_, _> = rows.iter().map(|row| (row.mount.as_str(), row)).collect();
    let mut scoped = BTreeMap::new();
    for path in exact {
        let (row, relative) = if let Some(row) = mounts.get(path) {
            (*row, None)
        } else {
            path.rmatch_indices('/')
                .find_map(|(cut, _)| {
                    mounts
                        .get(&path[..cut])
                        .map(|row| (*row, Some(&path[cut + 1..])))
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("selected Project path {path:?} is outside every exact mount"),
                    )
                })?
        };
        match (scoped.entry(row.id), relative) {
            (Entry::Vacant(slot), relative) => {
                let paths = relative
                    .map(|p| p.parse().map(|p| vec![p]))
                    .transpose()
                    .map_err(io::Error::other)?;
                slot.insert((row, paths));
            }
            (Entry::Occupied(mut slot), Some(relative)) if slot.get().1.is_some() => {
                let path = relative.parse().map_err(io::Error::other)?;
                slot.get_mut()
                    .1
                    .as_mut()
                    .expect("narrow selection")
                    .push(path);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "choose a whole Project mount or paths within it, not both",
                ));
            }
        }
        selected_paths.push(path.to_owned());
    }
    Ok(scoped.into_values().collect())
}

pub(crate) fn export_banked_workspace(
    selected: SelectedBankWorkspace,
    into: &Path,
    mut populate: impl FnMut(
        SelectedComponent,
        Option<&[RepoPath]>,
        &Path,
    ) -> io::Result<ComponentPathExport>,
) -> io::Result<RemoteWorkspaceExport> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "workspace export requires atomic directory publication",
        ));
    }
    let mut exported = Vec::with_capacity(selected.components.len());
    bundle::restore_new(
        into,
        |stage| {
            #[cfg(unix)]
            let mut mount_parents = BTreeSet::new();
            for BankWorkspaceMount {
                mount,
                component,
                paths,
            } in selected.components
            {
                let destination = stage.join(&mount);
                let parent = destination
                    .parent()
                    .ok_or_else(|| invalid("missing workspace mount parent"))?;
                fs::create_dir_all(parent)?;
                let selection = populate(component, paths.as_deref(), &destination)?;
                #[cfg(unix)]
                mount_parents.extend(
                    parent
                        .ancestors()
                        .take_while(|path| path.starts_with(stage))
                        .map(Path::to_path_buf),
                );
                exported.push(RemoteWorkspaceExportComponent { mount, selection });
            }
            // Release any private donor descriptors before publishing the directory.
            drop(populate);
            #[cfg(unix)]
            {
                let mut dirs: Vec<_> = mount_parents.into_iter().collect();
                dirs.sort_unstable_by_key(|path| std::cmp::Reverse(path.components().count()));
                for dir in dirs {
                    crate::pool::sync_dir(&dir)?;
                }
            }
            Ok(())
        },
        || bundle::restore_cut("before-workspace-export"),
    )?;
    Ok(RemoteWorkspaceExport {
        project: selected.project,
        snapshot: selected.snapshot.to_string(),
        source_content: selected.content.to_string(),
        scope: if selected.manifest_selection.is_some() {
            "verified_working_path_manifest_export"
        } else if selected.selected_paths.is_empty() {
            "verified_working_export"
        } else {
            "verified_working_path_export"
        },
        components: exported,
        selected_paths: selected.selected_paths,
        manifest_selection: selected.manifest_selection,
    })
}

pub(crate) fn export_banked_component_paths(
    selected: SelectedComponent,
    paths: &[crate::path::RepoPath],
    into: &Path,
    metadata: impl FnMut(ObjectId, Kind) -> io::Result<crate::format::MetadataObject>,
    blob: impl FnMut(ObjectId, &mut File) -> io::Result<()>,
) -> io::Result<ComponentPathExport> {
    export_banked_component(selected, Some(paths), into, false, metadata, blob)
}

pub(crate) fn export_banked_component(
    selected: SelectedComponent,
    paths: Option<&[crate::path::RepoPath]>,
    into: &Path,
    readable_tree: bool,
    metadata: impl FnMut(ObjectId, Kind) -> io::Result<crate::format::MetadataObject>,
    blob: impl FnMut(ObjectId, &mut File) -> io::Result<()>,
) -> io::Result<ComponentPathExport> {
    export_banked_component_profile(selected, paths, into, readable_tree, false, metadata, blob)
}

pub(crate) fn export_banked_component_profile(
    selected: SelectedComponent,
    paths: Option<&[RepoPath]>,
    into: &Path,
    readable_tree: bool,
    path_manifest: bool,
    mut metadata: impl FnMut(ObjectId, Kind) -> io::Result<crate::format::MetadataObject>,
    blob: impl FnMut(ObjectId, &mut File) -> io::Result<()>,
) -> io::Result<ComponentPathExport> {
    let materialized = bundle::restore_new(
        into,
        |stage| {
            let crate::format::MetadataObject::Commit(commit) =
                metadata(selected.commit, Kind::Commit)?
            else {
                return Err(invalid(
                    "selected Project path export needs an exact native Commit",
                ));
            };
            if commit.root != selected.tree {
                return Err(invalid(
                    "selected Project Commit disagrees with its Snapshot pin",
                ));
            }
            if let Some(paths) = paths {
                let read_tree = |id| metadata(id, Kind::Tree);
                let plan = if path_manifest {
                    crate::materialize::private_path_manifest_plan(
                        selected.commit,
                        selected.tree,
                        paths,
                        read_tree,
                    )
                } else {
                    crate::materialize::private_path_plan(
                        selected.commit,
                        selected.tree,
                        paths,
                        read_tree,
                    )
                }?;
                plan.with_readable_files(readable_tree)
                    .materialize(stage, blob)
            } else {
                crate::materialize::materialize_private_tree(
                    selected.commit,
                    selected.tree,
                    stage,
                    readable_tree,
                    |id| metadata(id, Kind::Tree),
                    blob,
                )
            }
        },
        || {},
    )?;
    Ok(ComponentPathExport {
        project: selected.project,
        snapshot: selected.snapshot.to_string(),
        component: selected.component,
        name: selected.name,
        repository: selected.repository,
        materialized,
    })
}

pub(crate) fn select_banked_component(
    header: &[u8],
    project: Uuid,
    snapshot: ObjectId,
    name: &str,
) -> io::Result<SelectedComponent> {
    let input = checked_bank_header(header, project, snapshot)?;
    select_archive_component(&input, input.head()?, name)
}

fn select_archive_component(
    input: &Selection,
    head: &Snapshot,
    name: &str,
) -> io::Result<SelectedComponent> {
    let manifest = input
        .manifests
        .get(&head.manifest)
        .ok_or_else(|| invalid("Project bank lacks its current manifest"))?;
    let component = manifest
        .manifest
        .components
        .iter()
        .find(|row| row.name == name)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "selected component is absent from this Snapshot",
            )
        })?;
    let pin = head
        .pins
        .iter()
        .find(|row| row.component == component.id)
        .ok_or_else(|| invalid("selected component lacks an exact Snapshot pin"))?;
    if pin.repository != component.repository {
        return Err(invalid(
            "selected component repository disagrees with its Snapshot pin",
        ));
    }
    let requires = component
        .requires
        .iter()
        .map(|dependency| {
            manifest
                .manifest
                .components
                .iter()
                .find(|row| &row.id == dependency)
                .map(|row| row.name.clone())
                .ok_or_else(|| invalid("selected component requires an absent manifest component"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(SelectedComponent {
        project: input.project,
        snapshot: head.id,
        component: component.id,
        name: component.name.clone(),
        repository: pin.repository,
        commit: pin.commit,
        tree: pin.tree,
        requires,
    })
}

pub(crate) fn restore_banked_component(
    header: &[u8],
    bank: &crate::pool::LoosePool,
    project: Uuid,
    snapshot: ObjectId,
    name: &str,
    into: &Path,
    options: crate::local_remote::ComponentCloneOptions,
) -> io::Result<ComponentProjection> {
    let selected = select_banked_component(header, project, snapshot, name)?;
    let records = bundle::inventory_from_pool_for_emission(bank, &[selected.commit])?;
    if options.packed {
        return restore_packed_component(selected, bank, records, into, options.byte_budget);
    }
    restore_component_projection(selected, into, |repo, _| {
        let mut bytes = 0;
        bundle::copy_private_pool_records_with_budget(
            bank,
            repo.pool(),
            &records,
            &mut bytes,
            options.byte_budget,
        )?;
        Ok((records, bytes))
    })
}

fn restore_packed_component(
    selected: SelectedComponent,
    bank: &crate::pool::LoosePool,
    records: BTreeMap<ObjectId, Kind>,
    into: &Path,
    budget: Option<u64>,
) -> io::Result<ComponentProjection> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "packed component needs atomic publication",
        ));
    }
    let mut packed = None;
    bundle::restore_new(
        into,
        |target| {
            Repository::initialize_bundle_restore(target, Some(selected.repository), |repo| {
                let storage = bundle::copy_and_publish_private_packed_inventory(
                    bank,
                    selected.repository,
                    repo,
                    selected.commit,
                    &records,
                    budget,
                    false,
                )?;
                if load_commit(repo, selected.commit)?.root != selected.tree {
                    return Err(invalid(
                        "packed component tree differs from the exact Snapshot pin",
                    ));
                }
                bundle::restore_cut("packed-component-before-ready");
                packed = Some(storage);
                Ok(())
            })?;
            Ok(())
        },
        || bundle::restore_cut("packed-component-before-visible"),
    )?;
    let storage = packed.ok_or_else(|| invalid("packed component lost its receipt"))?;
    let bytes = storage.bundle.payload_bytes;
    Ok(selected.receipt(records.len(), bytes, Some(storage)))
}

pub(crate) fn restore_component_projection(
    selected: SelectedComponent,
    into: &Path,
    fill: impl FnOnce(&Repository, ObjectId) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)>,
) -> io::Result<ComponentProjection> {
    let mut receipt = None;
    bundle::restore_new(
        into,
        |target| {
            Repository::initialize_bundle_restore(target, Some(selected.repository), |repo| {
                let (records, bytes) = fill(repo, selected.commit)?;
                if load_commit(repo, selected.commit)?.root != selected.tree
                    || bundle::closure_many(repo, &[selected.commit])? != records
                {
                    return Err(invalid(
                        "remote component restore differs from its exact pinned closure",
                    ));
                }
                bundle::publish(
                    repo,
                    &"main".parse().map_err(io::Error::other)?,
                    None,
                    selected.commit,
                )?;
                receipt = Some((records.len(), bytes));
                Ok(())
            })?;
            Ok(())
        },
        || {},
    )?;
    let (objects, object_bytes) =
        receipt.ok_or_else(|| invalid("component restore lost its receipt"))?;
    Ok(selected.receipt(objects, object_bytes, None))
}

impl SelectedComponent {
    fn receipt(
        self,
        objects: usize,
        object_bytes: u64,
        packed_storage: Option<bundle::PackedRestoreReceipt>,
    ) -> ComponentProjection {
        ComponentProjection {
            project: self.project,
            snapshot: self.snapshot.to_string(),
            component: self.component,
            name: self.name,
            repository: self.repository,
            commit: self.commit.to_string(),
            tree: self.tree.to_string(),
            requires: self.requires,
            objects,
            object_bytes,
            packed_storage,
            catalog_bytes: None,
        }
    }
}

/// Populate the final private native pool directly when the entire selected
/// history needs one repository. For multiple independent pools retain the
/// verified donor strategy. Parse the authoritative header only once.
#[cfg(feature = "s3")]
pub(crate) fn restore_remote_project_bank(
    data: &[u8],
    (project, snapshot): (Uuid, ObjectId),
    (into, reference): (&Path, &BranchName),
    (expected, transferred, byte_budget): (&BTreeMap<ObjectId, Kind>, u64, Option<u64>),
    #[cfg(target_os = "linux")] large: &BTreeSet<ObjectId>,
    fill: impl FnOnce(&crate::pool::LoosePool) -> io::Result<()>,
) -> io::Result<ProjectExchangeReceipt> {
    let selection = checked_bank_header(data, project, snapshot)?;
    let groups = selection.roots()?;
    if groups.len() == 1 {
        let (repository, group) = groups.into_iter().next().expect("one native repository");
        let objects = budget(0, expected.len())?;
        if transferred > byte_budget.unwrap_or(bundle::MAX_BYTES) {
            return Err(invalid("Project bank exceeds the native transfer budget"));
        }
        return restore_project_directory(into, |stage, final_root| {
            let mut target = RestoreTarget::create(stage, &selection)?;
            let location = target.area.join(repository.to_string());
            fs::create_dir(&location)?;
            let repo =
                Repository::initialize_bundle_restore(&location, Some(repository), |repo| {
                    fill(repo.pool())?;
                    if &group.closure(repo)? != expected {
                        return Err(invalid(
                            "direct Project bank differs from the exact verified closure",
                        ));
                    }
                    group.verify(repo)
                })?;
            target.bytes = transferred;
            target.objects = objects;
            target.repositories.insert(repository, repo);
            target.finish(final_root, &selection, Some(reference), || {})
        });
    }

    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(target_os = "linux")]
    if !large.is_empty() {
        let bank = crate::pool::TemporaryBlobBank::new(parent)?;
        fill(bank.pool())?;
        let planned = plan_project_bank_groups(bank.pool(), &groups, expected)?;
        let mut exclusive = BTreeMap::<ObjectId, Option<Uuid>>::new();
        for (&repository, records) in &planned {
            for id in large {
                if records.contains_key(id) {
                    exclusive
                        .entry(*id)
                        .and_modify(|owner| *owner = None)
                        .or_insert(Some(repository));
                }
            }
        }
        let mut movers = BTreeMap::<Uuid, BTreeSet<ObjectId>>::new();
        for (id, owner) in exclusive {
            if let Some(owner) = owner {
                movers.entry(owner).or_default().insert(id);
            }
        }
        return restore_project_groups(
            selection,
            groups,
            planned,
            bank.pool(),
            into,
            reference,
            |repository, pool, records, bytes| {
                let Some(moving) = movers.remove(&repository) else {
                    return bundle::copy_private_pool_records_with_budget(
                        bank.pool(),
                        pool,
                        records,
                        bytes,
                        byte_budget,
                    );
                };
                let copy = records
                    .iter()
                    .filter(|(id, _)| !moving.contains(id))
                    .map(|(&id, &kind)| (id, kind))
                    .collect();
                bundle::copy_private_pool_records_with_budget(
                    bank.pool(),
                    pool,
                    &copy,
                    bytes,
                    byte_budget,
                )?;
                pool.populate_provisional(|writer| {
                    for id in moving {
                        writer.take_temporary_blob(&bank, id, |length| {
                            charge_local_bank_bytes(bytes, length, byte_budget)
                        })?;
                    }
                    Ok(())
                })
            },
        );
    }
    let temporary = tempfile::tempdir_in(parent)?;
    let bank = crate::pool::LoosePool::open(temporary.path())?;
    fill(&bank)?;
    restore_project_selection_from_bank(
        selection,
        groups,
        &bank,
        into,
        reference,
        Some(expected),
        byte_budget,
    )
}

/// Stream each exact owner into its own compact pool. The destination is
/// visible only after the union of all verified owner closures equals the bank.
#[cfg(feature = "s3")]
pub(crate) fn restore_packed_project_bank(
    data: &[u8],
    (project, snapshot): (Uuid, ObjectId),
    (into, reference): (&Path, &BranchName),
    expected: &BTreeMap<ObjectId, Kind>,
    byte_budget: Option<u64>,
    mut fill: impl FnMut(&Repository, &[ObjectId], u64) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)>,
) -> io::Result<ProjectExchangeReceipt> {
    let selection = checked_bank_header(data, project, snapshot)?;
    let groups = selection.roots()?;
    let mut union = BTreeMap::new();
    let limit = byte_budget.unwrap_or(bundle::MAX_BYTES);
    restore_project_directory(into, |stage, final_root| {
        let mut target = RestoreTarget::create(stage, &selection)?;
        for (repository, group) in groups {
            let location = target.area.join(repository.to_string());
            fs::create_dir(&location)?;
            let roots = group.trees.keys().copied().collect::<Vec<_>>();
            let repo =
                Repository::initialize_bundle_restore(&location, Some(repository), |repo| {
                    let (records, bytes) = fill(repo, &roots, limit - target.bytes)?;
                    charge_local_bank_bytes(&mut target.bytes, bytes, byte_budget)?;
                    target.objects = budget(target.objects, records.len())?;
                    if group.closure(repo)? != records {
                        return Err(invalid(
                            "packed Project restore differs from exact repository closure",
                        ));
                    }
                    for (&id, &kind) in &records {
                        if expected.get(&id) != Some(&kind) {
                            return Err(invalid(
                                "packed Project member differs from bank inventory",
                            ));
                        }
                        union.insert(id, kind);
                    }
                    group.verify(repo)
                })?;
            target.repositories.insert(repository, repo);
        }
        if &union != expected {
            return Err(invalid(
                "packed Project bank contains records outside its exact closure",
            ));
        }
        target.finish(final_root, &selection, Some(reference), || {
            bundle::restore_cut("packed-project-before-ready");
        })
    })
}

pub(crate) fn restore_project_bank_checked(
    data: &[u8],
    bank: &crate::pool::LoosePool,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
    expected_records: Option<&BTreeMap<ObjectId, Kind>>,
) -> io::Result<ProjectExchangeReceipt> {
    let selection = checked_bank_header(data, project, snapshot)?;
    let groups = selection.roots()?;
    restore_project_selection_from_bank(
        selection,
        groups,
        bank,
        into,
        reference,
        expected_records,
        None,
    )
}

fn restore_project_selection_from_bank(
    selection: Selection,
    groups: BTreeMap<Uuid, NativeGroup>,
    bank: &crate::pool::LoosePool,
    into: &Path,
    reference: &BranchName,
    expected_records: Option<&BTreeMap<ObjectId, Kind>>,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    let planned = if let Some(expected) = expected_records {
        plan_project_bank_groups(bank, &groups, expected)?
    } else {
        BTreeMap::new()
    };
    restore_project_groups(
        selection,
        groups,
        planned,
        bank,
        into,
        reference,
        |_, pool, records, bytes| {
            bundle::copy_private_pool_records_with_budget(bank, pool, records, bytes, byte_budget)
        },
    )
}

type ProjectBankPlan = BTreeMap<Uuid, BTreeMap<ObjectId, Kind>>;

fn plan_project_bank_groups(
    bank: &crate::pool::LoosePool,
    groups: &BTreeMap<Uuid, NativeGroup>,
    expected: &BTreeMap<ObjectId, Kind>,
) -> io::Result<ProjectBankPlan> {
    plan_project_bank_groups_with(groups, expected, |roots| {
        bundle::inventory_from_pool_for_emission(bank, roots)
    })
}

fn plan_project_bank_groups_with(
    groups: &BTreeMap<Uuid, NativeGroup>,
    expected: &BTreeMap<ObjectId, Kind>,
    mut inventory: impl FnMut(&[ObjectId]) -> io::Result<BTreeMap<ObjectId, Kind>>,
) -> io::Result<ProjectBankPlan> {
    let mut planned = BTreeMap::new();
    let mut observed = BTreeSet::new();
    let mut count = 0;
    // Validate descriptor equality without opening Blob bodies. These exact
    // ownership proofs apply only to the checked selected graphs.
    for (&repository, group) in groups {
        let roots = group.trees.keys().copied().collect::<Vec<_>>();
        let records = inventory(&roots)?;
        count = budget(count, records.len())?;
        for (&id, &kind) in &records {
            if expected.get(&id) != Some(&kind) {
                return Err(invalid(
                    "Project bank descriptor omits or misstates a required record",
                ));
            }
            observed.insert(id);
        }
        planned.insert(repository, records);
    }
    if observed.len() != expected.len() {
        return Err(invalid(
            "Project bank descriptor includes records outside the exact closure",
        ));
    }
    Ok(planned)
}

fn restore_project_groups(
    selection: Selection,
    groups: BTreeMap<Uuid, NativeGroup>,
    mut planned: ProjectBankPlan,
    bank: &crate::pool::LoosePool,
    into: &Path,
    reference: &BranchName,
    mut copy: impl FnMut(
        Uuid,
        &crate::pool::LoosePool,
        &BTreeMap<ObjectId, Kind>,
        &mut u64,
    ) -> io::Result<()>,
) -> io::Result<ProjectExchangeReceipt> {
    restore_project_directory(into, |stage, final_root| {
        let mut target = RestoreTarget::create(stage, &selection)?;
        for (repository, group) in groups {
            let records = match planned.remove(&repository) {
                Some(records) => records,
                None => {
                    let roots = group.trees.keys().copied().collect::<Vec<_>>();
                    bundle::inventory_from_pool_for_emission(bank, &roots)?
                }
            };
            target.objects = budget(target.objects, records.len())?;
            let location = target.area.join(repository.to_string());
            fs::create_dir(&location)?;
            let restored = Repository::initialize_restored(&location, repository, |repo| {
                copy(repository, repo.pool(), &records, &mut target.bytes)?;
                if group.closure(repo)? != records {
                    return Err(invalid(
                        "Project bank restore differs from exact repository closure",
                    ));
                }
                group.verify(repo)
            })?;
            target.repositories.insert(repository, restored);
        }
        target.finish(final_root, &selection, Some(reference), || {})
    })
}

pub(crate) fn restore_bound_snapshot_file(
    input: File,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<ProjectExchangeReceipt> {
    restore_from(
        BufReader::new(input),
        into,
        Some(reference),
        None.into(),
        |actual, head| {
            if (actual, head) != (project, snapshot) {
                return Err(invalid(
                    "Project bundle does not match the selected remote identity",
                ));
            }
            Ok(())
        },
        |_, _| Ok(()),
        || {},
    )
}

/// Reassemble a physically sealed family archive after the release reader
/// has authenticated its wire bytes. The usual exact native restore still
/// checks typed closure, Snapshot and configuration before publication.
pub(crate) fn open_sealed_family_archive(
    mut input: fs::File,
    scratch: &Path,
    admission: ProjectArchiveBudget,
) -> io::Result<fs::File> {
    if !family_frames::is_family(&mut input)? {
        return Err(invalid(
            "release declares family-framed source but its format differs",
        ));
    }
    family_frames::open_native(input, scratch, admission)
}

/// Decode a sealed archive into one private destination, checking its exact
/// identities and application-specific members before publishing it.
pub(crate) fn restore_verified_snapshot_input(
    input: impl Read,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
    (admission, packed): (ProjectArchiveBudget, bool),
    check_members: impl FnOnce(&Snapshot, &BTreeMap<Uuid, Repository>) -> io::Result<()>,
) -> io::Result<ProjectExchangeReceipt> {
    let object_limit = admission.objects()?;
    restore_from(
        bundle::compact::Input::from_stream(input, admission.compact_limits(object_limit)?)?,
        into,
        Some(reference),
        FullArchiveRestore {
            byte_budget: admission.payload_bytes,
            object_limit,
            packed,
        },
        |actual, head| {
            if (actual, head) != (project, snapshot) {
                return Err(invalid(
                    "source archive does not match the expected Project Snapshot",
                ));
            }
            Ok(())
        },
        check_members,
        || {},
    )
}

#[derive(Clone, Copy)]
struct FullArchiveRestore {
    byte_budget: Option<u64>,
    object_limit: usize,
    packed: bool,
}

impl From<Option<u64>> for FullArchiveRestore {
    fn from(byte_budget: Option<u64>) -> Self {
        Self {
            byte_budget,
            object_limit: MAX_OBJECTS,
            packed: false,
        }
    }
}

fn restore_with(
    input: &Path,
    into: &Path,
    reference: Option<&BranchName>,
    expected_identity: Option<(Uuid, ObjectId)>,
    byte_budget: Option<u64>,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    restore_with_layout(
        input,
        into,
        reference,
        expected_identity,
        byte_budget.into(),
        before_ready,
    )
}

fn restore_with_layout(
    input: &Path,
    into: &Path,
    reference: Option<&BranchName>,
    expected_identity: Option<(Uuid, ObjectId)>,
    layout: FullArchiveRestore,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    let file = crate::io::open_regular_nofollow(input)?;
    let admission = ProjectArchiveBudget {
        payload_bytes: layout.byte_budget,
        objects: Some(layout.object_limit),
    };
    let materialized = family_frames::open_native(file, family_frames::parent(into), admission)?;
    restore_from(
        bundle::compact::Input::open(materialized, admission.compact_limits(layout.object_limit)?)?,
        into,
        reference,
        layout,
        |project, snapshot| {
            if expected_identity.is_some_and(|expected| expected != (project, snapshot)) {
                return Err(invalid(
                    "Project bundle does not match the selected remote identity",
                ));
            }
            Ok(())
        },
        |_, _| Ok(()),
        before_ready,
    )
}

/// Describes the canonical prefix, not a checked object closure or verified backup.
#[derive(Debug, Serialize)]
pub struct ProjectArchiveInspection {
    pub project: Uuid,
    pub snapshot: String,
    pub snapshots: usize,
    pub repositories: usize,
    pub encoded_archive_bytes: u64,
    pub compact: bool,
    #[serde(skip_serializing_if = "false_flag")]
    pub family_framed: bool,
    pub named_ref_archive: bool,
    pub primary_ref: Option<String>,
    pub refs: BTreeMap<String, String>,
    pub payload_verified: bool,
}

fn parse_archive_prefix(
    reader: &mut impl Read,
    expected_named: Option<bool>,
) -> io::Result<(Selection, bool)> {
    let mut magic = [0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    let named = if magic == REF_MAGIC {
        true
    } else if magic == MAGIC {
        false
    } else {
        return Err(invalid("not a supported Project exchange bundle"));
    };
    if expected_named.is_some_and(|expected| expected != named) {
        return Err(invalid("not a supported Project exchange bundle"));
    }
    let length = u32::from_le_bytes(read(reader)?) as usize;
    if length == 0 || length > MAX_HEADER {
        return Err(invalid("invalid Project bundle header length"));
    }
    let mut data = vec![0; length];
    reader.read_exact(&mut data)?;
    let wire: Header = serde_json::from_slice(&data).map_err(io::Error::other)?;
    let selection = Selection::parse(wire, named)?;
    crate::io::require_canonical_json(
        &selection.header()?,
        &data,
        "Project bundle header is not canonical",
    )?;
    Ok((selection, named))
}

/// Inspect a v1 Snapshot or v2 named-ref backup without reading any
/// repository object records or creating a restore directory.
pub fn inspect_project_archive(input: &Path) -> io::Result<ProjectArchiveInspection> {
    let mut file = crate::io::open_regular_nofollow(input)?;
    let encoded_archive_bytes = file.metadata()?.len();
    let family_framed = family_frames::is_family(&mut file)?;
    let (selection, named_ref_archive, compact) = if family_framed {
        let mut fixed = std::io::Cursor::new(family_frames::inspect_prefix(file)?);
        let (selection, named) = parse_archive_prefix(&mut fixed, None)?;
        (selection, named, false)
    } else {
        let mut reader = bundle::compact::Input::from_stream(
            file,
            bundle::compact::Limits::with_native((MAGIC.len() + 4 + MAX_HEADER) as u64),
        )?;
        let compact = matches!(reader, bundle::compact::Input::Compact(_));
        let (selection, named) = parse_archive_prefix(&mut reader, None)?;
        (selection, named, compact)
    };
    let head = selection.head()?.id;
    let repositories = selection.roots()?.len();
    let (primary_ref, refs) = selection.refs.map_or_else(
        || (None, BTreeMap::new()),
        |named| {
            (
                Some(named.primary.as_str().into()),
                named
                    .heads
                    .into_iter()
                    .map(|(name, id)| (name.as_str().to_owned(), id.to_string()))
                    .collect(),
            )
        },
    );
    Ok(ProjectArchiveInspection {
        project: selection.project,
        snapshot: head.to_string(),
        snapshots: selection.snapshots.len(),
        repositories,
        encoded_archive_bytes,
        compact,
        family_framed,
        named_ref_archive,
        primary_ref,
        refs,
        payload_verified: false,
    })
}

fn false_flag(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Serialize)]
pub struct ProjectArchiveStreamCheck {
    pub archive: ProjectExchangeReceipt,
    pub peak_retained_record_metadata_bytes: u64,
    pub restore_rehearsed: bool,
}

/// Check every archived repository independently, including each Snapshot's
/// exact Commit-to-Tree pin without creating recovery repositories. Indexed
/// wrappers can use bounded private scratch to recover their canonical stream.
pub fn check_project_archive_streamed(
    input: &Path,
    budget: ProjectArchiveBudget,
    metadata_budget: Option<u64>,
) -> io::Result<ProjectArchiveStreamCheck> {
    let original = crate::io::open_regular_nofollow(input)?;
    check_project_archive_file(
        original,
        &std::env::temp_dir(),
        budget,
        metadata_budget,
        None,
    )
}

/// Prove the exact archive on an already bound local File. Offsite
/// publication calls this only on its privately captured encoded input.
pub(crate) fn check_project_archive_file(
    original: File,
    scratch: &Path,
    budget: ProjectArchiveBudget,
    metadata_budget: Option<u64>,
    expected: Option<(Uuid, ObjectId)>,
) -> io::Result<ProjectArchiveStreamCheck> {
    #[cfg(feature = "s3")]
    if let Some(pin) = expected {
        return family_frames::check_remote_archive(
            original,
            scratch,
            pin,
            budget,
            metadata_budget,
        )
        .map(|(proof, _)| proof);
    }
    let object_limit = budget.objects()?;
    let native = family_frames::open_native(original, scratch, budget)?;
    check_project_canonical_stream(
        bundle::compact::Input::open(native, budget.compact_limits(object_limit)?)?,
        budget,
        metadata_budget,
        expected,
    )
}

fn check_project_canonical_stream(
    source: impl Read,
    budget: ProjectArchiveBudget,
    metadata_budget: Option<u64>,
    expected: Option<(Uuid, ObjectId)>,
) -> io::Result<ProjectArchiveStreamCheck> {
    use crate::bundle::stream_verify::{DEFAULT_METADATA_BUDGET, StreamVerifiedRecords};
    let object_limit = budget.objects()?;
    let mut reader = HashReader::new(source);
    let (selection, _) = parse_archive_prefix(&mut reader, None)?;
    if let Some((project, snapshot)) = expected {
        if selection.project != project || selection.head()?.id != snapshot {
            return Err(invalid(
                "offsite archive does not match the exact Project and Snapshot",
            ));
        }
    }
    let groups = selection.roots()?;
    let repositories = groups.len();
    let mut objects = 0usize;
    let mut payload_bytes = 0u64;
    let mut peak = 0u64;
    for (repository, group) in groups {
        if Uuid::from_bytes(read(&mut reader)?) != repository {
            return Err(invalid(
                "Project bundle repository records are missing or unordered",
            ));
        }
        let count = u32::from_le_bytes(read(&mut reader)?) as usize;
        objects = admit_objects(objects, count, object_limit)?;
        let records = StreamVerifiedRecords::read(
            &mut reader,
            count,
            &mut payload_bytes,
            budget.payload_bytes,
            metadata_budget.unwrap_or(DEFAULT_METADATA_BUDGET),
        )?;
        let roots = group.trees.keys().map(|&id| (Kind::Commit, id)).collect();
        records.check_closure(roots, object_limit, |commit, tree| {
            if group
                .trees
                .get(&commit)
                .is_some_and(|&pinned| pinned != tree)
            {
                return Err(invalid(
                    "Project Snapshot pin does not match its native Commit tree",
                ));
            }
            Ok(())
        })?;
        peak = peak.max(records.retained_metadata_bytes);
    }
    let digest = reader.hash.finalize();
    let footer = read::<32>(&mut reader.source)?;
    if digest.as_bytes() != &footer || reader.source.read(&mut [0])? != 0 {
        return Err(invalid(
            "Project bundle checksum mismatch or trailing bytes",
        ));
    }
    Ok(ProjectArchiveStreamCheck {
        archive: selection.receipt(repositories, objects, payload_bytes)?,
        peak_retained_record_metadata_bytes: peak,
        restore_rehearsed: false,
    })
}

fn restore_from(
    source: impl Read,
    into: &Path,
    reference: Option<&BranchName>,
    layout: FullArchiveRestore,
    check_identity: impl FnOnce(Uuid, ObjectId) -> io::Result<()>,
    check_members: impl FnOnce(&Snapshot, &BTreeMap<Uuid, Repository>) -> io::Result<()>,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    let mut reader = HashReader::new(source);
    let (input, _) = parse_archive_prefix(&mut reader, Some(reference.is_none()))?;
    let expected = input.roots()?;
    let head = input.head()?;
    check_identity(input.project, head.id)?;
    restore_project_directory(into, |stage, final_root| {
        let mut target = RestoreTarget::create(stage, &input)?;
        let mut packed_repositories = Vec::new();
        for (repository, group) in expected {
            let checkpoint = Uuid::from_bytes(read(&mut reader)?);
            if checkpoint != repository {
                return Err(invalid(
                    "Project bundle repository records are missing or unordered",
                ));
            }
            let count = u32::from_le_bytes(read(&mut reader)?) as usize;
            let remaining = layout.object_limit - target.objects;
            target.objects = admit_objects(target.objects, count, layout.object_limit)?;
            let location = target.area.join(repository.to_string());
            fs::create_dir(&location)?;
            let repo = Repository::initialize_restored(&location, repository, |repo| {
                let actual = if layout.packed {
                    let (actual, mut packs, finish) = bundle::read_multi_packed_records(
                        repo,
                        count,
                        &mut reader,
                        &mut target.bytes,
                        bundle::PackedArchiveRead {
                            byte_budget: layout.byte_budget,
                            object_limit: remaining,
                            rows_per_pack: crate::blob_pack::MAX_ROWS,
                            data_end_limit: crate::blob_pack::MAX_BYTES,
                            between_packs: "packed-project-archive-between-packs",
                        },
                    )?;
                    if let Some(tail) = finish {
                        packs.push(tail.publish()?);
                    }
                    if !packs.is_empty() {
                        bundle::fence_reader(repo)?;
                        packed_repositories.push(PackedArchiveRepository {
                            repository,
                            packs,
                            minimum_repository_schema: bundle::PACKED_RESTORE_SCHEMA,
                        });
                    }
                    bundle::restore_cut("packed-project-archive-before-closure");
                    actual
                } else {
                    bundle::read_private_records_with_admission(
                        repo.pool(),
                        count,
                        &mut reader,
                        &mut target.bytes,
                        layout.byte_budget,
                        remaining,
                    )?
                };
                if actual != group.archive_closure(repo, layout.object_limit, false)? {
                    return Err(invalid(
                        "Project bundle members differ from the exact repository closure",
                    ));
                }
                group.verify(repo)
            })?;
            target.repositories.insert(repository, repo);
        }
        let digest = reader.hash.finalize();
        let footer = read::<32>(&mut reader.source)?;
        let mut trailing = [0];
        if digest.as_bytes() != &footer || reader.source.read(&mut trailing)? != 0 {
            return Err(invalid(
                "Project bundle checksum mismatch or trailing bytes",
            ));
        }
        check_members(head, &target.repositories)?;
        let mut receipt = target.finish(final_root, &input, reference, before_ready)?;
        receipt.packed_repositories = packed_repositories;
        Ok(receipt)
    })
}

fn restore_project_directory(
    into: &Path,
    build: impl FnOnce(&Path, &Path) -> io::Result<ProjectExchangeReceipt>,
) -> io::Result<ProjectExchangeReceipt> {
    let leaf = into
        .file_name()
        .ok_or_else(|| invalid("Project restore needs a new directory name"))?;
    let parent = into
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let published = fs::canonicalize(parent)?.join(leaf);
    bundle::restore_new(
        &published,
        |staged| build(staged, &published),
        || {
            #[cfg(test)]
            if std::env::var_os("RAVEL_PROJECT_RESTORE_DIRECTORY_CUT").is_some() {
                std::process::exit(73);
            }
        },
    )
}

struct RestoreTarget {
    project: Project,
    area: std::path::PathBuf,
    repositories: BTreeMap<Uuid, Repository>,
    objects: usize,
    bytes: u64,
}

impl RestoreTarget {
    fn create(into: &Path, input: &Selection) -> io::Result<Self> {
        let head = input.head()?;
        let current = input
            .manifests
            .get(&head.manifest)
            .ok_or_else(|| invalid("missing current manifest"))?;
        let project = Project::initialize_as(into, &current.manifest.name, Some(input.project))?;
        let area = project.info().root.join(METADATA).join("repositories");
        fs::create_dir(&area)?;
        Ok(Self {
            project,
            area,
            repositories: BTreeMap::new(),
            objects: 0,
            bytes: 0,
        })
    }

    fn finish(
        self,
        final_root: &Path,
        input: &Selection,
        reference: Option<&BranchName>,
        before_ready: impl FnOnce(),
    ) -> io::Result<ProjectExchangeReceipt> {
        let Self {
            project,
            area,
            repositories,
            objects,
            bytes,
        } = self;
        let head = input.head()?;
        let single;
        let refs = match (reference, &input.refs) {
            (Some(reference), None) => {
                single = [(reference.clone(), head.id)];
                &single[..]
            }
            (None, Some(refs)) => &refs.heads,
            _ => return Err(invalid("Project bundle ref mode disagrees with its header")),
        };
        project.install_exchange(
            refs,
            head.id,
            &input.snapshots,
            &input.manifests,
            &repositories,
            final_root,
        )?;
        #[cfg(unix)]
        {
            File::open(&area)?.sync_all()?;
            File::open(project.info().root.join(METADATA))?.sync_all()?;
        }
        before_ready();
        project.mark_ready()?;
        #[cfg(not(unix))]
        let _ = area;
        input.receipt(repositories.len(), objects, bytes)
    }
}

impl Selection {
    fn header(&self) -> io::Result<Header> {
        Ok(Header {
            project: self.project,
            manifests: self
                .manifests
                .iter()
                .map(|(id, v)| Ok((id.to_string(), v.manifest.canonical_toml()?)))
                .collect::<io::Result<_>>()?,
            snapshots: self
                .snapshots
                .iter()
                .map(|snap| SnapshotRow {
                    id: snap.id.to_string(),
                    content: snap.content.to_string(),
                    manifest: snap.manifest.to_string(),
                    parent: self
                        .refs
                        .as_ref()
                        .and_then(|_| snap.parents.first().map(ToString::to_string)),
                    pins: snap
                        .pins
                        .iter()
                        .map(|p| PinRow {
                            component: p.component,
                            repository: p.repository,
                            commit: p.commit.to_string(),
                            tree: p.tree.to_string(),
                        })
                        .collect(),
                })
                .collect(),
            refs: self.refs.as_ref().map(|refs| RefTable {
                primary: refs.primary.as_str().to_owned(),
                heads: refs
                    .heads
                    .iter()
                    .map(|(name, id)| (name.as_str().to_owned(), id.to_string()))
                    .collect(),
            }),
        })
    }

    fn parse(header: Header, named: bool) -> io::Result<Self> {
        if header.project.is_nil()
            || header.snapshots.is_empty()
            || header.manifests.len() > header.snapshots.len()
            || named != header.refs.is_some()
        {
            return Err(invalid("invalid Project bundle identity or Snapshot count"));
        }
        let mut manifests = BTreeMap::new();
        for (id, text) in header.manifests {
            let id = object(&id)?;
            let manifest = Manifest::parse(&text)?;
            if manifest.identity()? != id || manifest.id != header.project {
                return Err(invalid(
                    "Project bundle manifest does not match its identity",
                ));
            }
            manifests.insert(id, ManifestVersion { id, manifest });
        }
        let mut snapshots = Vec::new();
        let mut previous = None;
        let mut graph = BTreeMap::new();
        let mut used = BTreeSet::new();
        let mut pin_count = 0usize;
        for row in header.snapshots {
            let id = object(&row.manifest)?;
            let manifest = manifests
                .get(&id)
                .ok_or_else(|| invalid("missing Project bundle manifest"))?;
            used.insert(id);
            pin_count += row.pins.len();
            if pin_count > 65_536 {
                return Err(invalid("Project bundle exceeds 65536 pins"));
            }
            let pins = row
                .pins
                .into_iter()
                .map(|p| {
                    Ok(Pin {
                        component: p.component,
                        repository: p.repository,
                        commit: object(&p.commit)?,
                        tree: object(&p.tree)?,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            let parent = match (named, row.parent) {
                (true, parent) => parent.as_deref().map(object).transpose()?,
                (false, None) => previous,
                (false, Some(_)) => {
                    return Err(invalid("v1 Project Snapshot has an explicit parent"));
                }
            };
            if parent.is_some_and(|id| !graph.contains_key(&id)) {
                return Err(invalid(
                    "Project bundle Snapshot parent is missing or unordered",
                ));
            }
            let snapshot = Snapshot::assemble(manifest, parent.into_iter().collect(), pins)?;
            if snapshot.id != object(&row.id)? || snapshot.content != object(&row.content)? {
                return Err(invalid("Project bundle Snapshot identity does not match"));
            }
            if graph.insert(snapshot.id, parent).is_some() {
                return Err(invalid("Project bundle contains duplicate Snapshots"));
            }
            previous = Some(snapshot.id);
            snapshots.push(snapshot);
        }
        if used.len() != manifests.len() {
            return Err(invalid("Project bundle contains unused manifests"));
        }
        let refs = header
            .refs
            .map(|table| NamedRefs::parse(table, &graph))
            .transpose()?;
        Ok(Self {
            project: header.project,
            manifests,
            snapshots,
            refs,
        })
    }

    fn head(&self) -> io::Result<&Snapshot> {
        let Some(refs) = &self.refs else {
            return self
                .snapshots
                .last()
                .ok_or_else(|| invalid("missing Snapshot"));
        };
        let (_, primary) = refs
            .heads
            .iter()
            .find(|(name, _)| *name == refs.primary)
            .ok_or_else(|| invalid("primary Project ref is not published"))?;
        self.snapshots
            .iter()
            .find(|snapshot| snapshot.id == *primary)
            .ok_or_else(|| invalid("missing primary Snapshot"))
    }

    fn roots(&self) -> io::Result<BTreeMap<Uuid, NativeGroup>> {
        let mut repos = BTreeMap::new();
        // Prefer the current component binding where a repository was
        // removed and later re-added with a new component UUID.
        for pin in self.snapshots.iter().rev().flat_map(|s| &s.pins) {
            let group = repos.entry(pin.repository).or_insert_with(|| NativeGroup {
                component: pin.component,
                trees: BTreeMap::new(),
            });
            match group.trees.entry(pin.commit) {
                Entry::Vacant(entry) => {
                    entry.insert(pin.tree);
                }
                Entry::Occupied(entry) if *entry.get() != pin.tree => {
                    return Err(invalid(
                        "one Project commit claims different tree identities",
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        if repos.len() > MAX_REPOSITORIES {
            return Err(invalid("Project bundle exceeds repository budget"));
        }
        Ok(repos)
    }

    fn receipt(
        &self,
        repositories: usize,
        objects: usize,
        object_bytes: u64,
    ) -> io::Result<ProjectExchangeReceipt> {
        let head = self.head()?;
        Ok(ProjectExchangeReceipt {
            project: self.project,
            snapshot: head.id.to_string(),
            snapshots: self.snapshots.len(),
            repositories,
            objects,
            object_bytes,
            object_transfer: None,
            packed_repositories: Vec::new(),
            primary_ref: self.refs.as_ref().map(|r| r.primary.as_str().to_owned()),
            refs: self.refs.as_ref().map_or_else(BTreeMap::new, |r| {
                r.heads
                    .iter()
                    .map(|(name, id)| (name.as_str().to_owned(), id.to_string()))
                    .collect()
            }),
        })
    }
}

impl NamedRefs {
    fn parse(table: RefTable, graph: &BTreeMap<ObjectId, Option<ObjectId>>) -> io::Result<Self> {
        if !(1..=MAX_EXCHANGE_REFS).contains(&table.heads.len())
            || !table.heads.contains_key(&table.primary)
        {
            return Err(invalid("invalid Project bundle ref table or primary"));
        }
        let primary = table.primary.parse().map_err(io::Error::other)?;
        let mut reached = BTreeSet::new();
        let mut heads = Vec::with_capacity(table.heads.len());
        for (name, id) in table.heads {
            let name = name.parse().map_err(io::Error::other)?;
            let id = object(&id)?;
            let mut next = Some(id);
            while let Some(current) = next {
                if !reached.insert(current) {
                    break;
                }
                next = *graph
                    .get(&current)
                    .ok_or_else(|| invalid("Project ref selects a missing Snapshot"))?;
            }
            heads.push((name, id));
        }
        if reached.len() != graph.len() {
            return Err(invalid(
                "Project bundle includes Snapshots outside its published ref closure",
            ));
        }
        Ok(Self { primary, heads })
    }
}

fn read<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn budget(current: usize, added: usize) -> io::Result<usize> {
    admit_objects(current, added, MAX_OBJECTS)
}
fn admit_objects(current: usize, added: usize, limit: usize) -> io::Result<usize> {
    current
        .checked_add(added)
        .filter(|n| *n <= limit)
        .ok_or_else(|| invalid("Project exchange exceeds object budget"))
}
fn object(text: &str) -> io::Result<ObjectId> {
    text.parse().map_err(io::Error::other)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn exchange_history_minimum_wire_charge_matches_canonical_rows() {
        let pin = PinRow {
            component: Uuid::nil(),
            repository: Uuid::nil(),
            commit: "0".repeat(64),
            tree: "0".repeat(64),
        };
        assert_eq!(serde_json::to_vec(&pin).unwrap().len(), PIN_ROW_BYTES);
        let empty = SnapshotRow {
            id: "0".repeat(64),
            content: "0".repeat(64),
            manifest: "0".repeat(64),
            parent: None,
            pins: Vec::new(),
        };
        assert_eq!(
            serde_json::to_vec(&empty).unwrap().len(),
            SNAPSHOT_ROW_BYTES
        );
        assert!(admit_snapshot_rows(4203, 4203, 1024).is_ok());
        assert!(admit_snapshot_rows(MAX_HEADER / SNAPSHOT_ROW_BYTES + 1, 0, 0).is_err());
        assert!(admit_snapshot_rows(1, usize::MAX, 0).is_err());
    }

    #[test]
    fn project_restore_cut_child() {
        let Some(bundle) = std::env::var_os("RAVEL_RESTORE_CUT_BUNDLE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_RESTORE_CUT_INTO").unwrap();
        if let Some(base) = std::env::var_os("RAVEL_RESTORE_CUT_DELTA_BASE") {
            restore_delta_with(
                Path::new(&base),
                Path::new(&bundle),
                Path::new(&into),
                delta::DeltaBudgets::default(),
                || {
                    if std::env::var_os("RAVEL_PROJECT_RESTORE_DIRECTORY_CUT").is_none() {
                        std::process::exit(71);
                    }
                },
            )
            .unwrap();
            panic!("increment restore did not reach the cut point");
        }
        let reference = "main".parse().unwrap();
        restore_with_layout(
            Path::new(&bundle),
            Path::new(&into),
            if std::env::var_os("RAVEL_RESTORE_CUT_REFS").is_some() {
                None
            } else {
                Some(&reference)
            },
            None,
            FullArchiveRestore {
                byte_budget: None,
                object_limit: MAX_OBJECTS,
                packed: std::env::var_os("RAVEL_TEST_PROJECT_ARCHIVE_PACKED").is_some(),
            },
            || {
                if std::env::var_os("RAVEL_PROJECT_RESTORE_DIRECTORY_CUT").is_none() {
                    std::process::exit(71);
                }
            },
        )
        .unwrap();
        panic!("restore did not reach the cut point");
    }

    #[test]
    fn streamed_increment_restore_is_not_ready_at_the_publication_cut() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "stream-cut").unwrap();
        let main = "main".parse().unwrap();
        let token = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(token.operation).unwrap();
        let base = t.path().join("base");
        project.write_ref_bundle(&main, &base).unwrap();
        let old = "old".parse().unwrap();
        project
            .fork_snapshot(&old, &SnapshotSelector::Id(snapshot.id))
            .unwrap();
        let delta = t.path().join("thin");
        project.write_ref_delta(&main, &base, &delta).unwrap();
        let interrupted = t.path().join("interrupted");
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &delta)
            .env("RAVEL_RESTORE_CUT_INTO", &interrupted)
            .env("RAVEL_RESTORE_CUT_DELTA_BASE", &base)
            .status()
            .unwrap();
        assert_eq!(result.code(), Some(71));
        assert!(Project::open(&interrupted).is_err());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let recovered = {
            assert!(!interrupted.exists());
            interrupted
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let recovered = {
            assert!(interrupted.is_dir());
            assert!(restore_ref_delta(&base, &delta, &interrupted).is_err());
            t.path().join("recovered")
        };
        let receipt = restore_ref_delta(&base, &delta, &recovered).unwrap();
        assert_eq!(receipt.refs.len(), 2);
        let installed = Project::open(&recovered).unwrap();
        assert_eq!(installed.snapshot_ref(&old).unwrap(), Some(snapshot.id));
        assert_eq!(installed.snapshot_ref(&main).unwrap(), Some(snapshot.id));
    }

    #[test]
    fn ref_table_rejects_missing_heads_or_unselected_history() {
        let a = ObjectId([1; 32]);
        let b = ObjectId([2; 32]);
        let other = ObjectId([3; 32]);
        let graph = BTreeMap::from([(a, None), (b, Some(a)), (other, None)]);
        let table = |extra: ObjectId| RefTable {
            primary: "main".into(),
            heads: BTreeMap::from([
                ("main".into(), b.to_string()),
                ("side".into(), extra.to_string()),
            ]),
        };
        assert!(NamedRefs::parse(table(a), &graph).is_err());
        assert!(NamedRefs::parse(table(ObjectId([4; 32])), &graph).is_err());
        assert!(NamedRefs::parse(table(other), &graph).is_ok());
    }

    #[test]
    fn multi_ref_restore_publishes_neither_ref_at_readiness_cut_and_bounds_aliases() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "multi-cut").unwrap();
        let main = "main".parse().unwrap();
        let side = "side".parse().unwrap();
        let token = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let published = project.resume_snapshot(token.operation).unwrap();
        project
            .fork_snapshot(&side, &SnapshotSelector::Id(published.id))
            .unwrap();
        let bundle = t.path().join("refs.ravel");
        let receipt = project.write_ref_bundle(&main, &bundle).unwrap();
        assert_eq!(receipt.snapshots, 1);
        let cut = t.path().join("interrupted");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &bundle)
            .env("RAVEL_RESTORE_CUT_INTO", &cut)
            .env("RAVEL_RESTORE_CUT_REFS", "1")
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(71));
        assert!(!cut.join(METADATA).join("READY").exists());
        assert!(Project::open(&cut).is_err());
        assert!(Project::initialize(&cut, "multi-cut").is_err());
        let clean = t.path().join("recovered");
        restore_ref_bundle(&bundle, &clean).unwrap();
        let restored = Project::open(&clean).unwrap();
        assert_eq!(restored.snapshot_ref(&main).unwrap(), Some(published.id));
        assert_eq!(restored.snapshot_ref(&side).unwrap(), Some(published.id));
        for n in 2..=MAX_EXCHANGE_REFS {
            project
                .fork_snapshot(
                    &format!("alias-{n}").parse().unwrap(),
                    &SnapshotSelector::Id(published.id),
                )
                .unwrap();
        }
        assert_eq!(
            project.snapshot_refs(300).unwrap().len(),
            MAX_EXCHANGE_REFS + 1
        );
        let excess = t.path().join("too-many.ravel");
        assert!(project.write_ref_bundle(&main, &excess).is_err());
        assert!(!excess.exists());
        let alias: BranchName = "alias-2".parse().unwrap();
        let missing_child: BranchName = "alias".parse().unwrap();
        for names in [
            vec![alias.clone()],
            vec![main.clone(), main.clone()],
            vec![main.clone(), missing_child],
        ] {
            assert!(
                project
                    .write_selected_ref_bundle(&main, &names, &excess, true, None)
                    .is_err()
            );
            assert!(!excess.exists());
        }

        let selected = [alias.clone(), main.clone()];
        let output = t.path().join("selected.ravel");
        let receipt = project
            .write_selected_ref_bundle(&main, &selected, &output, true, None)
            .unwrap();
        assert_eq!(receipt.refs.len(), 2);
        assert_eq!(receipt.snapshots, 1);
        assert!(!receipt.refs.contains_key(side.as_str()));
        let reordered = t.path().join("reordered.ravel");
        project
            .write_selected_ref_bundle(
                &main,
                &[main.clone(), alias.clone()],
                &reordered,
                true,
                None,
            )
            .unwrap();
        assert_eq!(fs::read(&output).unwrap(), fs::read(&reordered).unwrap());

        let intent = project
            .prepare_snapshot(&alias, Some(published.id), &BTreeMap::new())
            .unwrap();
        let moved = project.resume_snapshot(intent.operation).unwrap();
        let delta = t.path().join("selected.delta");
        project
            .write_selected_ref_delta(
                &main,
                &selected,
                &output,
                &delta,
                delta::DeltaBudgets::default(),
            )
            .unwrap();

        // Use exact captured files after moving the source out of reach.
        fs::rename(&root, t.path().join("source-offline")).unwrap();
        let original_selection = t.path().join("original-selection");
        let recovered = restore_ref_bundle(&output, &original_selection).unwrap();
        assert_eq!(recovered.refs[alias.as_str()], published.id.to_string());
        let after = t.path().join("updated-selection");
        let recovered = restore_ref_delta(&output, &delta, &after).unwrap();
        assert_eq!(recovered.snapshots, 2);
        assert_eq!(recovered.refs.len(), 2);
        assert_eq!(recovered.refs[main.as_str()], published.id.to_string());
        assert_eq!(recovered.refs[alias.as_str()], moved.id.to_string());
        assert!(!recovered.refs.contains_key(side.as_str()));
    }

    #[test]
    fn killed_after_database_commit_cannot_expose_an_unpublished_project() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let p = Project::initialize(&root, "cut").unwrap();
        let branch = "main".parse().unwrap();
        let intent = p.prepare_snapshot(&branch, None, &BTreeMap::new()).unwrap();
        let published = p.resume_snapshot(intent.operation).unwrap();
        let bundle = t.path().join("cut.ravel");
        p.write_snapshot_bundle(&SnapshotSelector::Id(published.id), &bundle)
            .unwrap();
        let cut = t.path().join("interrupted");
        let exit = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &bundle)
            .env("RAVEL_RESTORE_CUT_INTO", &cut)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(71));
        assert!(!cut.join(METADATA).join("READY").exists());
        assert!(Project::open(&cut).is_err());
        assert!(Project::initialize(&cut, "cut").is_err());
        let clean = t.path().join("clean");
        restore_snapshot_bundle(&bundle, &clean, &branch).unwrap();
        assert_eq!(
            Project::open(&clean)
                .unwrap()
                .snapshot_ref(&branch)
                .unwrap(),
            Some(published.id)
        );
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod project_publication_directory_tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec};
    use std::process::Command;

    #[test]
    fn project_archive_admission_is_aggregate_exact_and_keeps_the_wire() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project_path = root.join("project");
        fs::create_dir(&project_path).unwrap();
        let project = Project::initialize(&project_path, "wide-archive-fixture").unwrap();
        let main = "main".parse().unwrap();
        for name in ["app", "library"] {
            let member = root.join(name);
            fs::create_dir(&member).unwrap();
            let repo = Repository::initialize(&member).unwrap();
            fs::write(member.join("same"), vec![42; 32 << 10]).unwrap();
            repo.stage_files(vec!["same".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                name.as_bytes().to_vec(),
            )
            .unwrap();
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let prepared = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap();
        let selection = SnapshotSelector::Id(snapshot.id);
        let secondary = "review".parse().unwrap();
        project.fork_snapshot(&secondary, &selection).unwrap();
        for compact in [false, true] {
            for refs in [false, true] {
                let at = |label: &str| root.join(format!("{label}-{compact}-{refs}"));
                let write = |path: &Path, budget| {
                    if refs {
                        project.write_ref_bundle_with_budget(&main, path, compact, budget)
                    } else {
                        project.write_snapshot_bundle_with_budget(&selection, path, compact, budget)
                    }
                };
                let read = |path: &Path, budget| {
                    if refs {
                        restore_ref_bundle_with_budget(&at("exact"), path, budget)
                    } else {
                        restore_snapshot_bundle_with_budget(&at("exact"), path, &main, budget)
                    }
                };
                let stock = write(&at("stock"), None).unwrap();
                assert!(stock.object_bytes >= 64 << 10);
                let exact = write(&at("exact"), Some(stock.object_bytes)).unwrap();
                assert_eq!(
                    fs::read(at("exact")).unwrap(),
                    fs::read(at("stock")).unwrap()
                );
                let tight = Some(stock.object_bytes - 1);
                assert!(write(&at("short-write"), tight).is_err());
                assert!(!at("short-write").exists());
                assert!(read(&at("short-read"), tight).is_err());
                assert!(!at("short-read").exists());
                let restored = read(&at("restored"), Some(stock.object_bytes)).unwrap();
                assert_eq!(restored.snapshot, exact.snapshot);
                assert_eq!(restored.refs, exact.refs);
                assert_eq!(restored.object_bytes, exact.object_bytes);
            }
        }
        assert!(archive_compact_limits(Some(u64::MAX)).is_err());
    }

    #[test]
    fn thin_project_archive_budgets_independently_bound_the_exact_base_and_target() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let member = root.join("member");
        let project_root = root.join("project");
        fs::create_dir(&member).unwrap();
        fs::create_dir(&project_root).unwrap();
        let repo = Repository::initialize(&member).unwrap();
        let project = Project::initialize(&project_root, "wide-thin").unwrap();
        let main = "main".parse().unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        let commit = |name: &str, payload: &[u8]| {
            fs::write(member.join(name), payload).unwrap();
            repo.stage_files(vec![name.parse().unwrap()]).unwrap();
            repo.commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                name.as_bytes().to_vec(),
            )
            .unwrap();
        };
        let selected = BTreeMap::from([("app".into(), crate::selector::Revision::Current)]);
        let update = |base| {
            let prepared = project.prepare_snapshot(&main, base, &selected).unwrap();
            project.resume_snapshot(prepared.operation).unwrap().id
        };
        commit("base", &[11; 2048]);
        let before = update(None);
        let base = root.join("base");
        let base_receipt = project.write_ref_bundle_compact(&main, &base).unwrap();
        let base_bytes = base_receipt.object_bytes;
        commit("target", &[99; 4096]);
        let after = update(Some(before));
        let target = root.join("target");
        let target_receipt = project.write_ref_bundle(&main, &target).unwrap();
        let target_bytes = target_receipt.object_bytes;
        assert!(target_bytes > base_bytes);
        let old = root.join("ordinary-thin");
        let thin = root.join("exact-thin");
        let file = root.join("file-thin");
        let deny = root.join("denied");
        let restored = root.join("restored");
        let match_both = delta::DeltaBudgets {
            base: Some(base_bytes),
            target: Some(target_bytes),
            base_objects: Some(base_receipt.objects),
            target_objects: Some(target_receipt.objects),
        };
        let short_base = delta::DeltaBudgets {
            base: Some(base_bytes - 1),
            ..match_both
        };
        let short_target = delta::DeltaBudgets {
            target: Some(target_bytes - 1),
            ..match_both
        };
        let short_base_objects = delta::DeltaBudgets {
            base_objects: Some(base_receipt.objects - 1),
            ..match_both
        };
        let short_target_objects = delta::DeltaBudgets {
            target_objects: Some(target_receipt.objects - 1),
            ..match_both
        };
        let insufficient = [
            short_base,
            short_target,
            short_base_objects,
            short_target_objects,
        ];
        for budget in insufficient {
            assert!(
                project
                    .write_ref_delta_with_budgets(&main, &base, &deny, budget)
                    .is_err()
            );
            assert!(delta::create_with_budgets(&base, &target, &deny, budget).is_err());
            assert!(!deny.exists());
        }
        project.write_ref_delta(&main, &base, &old).unwrap();
        let live = project
            .write_ref_delta_with_budgets(&main, &base, &thin, match_both)
            .unwrap();
        assert_eq!(fs::read(&old).unwrap(), fs::read(&thin).unwrap());
        let from_file = delta::create_with_budgets(&base, &target, &file, match_both).unwrap();
        assert_eq!(live.target_digest, from_file.target_digest);
        for budget in insufficient {
            assert!(delta::expand_with_budgets(&base, &thin, &deny, budget).is_err());
            assert!(restore_ref_delta_with_budgets(&base, &thin, &deny, budget).is_err());
            assert!(restore_ref_delta_with_packing(&base, &thin, &deny, budget, true).is_err());
            assert!(!deny.exists());
        }
        let replay = root.join("reconstructed-archive");
        delta::expand_with_budgets(&base, &file, &replay, match_both).unwrap();
        assert_eq!(fs::read(&target).unwrap(), fs::read(&replay).unwrap());
        let recovered =
            restore_ref_delta_with_budgets(&base, &thin, &restored, match_both).unwrap();
        assert_eq!(recovered.snapshot, after.to_string());
        assert_eq!(recovered.object_bytes, target_bytes);
        let packed_path = root.join("packed");
        let packed =
            restore_ref_delta_with_packing(&base, &thin, &packed_path, match_both, true).unwrap();
        assert_eq!(packed.refs, recovered.refs);
        assert_eq!(packed.objects, target_receipt.objects);
        assert_eq!(packed.packed_repositories[0].packs[0].entries, 2);
        let proof = crate::backup_verify::verify_project_ref_delta_with_packing(
            &base,
            &thin,
            Some(root),
            match_both,
            true,
        )
        .unwrap();
        assert_eq!(proof.snapshot, after.to_string());
        assert_eq!(proof.objects, packed.objects);
    }

    #[test]
    fn complete_project_publication_uses_final_component_bindings_and_never_replaces_an_occupant() {
        let t = tempfile::tempdir().unwrap();
        let project_dir = t.path().join("source-project");
        fs::create_dir(&project_dir).unwrap();
        let project = Project::initialize(&project_dir, "atomic-project").unwrap();
        let mut owners = Vec::new();
        for name in ["app", "dep"] {
            let root = t.path().join(name);
            fs::create_dir(&root).unwrap();
            let repo = Repository::initialize(&root).unwrap();
            fs::write(root.join("payload"), name.as_bytes()).unwrap();
            repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"A".to_vec(),
                    email: b"a@example.test".to_vec(),
                    seconds: 3,
                    offset_minutes: 0,
                },
                b"bound exact component".to_vec(),
            )
            .unwrap();
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
            owners.push(root);
        }
        let main = "main".parse().unwrap();
        let token = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        assert!(
            project
                .resume_snapshot_with_object_budget(token.operation, Some(2))
                .is_err()
        );
        assert!(project.snapshot_ref(&main).unwrap().is_none());
        let exact = project
            .resume_snapshot_with_object_budget(token.operation, Some(3))
            .unwrap();
        let archive = t.path().join("archive");
        let stock = project.write_ref_bundle(&main, &archive).unwrap();
        let exact_budget = ProjectArchiveBudget {
            payload_bytes: Some(stock.object_bytes),
            objects: Some(stock.objects),
        };
        let narrow = ProjectArchiveBudget {
            objects: Some(stock.objects - 1),
            ..exact_budget
        };
        let refused_write = t.path().join("refused-write");
        assert!(
            project
                .write_selected_ref_bundle_with_admission(&main, &[], &refused_write, true, narrow)
                .is_err()
        );
        assert!(!refused_write.exists());
        let compact_named = t.path().join("compact-named");
        project
            .write_ref_bundle_compact(&main, &compact_named)
            .unwrap();
        let exact_named = t.path().join("exact-named");
        project
            .write_selected_ref_bundle_with_admission(&main, &[], &exact_named, true, exact_budget)
            .unwrap();
        assert_eq!(
            fs::read(&exact_named).unwrap(),
            fs::read(&compact_named).unwrap()
        );
        let snapshot_archive = t.path().join("compact-snapshot");
        project
            .write_snapshot_bundle_compact(&SnapshotSelector::Id(exact.id), &snapshot_archive)
            .unwrap();
        for owner in owners {
            fs::rename(&owner, owner.with_extension("offline")).unwrap();
        }
        let output = t.path().join("output");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &archive)
            .env("RAVEL_RESTORE_CUT_INTO", &output)
            .env("RAVEL_RESTORE_CUT_REFS", "1")
            .env("RAVEL_PROJECT_RESTORE_DIRECTORY_CUT", "1")
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(73));
        assert!(!output.exists());
        for occupied in [false, true] {
            let error = restore_with(&archive, &output, None, None, None, || {
                fs::create_dir(&output).unwrap();
                if occupied {
                    fs::write(output.join("owner"), b"competing owner").unwrap();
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
            assert!(Project::open(&output).is_err());
            if occupied {
                assert_eq!(fs::read(output.join("owner")).unwrap(), b"competing owner");
                fs::remove_file(output.join("owner")).unwrap();
            } else {
                assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
            }
            fs::remove_dir(&output).unwrap();
        }
        let packed_cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &archive)
            .env("RAVEL_RESTORE_CUT_INTO", &output)
            .env("RAVEL_RESTORE_CUT_REFS", "1")
            .env("RAVEL_TEST_PROJECT_ARCHIVE_PACKED", "1")
            .env(
                "RAVEL_TEST_BUNDLE_CUT",
                "packed-project-archive-before-closure",
            )
            .status()
            .unwrap();
        assert_eq!(packed_cut.code(), Some(81));
        assert!(!output.exists());
        let corrupted = t.path().join("corrupt-footer");
        let mut wire = fs::read(&archive).unwrap();
        *wire.last_mut().unwrap() ^= 1;
        fs::write(&corrupted, wire).unwrap();
        assert!(
            restore_packed_archive(&corrupted, &output, None, None)
                .unwrap_err()
                .to_string()
                .contains("checksum")
        );
        assert!(!output.exists());
        assert!(restore_packed_archive(&archive, &output, None, Some(1)).is_err());
        assert!(!output.exists());
        for packed in [false, true] {
            assert!(
                restore_archive_with_admission(&exact_named, &output, None, packed, narrow)
                    .is_err()
            );
            assert!(!output.exists());
        }
        for (input, reference) in [
            (&archive, None),
            (&compact_named, None),
            (&snapshot_archive, Some(&main)),
        ] {
            let test = tempfile::tempdir_in(t.path()).unwrap();
            let packed = test.path().join("packed");
            let proof =
                restore_archive_with_admission(input, &packed, reference, true, exact_budget)
                    .unwrap();
            assert_eq!(proof.snapshot, exact.id.to_string());
            assert_eq!(proof.packed_repositories.len(), 2);
            assert!(proof.packed_repositories.iter().all(|row| {
                row.packs.len() == 1
                    && row.packs[0].entries == 1
                    && row.minimum_repository_schema == bundle::PACKED_RESTORE_SCHEMA
            }));
            let project = Project::open(&packed).unwrap();
            assert_eq!(project.snapshot_ref(&main).unwrap(), Some(exact.id));
            assert!(
                project
                    .verify_published_refs_with_object_budget(true, narrow.objects)
                    .is_err()
            );
            let checked = project
                .verify_published_refs_with_object_budget(true, exact_budget.objects)
                .unwrap();
            assert_eq!(
                checked.objects.commits + checked.objects.trees + checked.objects.blobs,
                stock.objects
            );

            let materialized = test.path().join("materialized");
            project
                .materialize_snapshot(&SnapshotSelector::Id(exact.id), &materialized)
                .unwrap();
            assert_eq!(fs::read(materialized.join("app/payload")).unwrap(), b"app");
            assert_eq!(fs::read(materialized.join("dep/payload")).unwrap(), b"dep");
        }
        restore_ref_bundle(&archive, &output).unwrap();
        let restored = Project::open(&output).unwrap();
        assert_eq!(restored.snapshot_ref(&main).unwrap(), Some(exact.id));
        let checkout = t.path().join("checkout");
        restored
            .materialize_snapshot(&SnapshotSelector::Id(exact.id), &checkout)
            .unwrap();
        assert_eq!(fs::read(checkout.join("app/payload")).unwrap(), b"app");
        assert_eq!(fs::read(checkout.join("dep/payload")).unwrap(), b"dep");
    }
}

#[cfg(test)]
mod wide_project_wire_holdout {
    use super::*;
    use crate::{format::Identity, project_manifest::Component, selector::Revision};

    // One real imported component plus independent small native repositories.
    // This constructs a valid archive fixture without running 27,648 separate
    // per-Project retention transactions on a benchmark-only source.
    #[test]
    #[ignore = "generate an independently restorable wide canonical Project header"]
    fn emit_wide_project_wire_fixture() {
        let Some(root) = std::env::var_os("RAVEL_WIRE_FIXTURE_ROOT") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        let real = Repository::open(&std::path::PathBuf::from(
            std::env::var_os("RAVEL_WIRE_SOURCE_REPO").unwrap(),
        ))
        .unwrap();
        let mut model = Manifest {
            schema: 1,
            id: Uuid::new_v4(),
            name: "wire-fixture".into(),
            required_pipeline: None,
            components: Vec::new(),
        };
        let mut pins = Vec::new();
        let mut bindings = BTreeMap::new();
        for n in 0..16u8 {
            let name = format!("component-{n:02}");
            let repo = if n == 0 {
                Repository::open(&real.info().root).unwrap()
            } else {
                let dir = root.join(&name);
                fs::create_dir(&dir).unwrap();
                let repo = Repository::initialize(&dir).unwrap();
                fs::write(dir.join("value"), [n; 64]).unwrap();
                repo.stage_files(vec!["value".parse().unwrap()]).unwrap();
                repo.commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Wire fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 100,
                        offset_minutes: 0,
                    },
                    b"fixed component payload".to_vec(),
                )
                .unwrap();
                repo
            };
            let resolved = repo.inspect_revision(&Revision::Current).unwrap();
            let id = Uuid::from_u128(u128::from(n) + 1);
            let repository = repo.info().id;
            model.components.push(Component {
                id,
                repository,
                name: name.clone(),
                mount: name,
                role: "source".into(),
                requires: if n == 0 {
                    Vec::new()
                } else {
                    vec![Uuid::from_u128(1)]
                },
                pipeline: None,
                deployment: None,
            });
            bindings.insert(id, (repository, repo.info().root.clone()));
            pins.push(Pin {
                component: id,
                repository,
                commit: resolved.id,
                tree: resolved.commit.root,
            });
        }
        model.normalize().unwrap();
        let id = model.identity().unwrap();
        let manifest = ManifestVersion {
            id,
            manifest: model,
        };
        let primary: BranchName = "main".parse().unwrap();
        let mut parent = None;
        let mut snapshots = Vec::new();
        for target in [("small", 4), ("wide", 1728)] {
            while snapshots.len() < target.1 {
                let value =
                    Snapshot::assemble(&manifest, parent.into_iter().collect(), pins.clone())
                        .unwrap();
                parent = Some(value.id);
                snapshots.push(value);
            }
            let header = Selection {
                project: manifest.manifest.id,
                manifests: BTreeMap::from([(
                    id,
                    ManifestVersion {
                        id,
                        manifest: manifest.manifest.clone(),
                    },
                )]),
                snapshots: snapshots.clone(),
                refs: Some(NamedRefs {
                    primary: primary.clone(),
                    heads: vec![(primary.clone(), parent.unwrap())],
                }),
            };
            let bytes = serde_json::to_vec(&header.header().unwrap()).unwrap();
            assert_eq!(bytes.len() >= 4 << 20, target.0 == "wide");
            let before = root.join(format!("{}.ravel", target.0));
            let report =
                write_bundle(&header, &bindings, &before, false, Default::default()).unwrap();
            assert_eq!(report.snapshots, target.1);
            println!("retained {} header bytes {}", target.0, bytes.len());
        }
    }
}
