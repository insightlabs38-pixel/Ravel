//! Versioned content-addressed Project S3 transfer without an archive-sized object.
use super::{
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    resume::{PartStage, ResumePin},
    *,
};
use crate::project_exchange::{
    BankWorkspaceScope, ComponentPathExport, ComponentProjection, PackedArchiveRepository,
    PackedComponentRecords, ProjectObjectTransfer, RemoteWorkspaceExport, RemoteWorkspaceSelection,
    SelectedComponent, export_banked_component_profile, export_banked_workspace,
    restore_component_projection, restore_packed_project_bank, restore_remote_project_bank,
    restore_streamed_packed_component, select_banked_component, select_banked_workspace,
    verify_project_bank_header,
};
use std::{cell::Cell, collections::VecDeque, io::Read};

/// Names an exact immutable bank, not authorization to update any remote ref.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct S3PinnedProjectBank {
    pub project: Uuid,
    #[serde(serialize_with = "serialize_bank_object_id")]
    pub snapshot: ObjectId,
    #[serde(serialize_with = "serialize_bank_object_id")]
    pub bank: ObjectId,
}

fn serialize_bank_object_id<S: serde::Serializer>(
    value: &ObjectId,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

#[derive(Clone, Copy, Default)]
pub struct S3PackedProjectOptions<'a> {
    pub resume_dir: Option<&'a Path>,
    /// A soft data-region target, not a new limit on a single Blob.
    pub pack_target_bytes: Option<u64>,
}

/// Verified progress from a whole packed receive. Intermediate repositories
/// are private. Only Published asserts that the destination is visible.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum PackedProjectProgress {
    Catalog {
        objects: usize,
        decoded_bytes: u64,
    },
    Metadata {
        repository: Uuid,
        checked: usize,
    },
    Blobs {
        repository: Uuid,
        checked: usize,
        total: usize,
    },
    Sealed {
        repository: Uuid,
    },
    Published {
        repositories: usize,
        objects: usize,
    },
}

/// Physical installation policy for one selected exact Project component.
#[derive(Clone, Copy, Default)]
pub struct S3ComponentCloneOptions<'a> {
    pub expected_snapshot: Option<ObjectId>,
    pub packed: bool,
    pub resume_dir: Option<&'a Path>,
    pub sparse_catalog: bool,
    /// Soft per-pack stored-data target; requires packed storage.
    pub pack_target_bytes: Option<u64>,
    /// Exact externally retained bank; must be paired with an exact Snapshot.
    pub bank: Option<ObjectId>,
}

struct ComponentPaths<'a> {
    paths: Option<&'a [crate::path::RepoPath]>,
    path_manifest: bool,
}

#[derive(Default)]
struct SparseBudget {
    objects: Cell<usize>,
    bytes: Cell<u64>,
    logical_bytes: Cell<u64>,
}

impl SparseBudget {
    fn reserve(&self, amount: u64) -> io::Result<()> {
        self.reserve_logical(amount)?;
        super::sparse::sparse_charge_bytes(&self.bytes, amount)
    }

    fn reserve_logical(&self, amount: u64) -> io::Result<()> {
        super::sparse::sparse_charge_object(&self.objects)?;
        super::sparse::sparse_charge_bytes(&self.logical_bytes, amount)
    }
}

#[derive(Default)]
struct WorkspaceDonors(BTreeMap<ObjectId, std::fs::File>);

impl WorkspaceDonors {
    const MIN_BYTES: u64 = 8 << 20;
    const MAX_FILES: usize = 8;

    fn copy(
        &mut self,
        id: ObjectId,
        size: u64,
        output: &mut std::fs::File,
        budget: &SparseBudget,
    ) -> io::Result<bool> {
        use std::io::{Seek, SeekFrom};
        let Some(file) = self.0.get_mut(&id) else {
            return Ok(false);
        };
        budget.reserve_logical(size)?;
        file.seek(SeekFrom::Start(0))?;
        if crate::pool::copy_hashed(file, output, size)? != id {
            return Err(invalid("verified private workspace donor payload changed"));
        }
        Ok(true)
    }

    fn retain(&mut self, id: ObjectId, size: u64, output: &std::fs::File) {
        if size >= Self::MIN_BYTES && self.0.len() < Self::MAX_FILES {
            // If retaining a descriptor is unavailable, the direct path remains valid.
            if let Ok(file) = output.try_clone() {
                self.0.insert(id, file);
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct ProjectFetchOptions<'a> {
    /// An independent stage pinned to the exact upstream Project bank.
    pub resume_dir: Option<&'a Path>,
    /// Favor provider request/byte savings over local verification work.
    pub reuse_local_metadata: bool,
}

mod paged;

const MAX_BANK_OBJECTS: usize = 131_072;
const MAX_WITNESS: usize = 1024;
const MAX_BANK_PARTS: usize = 65_536;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PartRecord {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u8,
    project: Uuid,
    snapshot: String,
    header: String,
    records: Vec<BankRecord>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BankRecord {
    id: String,
    kind: u8,
    bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PartRecord>,
}

enum Confirmation {
    Uploaded,
    ComparedBytes,
    PriorVersion,
}

struct Pending {
    id: ObjectId,
    kind: Kind,
    data: Vec<u8>,
    key: Key,
    previous: Option<BankRecord>,
}

fn charge_project_transfer(
    total: &mut u64,
    bytes: u64,
    budget_limit: Option<u64>,
) -> io::Result<()> {
    let Some(cap) = budget_limit else {
        return budget(total, bytes);
    };
    *total = total
        .checked_add(bytes)
        .filter(|n| *n <= cap)
        .ok_or_else(|| invalid("S3 Project bank exceeds its decoded byte budget"))?;
    Ok(())
}

impl Descriptor {
    fn row(&self, id: ObjectId, kind: Kind) -> io::Result<&BankRecord> {
        // Descriptor validation has established sorted, canonical hex identities.
        let text = id.to_string();
        self.records
            .binary_search_by(|row| row.id.cmp(&text))
            .ok()
            .map(|i| &self.records[i])
            .filter(|row| row.kind == kind as u8)
            .ok_or_else(|| invalid("S3 Project descriptor omits or misstates a selected object"))
    }

    fn inventory(
        &self,
        project: Uuid,
        snapshot: ObjectId,
        budget_limit: Option<u64>,
    ) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)> {
        let mut records = BTreeMap::new();
        let budget = self.validate(project, snapshot, budget_limit, |id, kind, _| {
            records.insert(id, kind);
        })?;
        Ok((records, budget))
    }

    fn validate<'a>(
        &'a self,
        project: Uuid,
        snapshot: ObjectId,
        budget_limit: Option<u64>,
        mut visit: impl FnMut(ObjectId, Kind, &'a BankRecord),
    ) -> io::Result<u64> {
        if !matches!(self.schema, 1..=4)
            || self.project != project
            || self.snapshot != snapshot.to_string()
            || self.header.is_empty()
            || self.header.len() > crate::project_exchange::MAX_HEADER
            || self.records.len()
                > if self.schema >= 3 {
                    paged::MAX_RECORDS
                } else {
                    MAX_BANK_OBJECTS
                }
        {
            return Err(invalid(
                "S3 Project object descriptor identity or limits differ",
            ));
        }
        let mut previous = None;
        let mut bytes = 0u64;
        let mut parts = 0;
        for row in &self.records {
            let (id, kind) = check_bank_row(row, self.schema, previous, &mut parts)?;
            charge_project_transfer(&mut bytes, row.bytes, budget_limit)?;
            visit(id, kind, row);
            previous = Some(id);
        }
        Ok(bytes)
    }
}

fn check_bank_row(
    row: &BankRecord,
    schema: u8,
    previous: Option<ObjectId>,
    parts: &mut usize,
) -> io::Result<(ObjectId, Kind)> {
    let id: ObjectId = row.id.parse().map_err(io::Error::other)?;
    let kind = Kind::try_from(row.kind).map_err(io::Error::other)?;
    if !matches!(kind, Kind::Blob | Kind::Tree | Kind::Commit)
        || previous.is_some_and(|old| old >= id)
        || row
            .etag
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.len() > MAX_WITNESS)
        || row
            .version
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.len() > MAX_WITNESS)
    {
        return Err(invalid("invalid S3 Project object descriptor row"));
    }
    if row.parts.is_empty() {
        if row.bytes > MAX_OBJECT as u64 {
            return Err(invalid("S3 Project row exceeds single-object limit"));
        }
    } else {
        if schema == 1
            || kind != Kind::Blob
            || row.bytes <= MAX_OBJECT as u64
            || row.bytes > MAX_TOTAL
            || row.etag.is_some()
            || row.version.is_some()
            || row.parts.len() as u64 != row.bytes.div_ceil(PART as u64)
        {
            return Err(invalid("invalid segmented S3 Project object descriptor"));
        }
        *parts += row.parts.len();
        if *parts > MAX_BANK_PARTS {
            return Err(invalid("S3 Project bank exceeds part count limit"));
        }
        let valid = |s: &str| !s.is_empty() && s.len() <= MAX_WITNESS;
        for part in &row.parts {
            let _: ObjectId = part.id.parse().map_err(io::Error::other)?;
            if part.etag.as_deref().is_some_and(|e| !valid(e))
                || part.version.as_deref().is_some_and(|v| !valid(v))
            {
                return Err(invalid("invalid S3 Project part witness"));
            }
        }
    }
    Ok((id, kind))
}

enum ExportCatalog<'a> {
    Ordinary(Descriptor, usize),
    Paged(paged::SelectedCatalog<'a>),
}

impl ExportCatalog<'_> {
    fn header(&self) -> &str {
        match self {
            Self::Ordinary(descriptor, _) => &descriptor.header,
            Self::Paged(catalog) => catalog.header(),
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Ordinary(_, size) => *size,
            Self::Paged(catalog) => catalog.read_bytes(),
        }
    }

    fn row(&self, id: ObjectId, kind: Kind) -> io::Result<std::borrow::Cow<'_, BankRecord>> {
        match self {
            Self::Ordinary(descriptor, _) => {
                descriptor.row(id, kind).map(std::borrow::Cow::Borrowed)
            }
            Self::Paged(catalog) => catalog.row(id, kind).map(std::borrow::Cow::Owned),
        }
    }
}

impl S3Remote {
    pub fn push_project(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_project_bank_with(project, source, branch, expected, || {})
    }

    pub fn push_project_with_paged_bank(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_project_bank_with_policy(project, source, branch, expected, 3, || {})
    }

    pub fn push_project_with_compact_catalog(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_project_bank_with_policy(project, source, branch, expected, 4, || {})
    }

    pub(super) fn push_project_bank_with(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        before_publish: impl FnOnce(),
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_project_bank_with_policy(project, source, branch, expected, 1, before_publish)
    }

    fn push_project_bank_with_policy(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        mut catalog_schema: u8,
        before_publish: impl FnOnce(),
    ) -> io::Result<ProjectExchangeReceipt> {
        let project_id = project.info().id;
        let old = self.read_project_ref(project_id, branch)?;
        let previous = old
            .as_ref()
            .map(|(row, _)| row.snapshot.parse::<ObjectId>())
            .transpose()
            .map_err(io::Error::other)?;
        if previous != expected {
            return Err(stale("S3 Project ref does not match the expected Snapshot"));
        }
        let target = project.resolve_snapshot(source)?.id;
        let plan = project.plan_remote_object_bank(target, expected)?;
        let mut receipt = plan.receipt;
        let mut earlier = BTreeMap::new();
        let mut previous_header = None;
        let mut previous_schema = 0;
        if let Some((row, _)) = &old {
            if let Some(bank) = &row.bank {
                let base = previous
                    .ok_or_else(|| invalid("S3 Project bank reference lost its Snapshot"))?;
                let descriptor = self.read_bank_descriptor(
                    bank.parse().map_err(io::Error::other)?,
                    project_id,
                    base,
                )?;
                previous_schema = descriptor.schema;
                catalog_schema = catalog_schema.max(previous_schema);
                previous_header = Some(descriptor.header);
                for record in descriptor.records {
                    earlier.insert(
                        record.id.parse::<ObjectId>().map_err(io::Error::other)?,
                        record,
                    );
                }
            } else if let Some(bundle) = &row.bundle {
                // Migration never treats a stray or unreadable v1 pointer as
                // an authority record for the new representation.
                let id: ObjectId = bundle.parse().map_err(io::Error::other)?;
                let key = self.transport.key(&format!("project-bundles/{id}"))?;
                let archive = self
                    .transport
                    .get(&key, MAX_OBJECT)?
                    .ok_or_else(|| missing("legacy S3 Project archive is missing"))?;
                if blob_id(&archive.bytes) != id {
                    return Err(invalid("legacy S3 Project archive digest changed"));
                }
                // Do not migrate a valid but differently bound archive.
                let scratch = tempfile::tempdir()?;
                let file = scratch.path().join("legacy.bundle");
                fs::write(&file, archive.bytes)?;
                restore_bound_snapshot(
                    &file,
                    &scratch.path().join("verified"),
                    branch,
                    project_id,
                    previous.ok_or_else(|| invalid("legacy S3 ref lacks its Snapshot"))?,
                )?;
            }
        }
        let prior_parts = earlier
            .values()
            .flat_map(|row| row.parts.iter())
            .map(|part| (part.id.as_str(), part))
            .collect::<BTreeMap<_, _>>();
        let same_snapshot = previous == Some(target) && previous_header.is_some();
        let upgrading_catalog =
            same_snapshot && catalog_schema >= 3 && catalog_schema > previous_schema;
        let reconcile = same_snapshot && !upgrading_catalog;
        let paged_bank = catalog_schema >= 3;
        let mode = match old {
            Some((_, version)) if version.e_tag.is_some() => PutMode::Update(version),
            Some(_) => return Err(invalid("S3 Project ref has no ETag for compare-and-swap")),
            None => PutMode::Create,
        };
        if !reconcile {
            self.transport.require_conditional_puts()?;
        }
        let header = String::from_utf8(plan.header).map_err(io::Error::other)?;
        if same_snapshot && previous_header.as_deref() != Some(header.as_str()) {
            return Err(invalid(
                "S3 Project bank does not name the exact local Snapshot header",
            ));
        }

        // Reject an inadmissible catalog before uploading any bodies. A
        // repeated ID across distinct member repositories consumes one row.
        let row_limit = if paged_bank {
            paged::MAX_RECORDS
        } else {
            MAX_BANK_OBJECTS
        };
        if receipt.objects > row_limit {
            let mut unique = std::collections::BTreeSet::new();
            for id in plan.groups.iter().flat_map(|group| group.records.keys()) {
                if unique.insert(*id) && unique.len() > row_limit {
                    return Err(invalid(if paged_bank {
                        "paged S3 Project inventory exceeds record limit"
                    } else {
                        "S3 Project inventory exceeds legacy record limit; use --paged-bank"
                    }));
                }
            }
        }

        let mut pending = Vec::new();
        let mut pending_bytes = 0usize;
        let mut seen: BTreeMap<ObjectId, (Kind, usize)> = BTreeMap::new();
        let mut admitted = BTreeMap::new();
        let mut transferred = ProjectObjectTransfer::default();
        for group in plan.groups {
            for (id, kind) in group.records {
                if let Some(&(prior_kind, len)) = seen.get(&id) {
                    if prior_kind != kind {
                        return Err(invalid("Project bank uses one ID as multiple kinds"));
                    }
                    charge_project_transfer(
                        &mut receipt.object_bytes,
                        len as u64,
                        self.project_byte_budget,
                    )?;
                    continue;
                }
                let previous = earlier.get(&id).cloned();
                if reconcile && previous.is_none() {
                    return Err(invalid("S3 Project ref lacks a required inventory row"));
                }
                let blob_length = if kind == Kind::Blob {
                    group.source.pool().blob_length(id)?
                } else {
                    0
                };
                if blob_length > MAX_OBJECT as u64 {
                    if blob_length > self.segmented_blob_budget() {
                        return Err(invalid("S3 Project Blob exceeds segmented transfer limit"));
                    }
                    if previous.as_ref().is_some_and(|old| {
                        old.kind != kind as u8 || old.bytes != blob_length || old.parts.is_empty()
                    }) {
                        return Err(invalid(
                            "prior segmented Project object differs from native identity",
                        ));
                    }
                    let len = blob_length as usize;
                    charge_project_transfer(
                        &mut receipt.object_bytes,
                        len as u64,
                        self.project_byte_budget,
                    )?;
                    self.confirm_project_records(
                        std::mem::take(&mut pending),
                        &mut admitted,
                        &mut transferred,
                    )?;
                    pending_bytes = 0;
                    let row = self.confirm_segmented_blob(
                        &group.source,
                        (id, blob_length),
                        previous.as_ref(),
                        &prior_parts,
                        &mut transferred,
                    )?;
                    admitted.insert(id, row);
                    seen.insert(id, (kind, len));
                    continue;
                }
                let data = if kind == Kind::Blob {
                    let mut data = Vec::with_capacity(blob_length as usize);
                    group
                        .source
                        .pool()
                        .copy_blob_sized(id, blob_length, &mut data)?;
                    data
                } else {
                    encode_object(&group.source, id, kind)?
                };
                let len = data.len();
                charge_project_transfer(
                    &mut receipt.object_bytes,
                    len as u64,
                    self.project_byte_budget,
                )?;
                if !pending.is_empty()
                    && (pending.len() == TRANSFER_BATCH_OBJECTS
                        || pending_bytes + len > TRANSFER_BATCH_BYTES)
                {
                    self.confirm_project_records(
                        std::mem::take(&mut pending),
                        &mut admitted,
                        &mut transferred,
                    )?;
                    pending_bytes = 0;
                }
                let key = self.transport.key(&format!("objects/{id}"))?;
                pending.push(Pending {
                    id,
                    kind,
                    data,
                    key,
                    previous,
                });
                pending_bytes += len;
                seen.insert(id, (kind, len));
            }
        }
        self.confirm_project_records(pending, &mut admitted, &mut transferred)?;
        if same_snapshot && admitted.len() != earlier.len() {
            return Err(invalid(
                "S3 Project bank lists objects outside the local exact closure",
            ));
        }
        receipt.object_transfer = Some(transferred);
        if !reconcile {
            let descriptor = Descriptor {
                schema: if paged_bank {
                    catalog_schema
                } else if admitted.values().any(|row| !row.parts.is_empty()) {
                    2
                } else {
                    1
                },
                project: project_id,
                snapshot: target.to_string(),
                header,
                records: admitted.into_values().collect(),
            };
            descriptor.validate(project_id, target, self.project_byte_budget, |_, _, _| {})?;
            let bank = if paged_bank {
                self.publish_paged_descriptor(descriptor, catalog_schema == 4)?
            } else {
                self.publish_bank_root(encode(&descriptor)?)?
            };
            let pointer = self
                .transport
                .key(&format!("projects/{project_id}/refs/{}", branch.as_str()))?;
            let row = ProjectRef {
                generation: Uuid::new_v4(),
                project: project_id,
                snapshot: target.to_string(),
                bundle: None,
                bank: Some(bank.to_string()),
            };
            before_publish();
            self.transport.put(&pointer, encode(&row)?, mode)?;
        }
        Ok(receipt)
    }

    fn confirm_project_records(
        &self,
        pending: Vec<Pending>,
        admitted: &mut BTreeMap<ObjectId, BankRecord>,
        receipt: &mut ProjectObjectTransfer,
    ) -> io::Result<()> {
        let results = self
            .transport
            .runtime
            .block_on(futures_util::future::join_all(
                pending
                    .into_iter()
                    .map(|pending| self.confirm_project_record(pending)),
            ));
        for result in results {
            let (id, row, method) = result?;
            match method {
                Confirmation::Uploaded => {
                    receipt.copied_records += 1;
                    receipt.copied_bytes += row.bytes;
                    receipt.provider_object_read_bytes += row.bytes;
                }
                Confirmation::ComparedBytes => {
                    receipt.verified_reused_records += 1;
                    receipt.verified_reused_bytes += row.bytes;
                    receipt.provider_object_read_bytes += row.bytes;
                }
                Confirmation::PriorVersion => {
                    receipt.verified_reused_records += 1;
                    receipt.verified_reused_bytes += row.bytes;
                    receipt.provider_head_reuses += 1;
                }
            }
            admitted.insert(id, row);
        }
        Ok(())
    }

    async fn confirm_project_record(
        &self,
        item: Pending,
    ) -> io::Result<(ObjectId, BankRecord, Confirmation)> {
        let Pending {
            id,
            kind,
            data,
            key,
            previous,
        } = item;
        let length = data.len();
        if let Some(old) = previous.as_ref() {
            if old.kind != kind as u8 || old.bytes != length as u64 || !old.parts.is_empty() {
                return Err(invalid(
                    "prior Project object receipt differs from native identity",
                ));
            }
            if old.etag.is_some() {
                match self.transport.store.head(&key).await {
                    Ok(meta)
                        if meta.e_tag == old.etag
                            && meta.version == old.version
                            && meta.size == old.bytes =>
                    {
                        return Ok((id, old.clone(), Confirmation::PriorVersion));
                    }
                    Err(object_store::Error::NotFound { .. }) => {
                        return Err(invalid(
                            "prior S3 Project object receipt names a missing record",
                        ));
                    }
                    _ => (), // no supported/matching witness: verify the actual data
                }
            }
        }
        let (version, written) = match self
            .transport
            .compare_exact(
                &key,
                &data,
                "S3 Project object differs from its local verified bytes",
            )
            .await?
        {
            Some(version) => (version, false),
            None if previous.is_some() => {
                return Err(invalid("prior S3 Project object is missing"));
            }
            None => {
                let payload = object_store::PutPayload::from(data);
                let [local] = payload.as_ref() else {
                    return Err(invalid("local Project upload is not a single byte buffer"));
                };
                let written = match self
                    .transport
                    .put_async(&key, payload.clone(), PutMode::Create)
                    .await
                {
                    Ok(()) => true,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
                    Err(error) => return Err(error),
                };
                let readback = self
                    .transport
                    .compare_exact(
                        &key,
                        local.as_ref(),
                        "S3 Project object differs from its local verified bytes",
                    )
                    .await?
                    .ok_or_else(|| {
                        missing("S3 Project object disappeared before exact readback")
                    })?;
                (readback, written)
            }
        };
        let witness = |e: Option<String>| e.filter(|s| !s.is_empty() && s.len() <= MAX_WITNESS);
        let row = BankRecord {
            id: id.to_string(),
            kind: kind as u8,
            bytes: length as u64,
            etag: witness(version.e_tag),
            version: witness(version.version),
            parts: Vec::new(),
        };
        Ok((
            id,
            row,
            if written {
                Confirmation::Uploaded
            } else {
                Confirmation::ComparedBytes
            },
        ))
    }

    pub(super) fn part_key(&self, id: ObjectId) -> io::Result<Key> {
        self.transport.key(&format!("project-object-parts/v1/{id}"))
    }

    fn confirm_segmented_blob(
        &self,
        source: &Repository,
        (id, length): (ObjectId, u64),
        previous: Option<&BankRecord>,
        prior_parts: &BTreeMap<&str, &PartRecord>,
        all: &mut ProjectObjectTransfer,
    ) -> io::Result<BankRecord> {
        let mut parts = Vec::new();
        let mut copied = 0;
        let mut compared = 0;
        let mut heads = 0;
        let mut remaining = length;
        // Each staged part is itself immutable and verified. A late source
        // error can leave unreferenced parts, never a descriptor or a ref.
        let mut put_part = |data: Vec<u8>| -> io::Result<()> {
            let bytes = data.len() as u64;
            let part = blob_id(&data);
            let part_name = part.to_string();
            let prior = if let Some(row) = previous {
                let old = row
                    .parts
                    .get(parts.len())
                    .ok_or_else(|| invalid("prior Project Blob ran out of declared parts"))?;
                if old.id != part_name {
                    return Err(invalid("prior Project Blob part identity differs"));
                }
                Some(old)
            } else {
                prior_parts.get(part_name.as_str()).copied()
            }
            .map(|old| BankRecord {
                id: old.id.clone(),
                kind: Kind::Blob as u8,
                bytes,
                etag: old.etag.clone(),
                version: old.version.clone(),
                parts: Vec::new(),
            });
            let (_, result, method) =
                self.transport
                    .runtime
                    .block_on(self.confirm_project_record(Pending {
                        id: part,
                        kind: Kind::Blob,
                        data,
                        key: self.part_key(part)?,
                        previous: prior,
                    }))?;
            match method {
                Confirmation::Uploaded => {
                    copied += bytes;
                    compared += bytes;
                }
                Confirmation::ComparedBytes => compared += bytes,
                Confirmation::PriorVersion => heads += 1,
            }
            remaining = remaining
                .checked_sub(bytes)
                .ok_or_else(|| invalid("segmented Blob exceeded declared length"))?;
            parts.push(PartRecord {
                id: result.id,
                etag: result.etag,
                version: result.version,
            });
            Ok(())
        };
        let mut dest = PartWriter::new(&mut put_part);
        source.pool().copy_blob_sized(id, length, &mut dest)?;
        dest.finish()?;
        if remaining != 0 || parts.len() as u64 != length.div_ceil(PART as u64) {
            return Err(invalid("segmented Blob did not fill its declared length"));
        }
        if copied == 0 {
            all.verified_reused_records += 1;
            all.verified_reused_bytes += length;
        } else {
            all.copied_records += 1;
            all.copied_bytes += copied;
            all.verified_reused_bytes += length - copied;
        }
        all.provider_object_read_bytes += compared;
        all.provider_head_reuses += heads;
        Ok(BankRecord {
            id: id.to_string(),
            kind: Kind::Blob as u8,
            bytes: length,
            etag: None,
            version: None,
            parts,
        })
    }

    fn stream_project_parts(
        &self,
        row: &BankRecord,
        mut consume: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut remaining = row.bytes;
        for part in &row.parts {
            let id = part.id.parse().map_err(io::Error::other)?;
            let length = remaining.min(PART as u64);
            if length == 0 {
                return Err(invalid("segmented Blob has an extra part"));
            }
            if !self.transport.stream_export_blob(
                &self.part_key(id)?,
                id,
                Some(length),
                |_| Ok(()),
                &mut consume,
            )? {
                return Err(missing("S3 Project Blob part is missing"));
            }
            remaining -= length;
        }
        if remaining != 0 {
            return Err(invalid("segmented Blob has an incomplete size"));
        }
        Ok(())
    }

    fn publish_bank_root(&self, payload: Vec<u8>) -> io::Result<ObjectId> {
        if payload.len() > MAX_OBJECT {
            return Err(invalid("S3 Project descriptor exceeds control byte limit"));
        }
        let bank = blob_id(&payload);
        let key = self
            .transport
            .key(&format!("project-object-banks/{bank}"))?;
        self.transport.confirm_batch(vec![(key, payload)], false)?;
        Ok(bank)
    }

    fn read_bank_descriptor(
        &self,
        bank: ObjectId,
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<Descriptor> {
        let (descriptor, _) = self.decode_bank_descriptor(bank, project, snapshot)?;
        descriptor.validate(project, snapshot, self.project_byte_budget, |_, _, _| {})?;
        verify_project_bank_header(descriptor.header.as_bytes(), project, snapshot)?;
        Ok(descriptor)
    }

    fn load_bank_descriptor(
        &self,
        bank: ObjectId,
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<(Descriptor, usize)> {
        let (descriptor, bytes) = self.decode_bank_descriptor(bank, project, snapshot)?;
        // Description and sparse reads use their own bounded control and
        // selected-body budgets. Sibling payload totals grant no authority.
        descriptor.validate(project, snapshot, Some(u64::MAX), |_, _, _| {})?;
        Ok((descriptor, bytes))
    }

    fn fetch_bank_root(&self, bank: ObjectId) -> io::Result<ObjectData> {
        let key = self
            .transport
            .key(&format!("project-object-banks/{bank}"))?;
        let raw = self
            .transport
            .get(&key, MAX_OBJECT)?
            .ok_or_else(|| missing("S3 Project object bank is missing"))?;
        if blob_id(&raw.bytes) != bank {
            return Err(invalid("S3 Project bank descriptor digest changed"));
        }
        Ok(raw)
    }

    fn decode_ordinary_bank(&self, bytes: &[u8]) -> io::Result<Descriptor> {
        let ordinary: Descriptor = decode(bytes)?;
        if !matches!(ordinary.schema, 1 | 2) {
            return Err(invalid("unsupported monolithic Project bank format"));
        }
        self.check_bank_profile(&ordinary)?;
        Ok(ordinary)
    }

    fn check_bank_profile(&self, descriptor: &Descriptor) -> io::Result<()> {
        if descriptor
            .records
            .iter()
            .any(|row| !row.parts.is_empty() && row.bytes > self.segmented_blob_budget())
        {
            return Err(invalid("Project bank exceeds the remote Blob profile"));
        }
        Ok(())
    }

    // Digest and wire canonicality are checked here. Consumers must run
    // typed validation before consulting the inventory or writing a stage.
    fn decode_bank_descriptor(
        &self,
        bank: ObjectId,
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<(Descriptor, usize)> {
        let raw = self.fetch_bank_root(bank)?;
        if paged::is_paged(&raw.bytes) {
            let (descriptor, size) = self.read_paged_descriptor(&raw.bytes, project, snapshot)?;
            self.check_bank_profile(&descriptor)?;
            Ok((descriptor, size))
        } else {
            Ok((self.decode_ordinary_bank(&raw.bytes)?, raw.bytes.len()))
        }
    }

    fn load_path_export_catalog(
        &self,
        bank: ObjectId,
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<ExportCatalog<'_>> {
        let raw = self.fetch_bank_root(bank)?;
        if paged::is_paged(&raw.bytes) {
            Ok(ExportCatalog::Paged(paged::SelectedCatalog::open(
                self, &raw.bytes, project, snapshot,
            )?))
        } else {
            let descriptor = self.decode_ordinary_bank(&raw.bytes)?;
            descriptor.validate(project, snapshot, Some(u64::MAX), |_, _, _| {})?;
            Ok(ExportCatalog::Ordinary(descriptor, raw.bytes.len()))
        }
    }

    fn selected_bank_head(
        &self,
        project: Uuid,
        reference: &BranchName,
        expected: Option<ObjectId>,
        operation: &str,
    ) -> io::Result<(ObjectId, ObjectId)> {
        let (head, _) = self
            .read_project_ref(project, reference)?
            .ok_or_else(|| missing("S3 Project ref does not exist"))?;
        let snapshot = head.snapshot.parse().map_err(io::Error::other)?;
        crate::project_exchange::require_remote_project_snapshot(snapshot, expected)?;
        let bank = head.bank.ok_or_else(|| io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{operation} requires an object-bank ref; republish the exact Snapshot to migrate its legacy archive"),
        ))?.parse().map_err(io::Error::other)?;
        Ok((snapshot, bank))
    }

    /// Fetch a pinned S3 Project history into existing native component pools.
    /// The provider is read-only and the Project's published refs stay put.
    pub fn fetch_project(
        &self,
        project: &Project,
        branch: &BranchName,
        tracking: &BranchName,
        expected_snapshot: ObjectId,
        expected_tracking: Option<ObjectId>,
    ) -> io::Result<crate::project_exchange::ProjectFetchReceipt> {
        self.fetch_project_with_options(
            project,
            branch,
            tracking,
            expected_snapshot,
            expected_tracking,
            ProjectFetchOptions::default(),
        )
        .map(|(receipt, _)| receipt)
    }

    /// Reuse verified, exact-bank staged parts on an interrupted Project fetch.
    pub fn fetch_project_resuming(
        &self,
        project: &Project,
        branch: &BranchName,
        tracking: &BranchName,
        expected_snapshot: ObjectId,
        expected_tracking: Option<ObjectId>,
        resume_dir: &Path,
    ) -> io::Result<(
        crate::project_exchange::ProjectFetchReceipt,
        ResumePartStats,
    )> {
        let (receipt, stats) = self.fetch_project_with_options(
            project,
            branch,
            tracking,
            expected_snapshot,
            expected_tracking,
            ProjectFetchOptions {
                resume_dir: Some(resume_dir),
                ..Default::default()
            },
        )?;
        let stats = stats.ok_or_else(|| invalid("missing S3 Project fetch resume evidence"))?;
        Ok((receipt, stats))
    }

    /// Apply optional checked part and local metadata reuse to an exact receive.
    pub fn fetch_project_with_options(
        &self,
        project: &Project,
        branch: &BranchName,
        tracking: &BranchName,
        expected_snapshot: ObjectId,
        expected_tracking: Option<ObjectId>,
        options: ProjectFetchOptions<'_>,
    ) -> io::Result<(
        crate::project_exchange::ProjectFetchReceipt,
        Option<ResumePartStats>,
    )> {
        use crate::project_exchange::{ProjectFetchProvider, ProjectReceivePlan};
        use crate::snapshots::{TrackingExpectation, TrackingSource};
        let id = project.info().id;
        let source = TrackingSource {
            remote: self.id,
            branch: branch.clone(),
        };
        let request = TrackingExpectation {
            name: tracking,
            expected: expected_tracking,
            source: &source,
        };
        project.tracking_bindings(&request)?;
        let (snapshot, bank) =
            self.selected_bank_head(id, branch, Some(expected_snapshot), "Project fetch")?;
        let (descriptor, descriptor_bytes) = self.decode_bank_descriptor(bank, id, snapshot)?;
        let (expected, _) = descriptor.inventory(id, snapshot, self.project_byte_budget)?;
        let plan =
            ProjectReceivePlan::new(project, &request, descriptor.header.as_bytes(), snapshot)?;

        let cache = options
            .resume_dir
            .map(|path| {
                plan.check_scratch(|owned| super::resume::require_independent_paths(owned, path))?;
                PartStage::open(
                    path,
                    &ResumePin::new(self.id, id, snapshot, bank),
                    self.resume_budget,
                )
            })
            .transpose()?;

        // Native metadata establishes the exact typed closure before any live
        // pool is touched. Unchanged Blob bodies never enter this stage.
        let stage = tempfile::tempdir()?;
        let metadata = crate::pool::LoosePool::open(stage.path())?;
        let mut provider = ProjectFetchProvider {
            descriptor_bytes: descriptor_bytes as u64,
            ..Default::default()
        };
        let donors = if options.reuse_local_metadata {
            plan.metadata_donors()
        } else {
            Vec::new()
        };
        let mut routes = BTreeMap::new();
        metadata.populate_provisional(|population| {
            let mut missing = Vec::new();
            for row in descriptor
                .records
                .iter()
                .filter(|row| row.kind != Kind::Blob as u8)
            {
                let id = row.id.parse().map_err(io::Error::other)?;
                let kind = Kind::try_from(row.kind).map_err(io::Error::other)?;
                if row.bytes > crate::bundle::MAX_METADATA {
                    return Err(invalid(
                        "provider metadata descriptor exceeds its decoded limit",
                    ));
                }
                // Any donor miss or damage returns to the ordinary GET
                // path. The particular bound destination still receives the
                // full independent typed-closure and pin checks.
                let local = donors.iter().enumerate().find_map(|(index, pool)| {
                    pool.get_metadata(id, kind)
                        .ok()
                        .map(|object| (index, object))
                });
                if let Some((index, local)) = local {
                    let encoded = local.canonical().map_err(io::Error::other)?;
                    if encoded.len() as u64 != row.bytes {
                        return Err(invalid(
                            "provider metadata descriptor differs from verified local record",
                        ));
                    }
                    routes.insert(id, (index, kind));
                    provider.reused_metadata_objects += 1;
                    provider.reused_metadata_bytes += row.bytes;
                } else {
                    provider.metadata_objects += 1;
                    provider.metadata_bytes += row.bytes;
                    missing.push(row);
                }
            }
            self.install_bank_rows(population, missing.into_iter(), None)
        })?;
        let read_metadata = |id, kind| {
            if let Some(&(index, declared)) = routes.get(&id) {
                if declared != kind {
                    return Err(invalid("local metadata route uses the wrong object kind"));
                }
                donors[index].get_metadata(id, kind)
            } else {
                metadata.get_metadata(id, kind)
            }
        };
        let inventory = if routes.is_empty() {
            plan.inventory(&metadata, Some(&expected))?
        } else {
            plan.inventory_from_sources(&expected, read_metadata)?
        };
        let mut receipt = plan.receive_with_budget(
            inventory,
            self.project_byte_budget,
            |target, missing, remaining| {
                let mut population = target.record_population();
                let mut bytes = 0;
                let mut blobs = Vec::new();
                for &(id, kind) in missing {
                    let row = descriptor.row(id, kind)?;
                    charge_project_transfer(&mut bytes, row.bytes, remaining)?;
                    if kind == Kind::Blob {
                        provider.blob_objects += 1;
                        if cache.is_none() || row.parts.is_empty() {
                            provider.blob_bytes += row.bytes;
                        }
                        blobs.push(row);
                    } else {
                        population.put_metadata(&read_metadata(id, kind)?, id)?;
                    }
                }
                self.install_bank_rows(&mut population, blobs.into_iter(), cache.as_ref())?;
                Ok(bytes)
            },
            || {},
        )?;
        let stats = cache.as_ref().map(PartStage::stats);
        if let Some(stats) = stats {
            provider.blob_bytes += stats.fetched_bytes;
            provider.reused_part_bytes = stats.reused_bytes;
        }
        receipt.provider = Some(provider);
        Ok((receipt, stats))
    }

    /// Capture a named Project's exact immutable bank and authenticated
    /// Snapshot header. This does not read payload bodies or grant push authority.
    pub fn pin_project_bank(
        &self,
        project: Uuid,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<S3PinnedProjectBank> {
        let (snapshot, bank) =
            self.selected_bank_head(project, branch, expected, "Project bank pin")?;
        self.load_path_export_catalog(bank, project, snapshot)?;
        Ok(S3PinnedProjectBank {
            project,
            snapshot,
            bank,
        })
    }

    /// Restore retained Project objects from a bank even with no remote refs.
    /// The immutable descriptor and every required body must verify exactly.
    pub fn clone_pinned_project_bank(
        &self,
        pin: S3PinnedProjectBank,
        into: &Path,
        reference: &BranchName,
        resume_dir: Option<&Path>,
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        self.restore_project_object_bank(
            pin.bank,
            pin.project,
            pin.snapshot,
            into,
            reference,
            resume_dir,
        )
    }

    /// Restore a complete Project with independent, packed repository pools.
    /// The caller must pin the Snapshot even when resolving a named ref.
    pub fn clone_packed_project(
        &self,
        exact: (Uuid, ObjectId),
        branch: &BranchName,
        bank: Option<ObjectId>,
        destination: (&Path, &BranchName),
        resume_dir: Option<&Path>,
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        self.clone_packed_project_with_progress(
            exact,
            branch,
            bank,
            destination,
            resume_dir,
            |_| {},
        )
    }

    /// Report checked local state while streaming a packed Project. Reporting
    /// never substitutes for final exact closure and atomic publication.
    pub fn clone_packed_project_with_progress(
        &self,
        (project, snapshot): (Uuid, ObjectId),
        branch: &BranchName,
        bank: Option<ObjectId>,
        (into, reference): (&Path, &BranchName),
        resume_dir: Option<&Path>,
        progress: impl FnMut(PackedProjectProgress),
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        self.clone_packed_project_with_options(
            (project, snapshot),
            branch,
            bank,
            (into, reference),
            S3PackedProjectOptions {
                resume_dir,
                pack_target_bytes: None,
            },
            progress,
        )
    }

    pub fn clone_packed_project_with_options(
        &self,
        (project, snapshot): (Uuid, ObjectId),
        branch: &BranchName,
        bank: Option<ObjectId>,
        (into, reference): (&Path, &BranchName),
        options: S3PackedProjectOptions<'_>,
        progress: impl FnMut(PackedProjectProgress),
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        let S3PackedProjectOptions {
            resume_dir,
            pack_target_bytes,
        } = options;
        if pack_target_bytes.is_some_and(|n| !(1..=crate::blob_pack::MAX_BYTES).contains(&n)) {
            return Err(invalid(
                "packed Project data target must be positive and at most 16 GiB",
            ));
        }
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "S3 Project destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let bank = match bank {
            Some(bank) => bank,
            None => {
                self.selected_bank_head(project, branch, Some(snapshot), "packed Project clone")?
                    .1
            }
        };
        if let Some(path) = resume_dir {
            super::resume::require_independent_paths(into, path)?;
        }
        let descriptor = self.read_bank_descriptor(bank, project, snapshot)?;
        let (expected, decoded_bytes) =
            descriptor.inventory(project, snapshot, self.project_byte_budget)?;
        let mut progress = progress;
        progress(PackedProjectProgress::Catalog {
            objects: expected.len(),
            decoded_bytes,
        });
        let cache = resume_dir
            .map(|path| {
                PartStage::open(
                    path,
                    &ResumePin::new(self.id, project, snapshot, bank),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let mut packed_repositories = Vec::new();
        let mut result = restore_packed_project_bank(
            descriptor.header.as_bytes(),
            (project, snapshot),
            (into, reference),
            &expected,
            self.project_byte_budget,
            |repo, roots, remaining| {
                let repository = repo.info().id;
                let mut checked = 0;
                progress(PackedProjectProgress::Metadata {
                    repository,
                    checked,
                });
                let mut metadata = crate::pool::MetadataIngest::new(repo.pool())?;
                let (records, bytes) = repo.pool().populate_provisional(|population| {
                    self.fetch_bank_metadata_into(
                        |id, kind| Ok(descriptor.row(id, kind)?.bytes),
                        roots,
                        Some(remaining),
                        |id, object| {
                            match metadata.store(object)? {
                                Some(observed) if observed == id => (),
                                Some(_) => {
                                    return Err(invalid(
                                        "packed Project metadata identity differs",
                                    ));
                                }
                                None => install_component_metadata(population, id, object)?,
                            }
                            checked += 1;
                            if checked % 4096 == 0 {
                                progress(PackedProjectProgress::Metadata {
                                    repository,
                                    checked,
                                });
                            }
                            Ok(())
                        },
                    )
                })?;
                let metadata = metadata.install(repo.pool())?;
                let blobs = records
                    .iter()
                    .filter(|(_, kind)| **kind == Kind::Blob)
                    .map(|(&id, &kind)| descriptor.row(id, kind))
                    .collect::<io::Result<Vec<_>>>()?;
                let packs = if !blobs.is_empty() {
                    let mut checked = 0;
                    let total = blobs.len();
                    progress(PackedProjectProgress::Blobs {
                        repository,
                        checked,
                        total,
                    });
                    let mut writer = crate::pack_catalog::RestorePackSeries::new(
                        repo.pool().root(),
                        pack_target_bytes,
                    )?;
                    self.install_bank_rows_with_progress(
                        BankInstall::PackedSeries(&mut writer),
                        blobs.into_iter(),
                        cache.as_ref(),
                        || {
                            checked += 1;
                            if checked % 4096 == 0 || checked == total {
                                progress(PackedProjectProgress::Blobs {
                                    repository,
                                    checked,
                                    total,
                                });
                            }
                        },
                    )?;
                    writer.finish()?
                } else {
                    Vec::new()
                };
                if metadata.is_some() || !packs.is_empty() {
                    let minimum_repository_schema =
                        bundle::fence_reader_with_layout(repo, metadata.as_ref())?;
                    if !packs.is_empty() && (packs.len() > 1 || pack_target_bytes.is_some()) {
                        packed_repositories.push(PackedArchiveRepository {
                            repository,
                            packs,
                            minimum_repository_schema,
                        });
                    }
                }
                progress(PackedProjectProgress::Sealed { repository });
                Ok((records, bytes))
            },
        )?;
        result.packed_repositories = packed_repositories;
        progress(PackedProjectProgress::Published {
            repositories: result.repositories,
            objects: result.objects,
        });
        Ok((result, cache.as_ref().map(PartStage::stats)))
    }

    /// Verify the exact Project head metadata without downloading component objects.
    pub fn describe_project(
        &self,
        project: Uuid,
        reference: &BranchName,
    ) -> io::Result<crate::project_exchange::RemoteProjectInventory> {
        let (snapshot, bank) =
            self.selected_bank_head(project, reference, None, "Project describe")?;
        let (descriptor, _) = self.load_bank_descriptor(bank, project, snapshot)?;
        crate::project_exchange::inspect_banked_project(
            descriptor.header.as_bytes(),
            project,
            snapshot,
        )
    }

    /// Read only the selected paths of one exact published Project component.
    /// Returns selected object bytes and the separate authenticated descriptor bytes.
    pub fn export_project_paths(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        paths: &[crate::path::RepoPath],
        into: &Path,
    ) -> io::Result<(ComponentPathExport, u64, usize)> {
        self.export_project_paths_at(project, reference, name, paths, None, into)
    }

    /// Export selected paths only when the observed ref matches the optional Snapshot.
    pub fn export_project_paths_at(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<(ComponentPathExport, u64, usize)> {
        let (snapshot, bank) =
            self.selected_bank_head(project, reference, expected, "path export")?;
        let catalog = self.load_path_export_catalog(bank, project, snapshot)?;
        let selected =
            select_banked_component(catalog.header().as_bytes(), project, snapshot, name)?;
        let budget = SparseBudget::default();
        let result = self.export_project_component(
            |id, kind| catalog.row(id, kind),
            &budget,
            selected,
            ComponentPaths {
                paths: Some(paths),
                path_manifest: false,
            },
            into,
            None,
        )?;
        Ok((result, budget.bytes.get(), catalog.bytes()))
    }

    /// Export a subset of verified current working files. No Project refs are created.
    pub fn export_project_workspace(
        &self,
        project: Uuid,
        reference: &BranchName,
        request: &RemoteWorkspaceSelection<'_>,
        into: &Path,
    ) -> io::Result<(RemoteWorkspaceExport, u64, usize)> {
        self.export_workspace(
            project,
            reference,
            BankWorkspaceScope::Components(request),
            request.expect_snapshot,
            into,
        )
    }

    /// Export exact composed paths into a new plain directory.
    pub fn export_project_workspace_paths(
        &self,
        project: Uuid,
        reference: &BranchName,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<(RemoteWorkspaceExport, u64, usize)> {
        self.export_workspace(
            project,
            reference,
            BankWorkspaceScope::Paths(paths),
            expected,
            into,
        )
    }

    /// Export only exact paths from an explicitly read mounted-path manifest.
    pub fn export_project_workspace_manifest(
        &self,
        project: Uuid,
        reference: &BranchName,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<(RemoteWorkspaceExport, u64, usize)> {
        self.export_workspace(
            project,
            reference,
            BankWorkspaceScope::PathManifest(paths),
            expected,
            into,
        )
    }

    fn export_workspace(
        &self,
        project: Uuid,
        reference: &BranchName,
        scope: BankWorkspaceScope<'_>,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<(RemoteWorkspaceExport, u64, usize)> {
        let (snapshot, bank) =
            self.selected_bank_head(project, reference, expected, "workspace export")?;
        let catalog = if matches!(
            &scope,
            BankWorkspaceScope::Paths(_) | BankWorkspaceScope::PathManifest(_)
        ) {
            self.load_path_export_catalog(bank, project, snapshot)?
        } else {
            let (descriptor, bytes) = self.load_bank_descriptor(bank, project, snapshot)?;
            ExportCatalog::Ordinary(descriptor, bytes)
        };
        let selected =
            select_banked_workspace(catalog.header().as_bytes(), project, snapshot, scope)?;
        let budget = SparseBudget::default();
        let counters = &budget;
        let mut donors = (cfg!(target_os = "linux") && selected.can_reuse_outputs())
            .then(WorkspaceDonors::default);
        let path_catalog = &catalog;
        let path_manifest = selected.uses_path_manifest();
        let export = export_banked_workspace(selected, into, move |component, paths, stage| {
            self.export_project_component(
                |id, kind| path_catalog.row(id, kind),
                counters,
                component,
                ComponentPaths {
                    paths,
                    path_manifest,
                },
                stage,
                donors.as_mut(),
            )
        })?;
        Ok((export, budget.bytes.get(), catalog.bytes()))
    }

    fn export_project_component<'a>(
        &self,
        lookup: impl Fn(ObjectId, Kind) -> io::Result<std::borrow::Cow<'a, BankRecord>>,
        budget: &SparseBudget,
        selected: SelectedComponent,
        selection: ComponentPaths<'_>,
        into: &Path,
        mut donors: Option<&mut WorkspaceDonors>,
    ) -> io::Result<ComponentPathExport> {
        use crate::object::blob_hasher;
        use std::io::Write;
        let reserve = |amount| budget.reserve(amount);
        let read = |id: ObjectId, bytes: u64| -> io::Result<Vec<u8>> {
            let key = self.transport.key(&format!("objects/{id}"))?;
            let data = self
                .transport
                .get(&key, bytes as usize)?
                .ok_or_else(|| missing("selected Project export object is missing"))?;
            if data.bytes.len() as u64 != bytes {
                return Err(invalid(
                    "selected Project export object length differs from descriptor",
                ));
            }
            Ok(data.bytes)
        };
        export_banked_component_profile(
            selected,
            selection.paths,
            into,
            donors.is_some(),
            selection.path_manifest,
            |id, kind| {
                let row = lookup(id, kind)?;
                if row.bytes > bundle::MAX_METADATA {
                    return Err(invalid("selected Project metadata exceeds decoded limit"));
                }
                reserve(row.bytes)?;
                let object = checked_metadata(kind, &read(id, row.bytes)?)?;
                if object.id().map_err(io::Error::other)? != id {
                    return Err(invalid("selected Project export metadata identity differs"));
                }
                Ok(object)
            },
            |id, output| {
                let row = lookup(id, Kind::Blob)?;
                if let Some(cache) = donors.as_deref_mut() {
                    if cache.copy(id, row.bytes, output, budget)? {
                        return Ok(());
                    }
                }
                if row.parts.is_empty() {
                    let key = self.transport.key(&format!("objects/{id}"))?;
                    if !self.transport.copy_export_blob(
                        &key,
                        id,
                        Some(row.bytes),
                        reserve,
                        output,
                    )? {
                        return Err(missing("selected Project export object is missing"));
                    }
                } else {
                    reserve(row.bytes)?;
                    let mut hasher = blob_hasher(row.bytes);
                    let mut buffered = io::BufWriter::with_capacity(128 << 10, &mut *output);
                    self.stream_project_parts(&row, |chunk| {
                        hasher.update(chunk);
                        buffered.write_all(chunk)
                    })?;
                    if hasher.finalize().as_bytes() != &id.0 {
                        return Err(invalid("selected segmented Project Blob identity differs"));
                    }
                    buffered.flush()?;
                }
                if let Some(cache) = donors.as_deref_mut() {
                    cache.retain(id, row.bytes, output);
                }
                Ok(())
            },
        )
    }

    /// Clone precisely one native repository pin of a published Project.
    pub fn clone_project_component(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        into: &Path,
    ) -> io::Result<ComponentProjection> {
        self.clone_project_component_at(project, reference, name, None, into)
    }

    /// Clone one component only when the observed ref matches the optional Snapshot.
    pub fn clone_project_component_at(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<ComponentProjection> {
        self.clone_project_component_with_packed(project, reference, name, expected, into, false)
    }

    /// Put exactly one selected component's verified data directly into a
    /// private packed receiver, without staging loose Blob bodies.
    pub fn clone_project_component_with_packed(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        expected: Option<ObjectId>,
        into: &Path,
        packed: bool,
    ) -> io::Result<ComponentProjection> {
        self.clone_project_component_with_options(
            project,
            reference,
            name,
            into,
            S3ComponentCloneOptions {
                expected_snapshot: expected,
                packed,
                resume_dir: None,
                sparse_catalog: false,
                pack_target_bytes: None,
                bank: None,
            },
        )
        .map(|(projection, _)| projection)
    }

    pub fn clone_project_component_with_options(
        &self,
        project: Uuid,
        reference: &BranchName,
        name: &str,
        into: &Path,
        options: S3ComponentCloneOptions<'_>,
    ) -> io::Result<(ComponentProjection, Option<ResumePartStats>)> {
        if let Some(target) = options.pack_target_bytes {
            if !options.packed || !(1..=crate::blob_pack::MAX_BYTES).contains(&target) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "component pack target requires packed clone and must be positive and at most 16 GiB",
                ));
            }
        }
        if let Some(stage) = options.resume_dir {
            if options.expected_snapshot.is_none() {
                return Err(invalid(
                    "resumable component clone requires an exact expected Snapshot",
                ));
            }
            super::resume::require_independent_paths(into, stage)?;
        }
        let (snapshot, bank) = match options.bank {
            Some(bank) => (
                options.expected_snapshot.ok_or_else(|| {
                    invalid("an immutable component bank requires an exact expected Snapshot")
                })?,
                bank,
            ),
            None => self.selected_bank_head(
                project,
                reference,
                options.expected_snapshot,
                "component clone",
            )?,
        };
        let catalog = if options.sparse_catalog {
            self.load_path_export_catalog(bank, project, snapshot)?
        } else {
            let (descriptor, size) = self.decode_bank_descriptor(bank, project, snapshot)?;
            descriptor.validate(project, snapshot, Some(u64::MAX), |_, _, _| {})?;
            ExportCatalog::Ordinary(descriptor, size)
        };
        let selected =
            select_banked_component(catalog.header().as_bytes(), project, snapshot, name)?;
        let blob_rows = |inventory: &BTreeMap<ObjectId, Kind>| {
            inventory
                .iter()
                .filter(|(_, kind)| **kind == Kind::Blob)
                .map(|(&id, &kind)| catalog.row(id, kind))
                .collect::<io::Result<Vec<_>>>()
        };
        let length = |id, kind| Ok(catalog.row(id, kind)?.bytes);
        let mut cache = None;
        let open_cache = || {
            options
                .resume_dir
                .map(|path| {
                    PartStage::open(
                        path,
                        &ResumePin::new(self.id, project, snapshot, bank),
                        self.resume_budget,
                    )
                })
                .transpose()
        };
        let mut projection = if options.packed {
            restore_streamed_packed_component(selected, into, |repo, commit| {
                let mut metadata = crate::pool::MetadataIngest::new(repo.pool())?;
                let (records, bytes) = repo.pool().populate_provisional(|population| {
                    self.fetch_component_metadata_into(length, commit, |id, object| {
                        let observed = match metadata.store(object)? {
                            Some(found) => found,
                            None => population.put_metadata(object, id)?,
                        };
                        if observed != id {
                            return Err(invalid(
                                "component metadata differs from its declared identity",
                            ));
                        }
                        Ok(())
                    })
                })?;
                let blobs = blob_rows(&records)?;
                if blobs.is_empty() {
                    return Err(invalid(
                        "packed component needs at least one Blob; use ordinary clone",
                    ));
                }
                cache = open_cache()?;
                let metadata = metadata.install(repo.pool())?;
                let mut builder = crate::pack_catalog::RestorePackSeries::new(
                    repo.pool().root(),
                    options.pack_target_bytes,
                )?;
                self.install_bank_rows_into(
                    BankInstall::PackedSeries(&mut builder),
                    blobs.iter().map(std::borrow::Cow::as_ref),
                    cache.as_ref(),
                )?;
                Ok(PackedComponentRecords {
                    records,
                    bytes,
                    blobs: builder.finish()?,
                    metadata,
                })
            })?
        } else {
            restore_component_projection(selected, into, |repo, commit| {
                repo.pool().populate_provisional(|population| {
                    let (admitted, bytes) =
                        self.fetch_component_metadata_into(length, commit, |id, object| {
                            install_component_metadata(population, id, object)
                        })?;
                    // The provisional pool has metadata but no Blob bodies yet.
                    // A Gitlink is a typed pointer stored in a Blob; verify
                    // its shape with every other body after streaming them.
                    let mut decoder = crate::pool::MetadataWalkDecoder::default();
                    let inventory = crate::bundle::inventory_from_metadata_for_emission(
                        &[commit],
                        |id, kind| repo.pool().get_walk_metadata(id, kind, &mut decoder),
                    )?;
                    if inventory != admitted {
                        return Err(invalid(
                            "remote component inventory differs from its verified closure",
                        ));
                    }
                    cache = open_cache()?;
                    self.install_bank_rows(
                        population,
                        blob_rows(&inventory)?.iter().map(std::borrow::Cow::as_ref),
                        cache.as_ref(),
                    )?;
                    Ok((inventory, bytes))
                })
            })?
        };
        projection.catalog_bytes = Some(catalog.bytes());
        Ok((projection, cache.as_ref().map(PartStage::stats)))
    }

    #[cfg(test)]
    fn fetch_component_metadata(
        &self,
        population: &mut crate::pool::RecordPopulation<'_>,
        rows: &BTreeMap<ObjectId, &BankRecord>,
        root: ObjectId,
    ) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)> {
        self.fetch_component_metadata_into(
            |id, kind| Ok(find_row(rows, id, kind)?.bytes),
            root,
            |id, object| install_component_metadata(population, id, object),
        )
    }

    fn fetch_component_metadata_into(
        &self,
        length: impl Fn(ObjectId, Kind) -> io::Result<u64>,
        root: ObjectId,
        store: impl FnMut(ObjectId, &MetadataObject) -> io::Result<()>,
    ) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)> {
        self.fetch_bank_metadata_into(length, &[root], self.project_byte_budget, store)
    }

    fn fetch_bank_metadata_into(
        &self,
        length: impl Fn(ObjectId, Kind) -> io::Result<u64>,
        roots: &[ObjectId],
        byte_budget: Option<u64>,
        mut store: impl FnMut(ObjectId, &MetadataObject) -> io::Result<()>,
    ) -> io::Result<(BTreeMap<ObjectId, Kind>, u64)> {
        let mut queue = VecDeque::new();
        let mut typed = BTreeMap::new();
        let mut bytes = 0;
        let mut include = |id, kind, queue: &mut VecDeque<_>| -> io::Result<()> {
            use std::collections::btree_map::Entry;
            match typed.entry(id) {
                Entry::Occupied(prior) if *prior.get() == kind => {}
                Entry::Occupied(_) => {
                    return Err(invalid(
                        "remote component refers to one object with different kinds",
                    ));
                }
                Entry::Vacant(entry) => {
                    let size = length(id, kind)?;
                    if kind != Kind::Blob && size > bundle::MAX_METADATA {
                        return Err(invalid("Project metadata exceeds decoded limit"));
                    }
                    // The typed catalog bounds the number of unique rows.
                    // Verified, admitted metadata bytes already pay for every
                    // encoded edge; repeated references do not add an I/O job.
                    charge_project_transfer(&mut bytes, size, byte_budget)?;
                    entry.insert(kind);
                    if kind != Kind::Blob {
                        queue.push_back((id, kind));
                    }
                }
            }
            Ok(())
        };
        for &root in roots {
            include(root, Kind::Commit, &mut queue)?;
        }
        while !queue.is_empty() {
            let mut requests = Vec::new();
            let mut lengths = BTreeMap::new();
            for _ in 0..TRANSFER_BATCH_OBJECTS {
                let Some((id, kind)) = queue.pop_front() else {
                    break;
                };
                lengths.insert(id, length(id, kind)?);
                requests.push((id, kind, self.transport.key(&format!("objects/{id}"))?));
            }
            self.transport.fetch_objects_checked(
                requests,
                |id, size| exact_size(&lengths, id, size),
                |id, kind, data| {
                    let object = checked_metadata(kind, &data)?;
                    store(id, &object)?;
                    match object {
                        MetadataObject::Commit(commit) => {
                            include(commit.root, Kind::Tree, &mut queue)?;
                            for parent in commit.parents {
                                include(parent, Kind::Commit, &mut queue)?;
                            }
                        }
                        MetadataObject::Tree(items) => {
                            for entry in items {
                                include(
                                    entry.child,
                                    if entry.mode == Mode::Directory {
                                        Kind::Tree
                                    } else {
                                        Kind::Blob
                                    },
                                    &mut queue,
                                )?;
                            }
                        }
                        MetadataObject::Tag(_) => {
                            return Err(invalid("unexpected tag in native component ancestry"));
                        }
                    }
                    Ok(())
                },
            )?;
        }
        Ok((typed, bytes))
    }

    fn project_segment_reader<'a>(
        &'a self,
        row: &BankRecord,
        cache: Option<&'a PartStage>,
    ) -> io::Result<SegmentReader<'a>> {
        let ids = decode_part_ids(row.parts.iter().map(|part| part.id.as_str()))?;
        Ok(SegmentReader::new(self, ids, row.bytes, SegmentOwner::Project)?.with_resume(cache))
    }

    fn install_bank_rows<'a>(
        &self,
        population: &mut crate::pool::RecordPopulation<'_>,
        rows: impl Iterator<Item = &'a BankRecord>,
        cache: Option<&PartStage>,
    ) -> io::Result<()> {
        self.install_bank_rows_into(BankInstall::Loose(population), rows, cache)
    }

    fn install_bank_rows_into<'a>(
        &self,
        destination: BankInstall<'_, '_>,
        rows: impl Iterator<Item = &'a BankRecord>,
        cache: Option<&PartStage>,
    ) -> io::Result<()> {
        self.install_bank_rows_with_progress(destination, rows, cache, || {})
    }

    fn install_bank_rows_with_progress<'a>(
        &self,
        mut destination: BankInstall<'_, '_>,
        rows: impl Iterator<Item = &'a BankRecord>,
        cache: Option<&PartStage>,
        mut completed: impl FnMut(),
    ) -> io::Result<()> {
        let mut expected = rows.peekable();
        while let Some(row) = expected.peek() {
            if !row.parts.is_empty() {
                let row = expected.next().expect("peeked row");
                let id = row.id.parse().map_err(io::Error::other)?;
                // Authenticate each bounded part before streaming its bytes
                // into the one provisional native Blob. The pool still
                // checks the exact complete length and identity before
                // persisting it; no whole-object transfer spool is needed.
                let reader = self.project_segment_reader(row, cache)?;
                destination.put_blob(reader, row.bytes, id)?;
                completed();
                continue;
            }
            let mut lengths = BTreeMap::new();
            let mut batch = Vec::new();
            while batch.len() < TRANSFER_BATCH_OBJECTS {
                let Some(row) = expected.next_if(|row| row.parts.is_empty()) else {
                    break;
                };
                let id = row.id.parse::<ObjectId>().map_err(io::Error::other)?;
                let kind = Kind::try_from(row.kind).map_err(io::Error::other)?;
                lengths.insert(id, row.bytes);
                batch.push((id, kind, self.transport.key(&format!("objects/{id}"))?));
            }
            self.transport.fetch_objects_inner(
                batch,
                |id, size| exact_size(&lengths, id, size),
                ObjectReadMode::Project,
                |id, kind, data| {
                    match data {
                        FetchedBody::Buffered(data) if kind == Kind::Blob => {
                            destination.put_blob(data.as_slice(), data.len() as u64, id)
                        }
                        FetchedBody::Buffered(data) => {
                            destination.put_metadata(&checked_metadata(kind, &data)?, id)
                        }
                        FetchedBody::RawStream(response) => {
                            let (size, reader) = self.transport.raw_blob_reader(*response)?;
                            destination.put_blob(reader, size, id)
                        }
                        FetchedBody::Segmented => Err(invalid("Project raw record has no body")),
                    }?;
                    completed();
                    Ok(())
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn restore_project_object_bank(
        &self,
        bank: ObjectId,
        project: Uuid,
        snapshot: ObjectId,
        into: &Path,
        reference: &BranchName,
        resume_dir: Option<&Path>,
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "S3 Project destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        if let Some(path) = resume_dir {
            super::resume::require_independent_paths(into, path)?;
        }
        let descriptor = self.read_bank_descriptor(bank, project, snapshot)?;
        let (expected, transferred) =
            descriptor.inventory(project, snapshot, self.project_byte_budget)?;
        #[cfg(target_os = "linux")]
        let large = descriptor
            .records
            .iter()
            .filter(|row| row.kind == Kind::Blob as u8 && row.bytes > TRANSFER_BATCH_BYTES as u64)
            .map(|row| row.id.parse::<ObjectId>().map_err(io::Error::other))
            .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
        let cache = resume_dir
            .map(|path| {
                PartStage::open(
                    path,
                    &ResumePin::new(self.id, project, snapshot, bank),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let result = restore_remote_project_bank(
            descriptor.header.as_bytes(),
            (project, snapshot),
            (into, reference),
            (&expected, transferred, self.project_byte_budget),
            #[cfg(target_os = "linux")]
            &large,
            |pool| {
                pool.populate_provisional(|population| {
                    self.install_bank_rows(population, descriptor.records.iter(), cache.as_ref())
                })
            },
        )?;
        Ok((result, cache.as_ref().map(PartStage::stats)))
    }
}

enum BankInstall<'a, 'pool> {
    Loose(&'a mut crate::pool::RecordPopulation<'pool>),
    PackedSeries(&'a mut crate::pack_catalog::RestorePackSeries<'pool>),
}

impl BankInstall<'_, '_> {
    fn put_blob(&mut self, mut input: impl Read, length: u64, id: ObjectId) -> io::Result<()> {
        match self {
            Self::PackedSeries(writer) => writer.push(&mut input, id, length)?,
            Self::Loose(pool) => {
                if pool.put_blob(input, length, id)? != id {
                    return Err(invalid(
                        "restored Project Blob has incorrect logical identity",
                    ));
                }
                return Ok(());
            }
        }
        if input.read(&mut [0])? != 0 {
            return Err(invalid("packed Project Blob has trailing response bytes"));
        }
        Ok(())
    }

    fn put_metadata(&mut self, object: &MetadataObject, id: ObjectId) -> io::Result<()> {
        let Self::Loose(pool) = self else {
            return Err(invalid("packed Blob lane received non-Blob metadata"));
        };
        if pool.put_metadata(object, id)? != id {
            return Err(invalid(
                "restored Project object has incorrect logical identity",
            ));
        }
        Ok(())
    }
}

fn install_component_metadata(
    population: &mut crate::pool::RecordPopulation<'_>,
    id: ObjectId,
    object: &MetadataObject,
) -> io::Result<()> {
    if population.put_metadata(object, id)? != id {
        return Err(invalid(
            "component metadata differs from its declared identity",
        ));
    }
    Ok(())
}

#[cfg(test)]
fn find_row<'a>(
    rows: &BTreeMap<ObjectId, &'a BankRecord>,
    id: ObjectId,
    kind: Kind,
) -> io::Result<&'a BankRecord> {
    rows.get(&id)
        .copied()
        .filter(|row| row.kind == kind as u8)
        .ok_or_else(|| invalid("S3 Project descriptor omits or misstates a selected object"))
}
fn exact_size(lengths: &BTreeMap<ObjectId, u64>, id: ObjectId, actual: u64) -> io::Result<()> {
    if lengths.get(&id).copied() != Some(actual) {
        return Err(invalid("S3 Project object size differs from descriptor"));
    }
    Ok(())
}
fn checked_metadata(kind: Kind, data: &[u8]) -> io::Result<MetadataObject> {
    let object = MetadataObject::decode(kind, data).map_err(io::Error::other)?;
    if object.canonical().map_err(io::Error::other)? != data {
        return Err(invalid("S3 Project metadata is not canonical"));
    }
    Ok(object)
}

pub(super) struct PartWriter<F> {
    data: Vec<u8>,
    push: F,
}
impl<F: FnMut(Vec<u8>) -> io::Result<()>> PartWriter<F> {
    pub(super) fn new(push: F) -> Self {
        Self {
            data: Vec::with_capacity(PART),
            push,
        }
    }
    pub(super) fn finish(mut self) -> io::Result<()> {
        if !self.data.is_empty() {
            (self.push)(std::mem::take(&mut self.data))?;
        }
        Ok(())
    }
}
impl<F: FnMut(Vec<u8>) -> io::Result<()>> io::Write for PartWriter<F> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let n = input.len().min(PART - self.data.len());
        self.data.extend_from_slice(&input[..n]);
        if self.data.len() == PART {
            (self.push)(std::mem::replace(&mut self.data, Vec::with_capacity(PART)))?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_project_body_requires_exact_eof_before_catalog_publication() {
        let temp = tempfile::tempdir().unwrap();
        let pool = crate::pool::LoosePool::open(temp.path()).unwrap();
        let id = blob_id(b"series");
        {
            let mut writer =
                crate::pack_catalog::RestorePackSeries::new(pool.root(), Some(80)).unwrap();
            assert!(
                BankInstall::PackedSeries(&mut writer)
                    .put_blob(b"series suffix".as_slice(), 6, id)
                    .is_err()
            );
        }
        assert!(pool.verify_blob(id).is_err());
        let mut writer =
            crate::pack_catalog::RestorePackSeries::new(pool.root(), Some(80)).unwrap();
        BankInstall::PackedSeries(&mut writer)
            .put_blob(b"series".as_slice(), 6, id)
            .unwrap();
        assert_eq!(writer.finish().unwrap()[0].entries, 1);
        pool.verify_blob(id).unwrap();
    }

    use object_store::memory::InMemory;

    #[test]
    fn selected_component_keeps_exact_historical_gitlink_pins() {
        use crate::{
            format::{Commit, Identity, TreeEntry},
            project::ComponentSpec,
        };
        let tmp = tempfile::tempdir().unwrap();
        let owner = tmp.path().join("original");
        let home = tmp.path().join("project");
        fs::create_dir(&owner).unwrap();
        fs::create_dir(&home).unwrap();
        let repo = Repository::initialize(&owner).unwrap();
        let identity = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let pin = [7u8; 20];
        let id = repo
            .pool()
            .put_blob(pin.as_slice(), pin.len() as u64)
            .unwrap();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"external".to_vec(),
                mode: Mode::Gitlink,
                child: id,
            }]))
            .unwrap();
        let create = |tree, parents| {
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    root: tree,
                    parents,
                    author: identity.clone(),
                    committer: identity.clone(),
                    message: b"native Gitlink closure".to_vec(),
                    git_witness: None,
                }))
                .unwrap()
        };
        let previous = create(root, vec![]);
        let plain = repo.pool().put_blob(b"regular".as_slice(), 7).unwrap();
        let current = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"file".to_vec(),
                mode: Mode::File,
                child: plain,
            }]))
            .unwrap();
        let tip = create(current, vec![previous]);
        let branch: BranchName = "main".parse().unwrap();
        assert_eq!(
            repo.compare_and_set_branch(&branch, None, tip).unwrap(),
            crate::refs::RefUpdate::Applied
        );
        let project = Project::initialize(&home, "historical-pins").unwrap();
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
        let prepared = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap();
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/component-gitlink").unwrap(),
        })
        .unwrap();
        remote
            .push_project_with_paged_bank(
                &project,
                &SnapshotSelector::Id(snapshot.id),
                &branch,
                None,
            )
            .unwrap();
        fs::rename(&owner, tmp.path().join("owner-offline")).unwrap();
        for packed in [false, true] {
            let received = tmp.path().join(if packed { "packed" } else { "plain" });
            let projected = remote
                .clone_project_component_with_packed(
                    project.info().id,
                    &branch,
                    "app",
                    Some(snapshot.id),
                    &received,
                    packed,
                )
                .unwrap();
            assert_eq!(projected.commit, tip.to_string());
            let received = Repository::open(&received).unwrap();
            assert_eq!(received.verify(true).unwrap().objects.commits, 2);
            let (_, pins) =
                crate::git_exchange::gitlink_pins(&received, &Revision::Commit(previous)).unwrap();
            assert_eq!(pins.len(), 1);
            assert_eq!(
                (&*pins[0].path, &*pins[0].commit),
                ("external", "0707070707070707070707070707070707070707")
            );
        }
    }

    fn selected_graph_fixture(budget: Option<u64>) -> S3Remote {
        S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: budget,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("selected-typed-frontier").unwrap(),
            },
            id: Uuid::new_v4(),
        }
    }

    #[test]
    fn selected_component_reserves_known_budget_before_metadata_request() {
        let remote = selected_graph_fixture(Some(1));
        let root = ObjectId([3; 32]);
        // The provider intentionally has no body. The known declared payload
        // must be refused by admission rather than tried and reported missing.
        let record = BankRecord {
            id: root.to_string(),
            kind: Kind::Commit as u8,
            bytes: 100,
            etag: None,
            version: None,
            parts: vec![],
        };
        let rows = BTreeMap::from([(root, &record)]);
        let scratch = tempfile::tempdir().unwrap();
        let pool = crate::pool::LoosePool::open(scratch.path()).unwrap();
        let refused = pool
            .populate_provisional(|population| {
                remote.fetch_component_metadata(population, &rows, root)
            })
            .unwrap_err();
        assert!(refused.to_string().contains("byte budget"));
    }

    #[test]
    #[ignore = "wide decoded graph fixture; run separately"]
    fn repeated_project_tree_edges_are_booked_by_verified_bytes_not_raw_edge_count() {
        use crate::format::{Commit, Identity, TreeEntry};
        let remote = selected_graph_fixture(None);
        let blob = b"same independently verified object";
        let leaf = blob_id(blob);
        let mut records = BTreeMap::new();
        let mut put = |id: ObjectId, kind: Kind, body: Vec<u8>| {
            let bytes = body.len() as u64;
            let key = remote.transport.key(&format!("objects/{id}")).unwrap();
            remote.transport.put(&key, body, PutMode::Create).unwrap();
            records.insert(
                id,
                BankRecord {
                    id: id.to_string(),
                    kind: kind as u8,
                    bytes,
                    etag: None,
                    version: None,
                    parts: vec![],
                },
            );
        };
        put(leaf, Kind::Blob, blob.to_vec());
        let repeating: Vec<_> = (0..8000)
            .map(|n| TreeEntry {
                name: format!("file{n:05}").into_bytes(),
                mode: Mode::File,
                child: leaf,
            })
            .collect();
        let mut entries = Vec::new();
        for directory in 0..128 {
            let mut children = repeating.clone();
            children.push(TreeEntry {
                name: format!("marker{directory:03}").into_bytes(),
                mode: Mode::File,
                child: leaf,
            });
            let tree = MetadataObject::Tree(children);
            let id = tree.id().unwrap();
            put(id, Kind::Tree, tree.canonical().unwrap());
            entries.push(TreeEntry {
                name: format!("dir{directory:03}").into_bytes(),
                mode: Mode::Directory,
                child: id,
            });
        }
        let tree = MetadataObject::Tree(entries);
        let tree_id = tree.id().unwrap();
        put(tree_id, Kind::Tree, tree.canonical().unwrap());
        let who = Identity {
            name: b"Tester".to_vec(),
            email: b"tester@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = MetadataObject::Commit(Commit {
            root: tree_id,
            parents: vec![],
            author: who.clone(),
            committer: who,
            message: b"wide repeated tree metadata".to_vec(),
            git_witness: None,
        });
        let top = commit.id().unwrap();
        put(top, Kind::Commit, commit.canonical().unwrap());

        let scratch = tempfile::tempdir().unwrap();
        let pool = crate::pool::LoosePool::open(scratch.path()).unwrap();
        let rows = records.iter().map(|(&id, row)| (id, row)).collect();
        let (inventory, bytes) = pool
            .populate_provisional(|population| {
                let admitted = remote.fetch_component_metadata(population, &rows, top)?;
                remote.install_bank_rows(population, [&records[&leaf]].into_iter(), None)?;
                Ok(admitted)
            })
            .unwrap();
        assert_eq!(inventory.len(), 131);
        assert_eq!(bytes, records.values().map(|row| row.bytes).sum::<u64>());
        assert_eq!(
            inventory,
            crate::bundle::inventory_from_pool_for_emission(&pool, &[top]).unwrap()
        );
        pool.verify_blob(leaf).unwrap();
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn selected_segment_stream_keeps_a_failed_late_part_private() {
        use std::io::Write;
        let remote = S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("selected-part-receipt").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        let first = vec![77; PART];
        let tail = b"exact final part";
        let names = [blob_id(&first), blob_id(tail)];
        let keys = names.map(|id| remote.part_key(id).unwrap());
        remote
            .transport
            .put(&keys[0], first.clone(), PutMode::Create)
            .unwrap();
        let length = (first.len() + tail.len()) as u64;
        let mut whole = crate::object::blob_hasher(length);
        whole.update(&first);
        whole.update(tail);
        let row = BankRecord {
            id: ObjectId(*whole.finalize().as_bytes()).to_string(),
            kind: Kind::Blob as u8,
            bytes: length,
            etag: None,
            version: None,
            parts: names
                .into_iter()
                .map(|id| PartRecord {
                    id: id.to_string(),
                    etag: None,
                    version: None,
                })
                .collect(),
        };
        let fixture = tempfile::tempdir().unwrap();
        let output = fixture.path().join("selected");
        let export = || {
            bundle::restore_new(
                &output,
                |stage| {
                    let mut file = fs::File::create(stage.join("asset"))?;
                    remote.stream_project_parts(&row, |chunk| file.write_all(chunk))
                },
                || {},
            )
        };
        assert!(export().is_err());
        assert!(!output.exists());
        let mut other = tail.to_vec();
        other[0] ^= 1;
        remote
            .transport
            .put(&keys[1], other, PutMode::Overwrite)
            .unwrap();
        assert!(export().is_err());
        assert!(!output.exists());
        remote
            .transport
            .put(&keys[1], tail.to_vec(), PutMode::Overwrite)
            .unwrap();
        export().unwrap();
        let verified = fs::read(output.join("asset")).unwrap();
        assert_eq!(&verified[..PART], first.as_slice());
        assert_eq!(&verified[PART..], tail);
        assert_eq!(blob_id(&verified).to_string(), row.id);
    }

    #[test]
    fn streamed_project_readback_requires_the_exact_range_and_eof() {
        let response = |size, range, chunks: Vec<Vec<u8>>| GetResult {
            payload: object_store::GetResultPayload::Stream(Box::pin(futures_util::stream::iter(
                chunks.into_iter().map(|part| Ok(part.into())),
            ))),
            meta: object_store::ObjectMeta {
                location: Key::parse("fixture/object").unwrap(),
                last_modified: Default::default(),
                size,
                e_tag: Some("tag".into()),
                version: Some("version".into()),
            },
            range,
            attributes: Default::default(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let run = |response, expected: &[u8]| {
            runtime.block_on(Transport::compare_exact_response(
                response,
                expected,
                "S3 Project object differs from its local verified bytes",
            ))
        };
        let exact = run(
            response(4, 0..4, vec![b"ab".to_vec(), vec![], b"cd".to_vec()]),
            b"abcd",
        )
        .unwrap();
        assert_eq!(exact.e_tag.as_deref(), Some("tag"));
        assert_eq!(exact.version.as_deref(), Some("version"));
        assert!(run(response(0, 0..0, vec![]), b"").is_ok());
        for altered in [
            response(4, 1..5, vec![b"abcd".to_vec()]),
            response(3, 0..3, vec![b"abc".to_vec()]),
            response(4, 0..4, vec![b"abc".to_vec()]),
            response(4, 0..4, vec![b"ab".to_vec(), b"cz".to_vec()]),
            response(4, 0..4, vec![b"abcd".to_vec(), b"late".to_vec()]),
        ] {
            assert!(run(altered, b"abcd").is_err());
        }
    }

    #[test]
    fn project_upload_shares_owned_body_and_still_requires_exact_remote_bytes() {
        let remote = S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("project-body-disposable-fixture").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        for data in [Vec::new(), vec![31; PART]] {
            let id = blob_id(&data);
            let key = remote.part_key(id).unwrap();
            let confirm = |data: &[u8]| {
                remote
                    .transport
                    .runtime
                    .block_on(remote.confirm_project_record(Pending {
                        id,
                        kind: Kind::Blob,
                        data: data.to_vec(),
                        key: key.clone(),
                        previous: None,
                    }))
            };
            let (observed, row, method) = confirm(&data).unwrap();
            assert_eq!(observed, id);
            assert_eq!(row.bytes, data.len() as u64);
            assert!(matches!(method, Confirmation::Uploaded));
            assert!(matches!(
                confirm(&data).unwrap().2,
                Confirmation::ComparedBytes
            ));
            if !data.is_empty() {
                let mut corrupt = data.clone();
                *corrupt.last_mut().unwrap() ^= 1;
                remote
                    .transport
                    .put(&key, corrupt, PutMode::Overwrite)
                    .unwrap();
                assert!(confirm(&data).is_err());
            }
        }
    }

    #[test]
    #[ignore = "paired upload-buffer setup measurement; set RAVEL_PROJECT_UPLOAD_ASSET"]
    fn project_upload_payload_setup_holdout() {
        use std::{hint::black_box, time::Instant};
        let asset = std::fs::read(
            std::env::var_os("RAVEL_PROJECT_UPLOAD_ASSET").expect("explicit local build artifact"),
        )
        .unwrap();
        println!("bytes,pair,strategy,setup_ns");
        for size in [4096, TRANSFER_BATCH_BYTES / 8, PART] {
            let data = &asset[..size];
            for pair in 1..=16 {
                let order = if pair % 2 == 0 {
                    [true, false]
                } else {
                    [false, true]
                };
                for shared in order {
                    let source = data.to_vec();
                    let pointer = source.as_ptr();
                    let now = Instant::now();
                    let (first, second) = if shared {
                        let first = object_store::PutPayload::from(source);
                        let second = first.clone();
                        black_box((first, second))
                    } else {
                        let second = object_store::PutPayload::from(source.clone());
                        let first = object_store::PutPayload::from(source);
                        black_box((first, second))
                    };
                    let elapsed = now.elapsed().as_nanos();
                    let first = &first.as_ref()[0];
                    let second = &second.as_ref()[0];
                    assert_eq!(first.as_ptr(), pointer);
                    assert_eq!(first.as_ptr() == second.as_ptr(), shared);
                    assert_eq!(first.as_ref(), data);
                    assert_eq!(second.as_ref(), data);
                    println!("{size},{pair},{shared},{elapsed}");
                }
            }
        }
    }

    #[test]
    fn verified_workspace_donor_rejects_changed_bytes_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source");
        let altered = temp.path().join("new");
        let size = WorkspaceDonors::MIN_BYTES as usize;
        let data = vec![42; size];
        let id = blob_id(&data);
        std::fs::write(&path, data).unwrap();
        let source = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let mut donors = WorkspaceDonors::default();
        donors.retain(id, size as u64, &source);
        let mut good = tempfile::tempfile().unwrap();
        let budget = SparseBudget::default();
        assert!(donors.copy(id, size as u64, &mut good, &budget).unwrap());
        assert_eq!(budget.bytes.get(), 0);
        assert_eq!(budget.logical_bytes.get(), size as u64);
        assert_eq!(good.metadata().unwrap().len(), size as u64);

        use std::io::{Seek, SeekFrom, Write};
        let mut writer = source;
        writer.seek(SeekFrom::Start(1)).unwrap();
        writer.write_all(b"x").unwrap();
        let mut output = std::fs::File::create(altered).unwrap();
        assert!(donors.copy(id, size as u64, &mut output, &budget).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn project_workspace_reuses_an_exact_shared_large_blob_but_not_a_distinct_one() {
        use crate::{format::Identity, project::ComponentSpec};
        let root = tempfile::tempdir().unwrap();
        let place = root.path().join("project");
        std::fs::create_dir(&place).unwrap();
        let project = Project::initialize(&place, "shared-export").unwrap();
        let branch = "main".parse().unwrap();
        let size = WorkspaceDonors::MIN_BYTES as usize + 17;
        let bytes = vec![33; size];
        let mut different = bytes.clone();
        different[size - 3] ^= 1;
        for (name, payload) in [("alpha", &bytes), ("beta", &bytes), ("gamma", &different)] {
            let path = root.path().join(name);
            std::fs::create_dir(&path).unwrap();
            let repo = Repository::initialize(&path).unwrap();
            std::fs::write(path.join("large"), payload).unwrap();
            repo.stage_files(vec!["large".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"verified shared export fixture".to_vec(),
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
        let intent = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(intent.operation).unwrap();
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/shared-workspace-objects").unwrap(),
        })
        .unwrap();
        remote
            .push_project(&project, &SnapshotSelector::Id(snapshot.id), &branch, None)
            .unwrap();
        let materialize = |name: &str, components: &[&str]| {
            let destination = root.path().join(name);
            let picks = components
                .iter()
                .map(|name| (*name).into())
                .collect::<Vec<_>>();
            let (result, transferred, _) = remote
                .export_project_workspace(
                    project.info().id,
                    &branch,
                    &RemoteWorkspaceSelection {
                        components: &picks,
                        include_dependencies: false,
                        expect_snapshot: Some(snapshot.id),
                    },
                    &destination,
                )
                .unwrap();
            assert_eq!(result.components.len(), components.len());
            for name in components {
                let expected = if *name == "gamma" { &different } else { &bytes };
                assert_eq!(
                    &std::fs::read(destination.join(name).join("large")).unwrap(),
                    expected
                );
            }
            transferred
        };
        let one = materialize("one", &["alpha"]);
        let equivalent = materialize("equivalent", &["beta"]);
        let distinct = materialize("distinct", &["gamma"]);
        let both = materialize("both", &["alpha", "beta"]);
        let mixed = materialize("mixed", &["alpha", "gamma"]);
        assert_eq!(one + equivalent - both, size as u64);
        assert_eq!(one + distinct, mixed);

        let selected = ["alpha/large", "beta/large", "gamma/large"].map(|p| p.parse().unwrap());
        let sparse = root.path().join("sparse-shared");
        let (_, sparse_bytes, _) = remote
            .export_project_workspace_paths(
                project.info().id,
                &branch,
                &selected,
                Some(snapshot.id),
                &sparse,
            )
            .unwrap();
        let manifest = root.path().join("manifest-shared");
        let (proof, manifest_bytes, _) = remote
            .export_project_workspace_manifest(
                project.info().id,
                &branch,
                &selected,
                Some(snapshot.id),
                &manifest,
            )
            .unwrap();
        assert_eq!(proof.manifest_selection.unwrap().paths, 3);
        assert_eq!(sparse_bytes, one + distinct + equivalent - size as u64);
        assert_eq!(manifest_bytes, sparse_bytes);
        for export in [&sparse, &manifest] {
            for (name, expected) in [("alpha", &bytes), ("beta", &bytes), ("gamma", &different)] {
                assert_eq!(
                    &std::fs::read(export.join(name).join("large")).unwrap(),
                    expected
                );
            }
            let a = std::fs::metadata(export.join("alpha/large")).unwrap();
            let b = std::fs::metadata(export.join("beta/large")).unwrap();
            use std::os::unix::fs::MetadataExt;
            assert_ne!((a.dev(), a.ino()), (b.dev(), b.ino()));
        }

        let project_id = project.info().id;
        let (_, bank) = remote
            .selected_bank_head(project_id, &branch, Some(snapshot.id), "test")
            .unwrap();
        let descriptor = remote
            .read_bank_descriptor(bank, project_id, snapshot.id)
            .unwrap();
        let (_, distinct_bytes) = descriptor.inventory(project_id, snapshot.id, None).unwrap();
        // The first two independent owners have the same bytes and graph;
        // charge their shared canonical metadata as well as their Blob.
        let alpha = Repository::open(&root.path().join("alpha")).unwrap();
        let closure =
            crate::bundle::closure_many(&alpha, &[alpha.read_branch(&branch).unwrap().unwrap()])
                .unwrap();
        let duplicate_bytes = closure
            .into_iter()
            .map(|(id, kind)| descriptor.row(id, kind).unwrap().bytes)
            .sum::<u64>();
        assert!(duplicate_bytes > size as u64);
        let refused = root.path().join("exceeds-install-budget");
        let remote = remote.with_project_byte_budget(Some(distinct_bytes));
        let error = remote
            .clone_packed_project(
                (project_id, snapshot.id),
                &branch,
                Some(bank),
                (&refused, &branch),
                None,
            )
            .unwrap_err();
        assert!(error.to_string().contains("decoded byte budget"), "{error}");
        assert!(!refused.exists());
        let remote = remote.with_project_byte_budget(Some(distinct_bytes + duplicate_bytes));
        let after = root.path().join("within-install-budget");
        let (whole, _) = remote
            .clone_packed_project(
                (project_id, snapshot.id),
                &branch,
                Some(bank),
                (&after, &branch),
                None,
            )
            .unwrap();
        assert_eq!(whole.object_bytes, distinct_bytes + duplicate_bytes);
        assert_eq!(whole.repositories, 3);
    }

    #[test]
    fn large_raw_bank_record_requires_declared_length_presence_and_full_identity() {
        let remote = S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("exact-project-raw-fixture").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        let root = tempfile::tempdir().unwrap();
        let pool = crate::pool::LoosePool::open(root.path()).unwrap();
        let mut body = vec![33; TRANSFER_BATCH_BYTES + 17];
        let id = blob_id(&body);
        let exact = BankRecord {
            id: id.to_string(),
            kind: Kind::Blob as u8,
            bytes: body.len() as u64,
            etag: None,
            version: None,
            parts: Vec::new(),
        };
        let install = |row| {
            pool.populate_provisional(|writer| {
                remote.install_bank_rows(writer, std::iter::once(row), None)
            })
        };
        assert!(install(&exact).is_err());
        assert!(!pool.contains_record(id).unwrap());
        let key = remote.transport.key(&format!("objects/{id}")).unwrap();
        let last = body.len() - 1;
        body[last] = 99;
        remote
            .transport
            .put(&key, body.clone(), PutMode::Create)
            .unwrap();
        let false_size = BankRecord {
            bytes: exact.bytes - 1,
            ..exact.clone()
        };
        assert!(
            install(&false_size)
                .unwrap_err()
                .to_string()
                .contains("size differs from descriptor")
        );
        assert!(
            install(&exact)
                .unwrap_err()
                .to_string()
                .contains("declared identity")
        );
        assert!(!pool.contains_record(id).unwrap());
        remote
            .transport
            .runtime
            .block_on(remote.transport.store.delete(&key))
            .unwrap();
        body[last] = 33;
        remote.transport.put(&key, body, PutMode::Create).unwrap();
        install(&exact).unwrap();
        pool.verify_blob(id).unwrap();
    }

    #[test]
    #[ignore = "requires one canonical S3 descriptor fixture on disk"]
    fn canonical_descriptor_decode_holdout() {
        let file = std::env::var_os("RAVEL_S3_DESCRIPTOR").unwrap();
        let body = fs::read(file).unwrap();
        let count: usize = std::env::var("RAVEL_S3_DESCRIPTOR_ROWS")
            .unwrap()
            .parse()
            .unwrap();
        let start = std::time::Instant::now();
        let first: Descriptor = match std::env::var("RAVEL_S3_DESCRIPTOR_ARM").as_deref() {
            Ok("buffered") => {
                let value = serde_json::from_slice(&body).unwrap();
                assert_eq!(encode(&value).unwrap(), body);
                value
            }
            Ok("direct") if body.len() >= crate::io::TILED_JSON_MIN => {
                let value = serde_json::from_slice(&body).unwrap();
                let mut sink = crate::io::CanonicalBytes::new(&body);
                let serialized = serde_json::to_writer(&mut sink, &value).map_err(io::Error::other);
                sink.finish(serialized, "S3 control object is not canonical")
                    .unwrap();
                value
            }
            _ => decode(&body).unwrap(),
        };
        let snapshot = first.snapshot.parse().unwrap();
        let mut verified = 0;
        first
            .validate(first.project, snapshot, None, |_, _, _| verified += 1)
            .unwrap();
        assert_eq!(verified, count);
        println!(
            "decode-receipt:{verified}:{}:{}",
            body.len(),
            start.elapsed().as_nanos()
        );
        std::hint::black_box(first);
    }

    #[test]
    fn project_path_export_verifies_the_pin_and_only_reads_selected_paths() {
        qualify_project_path_export(false);
    }

    #[test]
    fn selected_paged_path_export_checks_only_the_admitted_catalog_pages() {
        qualify_project_path_export(true);
    }

    #[test]
    fn sparse_component_clone_requires_selected_pages_but_not_unrelated_pages() {
        use crate::{format::Identity, project::ComponentSpec};
        const CHILD_DESTINATION: &str = "RAVEL_TEST_PACKED_WHOLE_DESTINATION";
        let child_destination = std::env::var_os(CHILD_DESTINATION);
        let t = match child_destination.as_ref() {
            Some(into) => tempfile::tempdir_in(Path::new(into).parent().unwrap()),
            None => tempfile::tempdir(),
        }
        .unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let repo = |name, revisions| {
            let path = t.path().join(name);
            fs::create_dir(&path).unwrap();
            let repo = Repository::initialize(&path).unwrap();
            let mut tip = None;
            for i in 0..revisions {
                fs::write(path.join("payload"), format!("{name}-{i}")).unwrap();
                repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
                tip = Some(
                    repo.commit_staged(
                        &branch,
                        Identity {
                            name: b"Fixture".to_vec(),
                            email: b"fixture@example.test".to_vec(),
                            seconds: 1,
                            offset_minutes: 0,
                        },
                        b"independent object".to_vec(),
                    )
                    .unwrap(),
                );
            }
            (repo, tip.unwrap())
        };
        let (small, root) = repo("tiny", 2);
        let (wide, _) = repo("wide", 40);
        let project_path = t.path().join("project");
        fs::create_dir(&project_path).unwrap();
        let project = Project::initialize(&project_path, "sparse-component").unwrap();
        for (name, repo) in [("tiny", &small), ("wide", &wide)] {
            project
                .add_component(
                    repo,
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
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap();
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/project-sparse-component").unwrap(),
        })
        .unwrap();
        remote
            .push_project_with_paged_bank(
                &project,
                &SnapshotSelector::Id(snapshot.id),
                &branch,
                None,
            )
            .unwrap();
        let project_id = project.info().id;
        let (_, bank) = remote
            .selected_bank_head(project_id, &branch, Some(snapshot.id), "test")
            .unwrap();
        if let Some(destination) = child_destination {
            if std::env::var("RAVEL_TEST_BUNDLE_CUT")
                .is_ok_and(|cut| cut.starts_with("packed-component-"))
            {
                remote
                    .clone_project_component_with_options(
                        project_id,
                        &branch,
                        "tiny",
                        Path::new(&destination),
                        S3ComponentCloneOptions {
                            expected_snapshot: Some(snapshot.id),
                            packed: true,
                            pack_target_bytes: Some(1),
                            sparse_catalog: true,
                            bank: Some(bank),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                panic!("packed selected component process cut did not fire");
            }
            remote
                .clone_packed_project(
                    (project_id, snapshot.id),
                    &branch,
                    Some(bank),
                    (Path::new(&destination), &branch),
                    None,
                )
                .unwrap();
            panic!("packed Project process cut did not fire");
        }
        let packed = t.path().join("entire-packed-project");
        for (key, value, code) in [
            ("RAVEL_TEST_BUNDLE_CUT", "packed-project-before-ready", 81),
            ("RAVEL_PROJECT_RESTORE_DIRECTORY_CUT", "1", 73),
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "s3_remote::project_bank::tests::sparse_component_clone_requires_selected_pages_but_not_unrelated_pages",
                ])
                .env(CHILD_DESTINATION, &packed)
                .env(key, value)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(code), "{output:?}");
            assert!(!packed.exists(), "interrupted whole Project became visible");
        }
        let selected_receiver = t.path().join("cut-packed-component");
        for cut in [
            "packed-component-before-ready",
            "packed-component-before-visible",
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "s3_remote::project_bank::tests::sparse_component_clone_requires_selected_pages_but_not_unrelated_pages",
                ])
                .env(CHILD_DESTINATION, &selected_receiver)
                .env("RAVEL_TEST_BUNDLE_CUT", cut)
                .output().unwrap();
            assert_eq!(output.status.code(), Some(81), "{output:?}");
            assert!(!selected_receiver.exists());
        }
        let ordinary = t.path().join("entire-ordinary-project");
        let mut phases = Vec::new();
        let (whole, _) = remote
            .clone_packed_project_with_progress(
                (project_id, snapshot.id),
                &branch,
                Some(bank),
                (&packed, &branch),
                None,
                |phase| phases.push(phase),
            )
            .unwrap();
        let baseline = remote
            .clone_project(project_id, &branch, &ordinary, &branch)
            .unwrap();
        assert_eq!(whole.snapshot, baseline.snapshot);
        assert_eq!(whole.objects, baseline.objects);
        assert_eq!(whole.object_bytes, baseline.object_bytes);
        assert_eq!(whole.repositories, 2);
        assert!(matches!(
            phases.first(),
            Some(PackedProjectProgress::Catalog { .. })
        ));
        assert_eq!(
            phases.last(),
            Some(&PackedProjectProgress::Published {
                repositories: 2,
                objects: whole.objects,
            })
        );
        assert_eq!(
            phases
                .iter()
                .filter(|event| matches!(event, PackedProjectProgress::Sealed { .. }))
                .count(),
            2
        );
        assert_eq!(
            phases
                .iter()
                .filter(|event| matches!(event,
            PackedProjectProgress::Blobs { checked, total, .. } if checked == total))
                .count(),
            2
        );

        let restored = Project::open(&packed).unwrap();
        assert_eq!(
            restored
                .resolve_snapshot(&SnapshotSelector::Id(snapshot.id))
                .unwrap(),
            snapshot
        );
        for (name, original) in [("tiny", &small), ("wide", &wide)] {
            let location = packed
                .join(".ravel-project/repositories")
                .join(original.info().id.to_string());
            let repo = Repository::open(&location).unwrap();
            assert_eq!(repo.info().id, original.info().id);
            let native = snapshot
                .pins
                .iter()
                .find(|pin| pin.repository == original.info().id)
                .unwrap();
            let output = t.path().join(format!("whole-{name}"));
            repo.materialize(&Revision::Commit(native.commit), &output)
                .unwrap();
            let suffix = if name == "tiny" { 1 } else { 39 };
            assert_eq!(
                fs::read(output.join("payload")).unwrap(),
                format!("{name}-{suffix}").into_bytes()
            );
            let id = blob_id(format!("{name}-{suffix}").as_bytes());
            repo.pool().verify_blob(id).unwrap();
            assert!(!repo.pool().contains_loose_record(id).unwrap());
        }
        let full = remote
            .clone_project_component_at(
                project_id,
                &branch,
                "tiny",
                Some(snapshot.id),
                &t.path().join("full"),
            )
            .unwrap();
        let bytes = remote.fetch_bank_root(bank).unwrap();
        let directory: serde_json::Value =
            serde_json::from_slice(bytes.bytes.strip_prefix(paged::MAGIC).unwrap()).unwrap();
        let reached: Vec<_> = crate::bundle::closure_many(&small, &[root])
            .unwrap()
            .into_keys()
            .map(|id| id.to_string())
            .collect();
        let needed = |page: &serde_json::Value| {
            reached.iter().any(|id| {
                let first = page["first"].as_str().unwrap();
                let last = page["last"].as_str().unwrap();
                (first..=last).contains(&id.as_str())
            })
        };
        let pages = directory["pages"].as_array().unwrap();
        let remove = |page: &serde_json::Value| {
            let key = remote
                .transport
                .key(&format!(
                    "project-object-pages/{}",
                    page["id"].as_str().unwrap()
                ))
                .unwrap();
            remote
                .transport
                .runtime
                .block_on(remote.transport.store.delete(&key))
                .unwrap();
        };
        let missing_body = remote
            .transport
            .key(&format!("objects/{}", blob_id(b"wide-39")))
            .unwrap();
        remote
            .transport
            .runtime
            .block_on(remote.transport.store.delete(&missing_body))
            .unwrap();
        let fails_after_catalog = t.path().join("missing-required-body");
        let mut failed_phases = Vec::new();
        assert!(
            remote
                .clone_packed_project_with_progress(
                    (project_id, snapshot.id),
                    &branch,
                    Some(bank),
                    (&fails_after_catalog, &branch),
                    None,
                    |event| failed_phases.push(event),
                )
                .is_err()
        );
        assert!(matches!(
            failed_phases.first(),
            Some(PackedProjectProgress::Catalog { .. })
        ));
        assert!(
            !failed_phases
                .iter()
                .any(|event| matches!(event, PackedProjectProgress::Published { .. }))
        );
        assert!(!fails_after_catalog.exists());
        remove(pages.iter().find(|page| !needed(page)).unwrap());
        let no_whole = t.path().join("packed-missing-sibling-page");
        assert!(
            remote
                .clone_packed_project(
                    (project_id, snapshot.id),
                    &branch,
                    Some(bank),
                    (&no_whole, &branch),
                    None
                )
                .is_err()
        );
        assert!(!no_whole.exists());

        let options = S3ComponentCloneOptions {
            expected_snapshot: Some(snapshot.id),
            packed: true,
            sparse_catalog: true,
            resume_dir: None,
            pack_target_bytes: Some(1),
            bank: None,
        };
        let refused_target = t.path().join("refused-pack-target");
        for rejected in [
            S3ComponentCloneOptions {
                packed: false,
                ..options
            },
            S3ComponentCloneOptions {
                pack_target_bytes: Some(0),
                ..options
            },
        ] {
            assert_eq!(
                remote
                    .clone_project_component_with_options(
                        project_id,
                        &branch,
                        "tiny",
                        &refused_target,
                        rejected
                    )
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
            assert!(!refused_target.exists());
        }
        let kept = t.path().join("kept");
        let (sparse, _) = remote
            .clone_project_component_with_options(project_id, &branch, "tiny", &kept, options)
            .unwrap();
        assert_eq!(sparse.commit, full.commit);
        assert_eq!(sparse.object_bytes, full.object_bytes);
        assert!(sparse.catalog_bytes.unwrap() < full.catalog_bytes.unwrap());
        let storage = sparse.packed_storage.unwrap();
        assert_eq!(storage.pack.entries, 1);
        assert_eq!(storage.additional_packs.len(), 1);
        assert_eq!(storage.additional_packs[0].entries, 1);
        let work = t.path().join("work");
        Repository::open(&kept)
            .unwrap()
            .materialize(&Revision::Current, &work)
            .unwrap();
        assert_eq!(fs::read(work.join("payload")).unwrap(), b"tiny-1");
        let refused = t.path().join("refused");
        assert!(
            remote
                .clone_project(project_id, &branch, &refused, &branch)
                .is_err()
        );
        assert!(!refused.exists());
        remove(pages.iter().find(|page| needed(page)).unwrap());
        assert!(
            remote
                .clone_project_component_with_options(
                    project_id, &branch, "tiny", &refused, options,
                )
                .is_err()
        );
        assert!(!refused.exists());
    }

    fn qualify_project_path_export(paged: bool) {
        use crate::{format::Identity, project::ComponentSpec};
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("app");
        let project_dir = temp.path().join("project");
        fs::create_dir(&app).unwrap();
        fs::create_dir(&project_dir).unwrap();
        fs::create_dir(app.join("doc")).unwrap();
        let repo = Repository::initialize(&app).unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let wanted = b"exact current document";
        let old = b"this is the omitted earlier version";
        let omitted = b"this sibling must not be opened";
        fs::write(app.join("doc/readme"), old).unwrap();
        fs::write(app.join("omitted"), omitted).unwrap();
        let commit = |message: &[u8]| {
            repo.stage_files(vec![
                "doc/readme".parse().unwrap(),
                "omitted".parse().unwrap(),
            ])
            .unwrap();
            repo.commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                message.to_vec(),
            )
            .unwrap()
        };
        commit(b"old version");
        fs::write(app.join("doc/readme"), wanted).unwrap();
        let tip = commit(b"current version");
        let project = Project::initialize(&project_dir, "sparse-app").unwrap();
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
        let prepared = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap();
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/project-sparse-path").unwrap(),
        })
        .unwrap();
        let identity = project.info().id;
        let selector = SnapshotSelector::Id(snapshot.id);
        if paged {
            remote
                .push_project_with_paged_bank(&project, &selector, &branch, None)
                .unwrap();
        } else {
            remote
                .push_project(&project, &selector, &branch, None)
                .unwrap();
        }
        for body in [old.as_slice(), omitted.as_slice()] {
            let key = remote
                .transport
                .key(&format!("objects/{}", blob_id(body)))
                .unwrap();
            remote
                .transport
                .runtime
                .block_on(remote.transport.store.delete(&key))
                .unwrap();
        }
        let keep = temp.path().join("selected");
        let selected = ["doc".parse().unwrap()];
        let (receipt, objects, descriptor) = remote
            .export_project_paths(identity, &branch, "app", &selected, &keep)
            .unwrap();
        assert_eq!(receipt.snapshot, snapshot.id.to_string());
        assert_eq!(receipt.materialized.commit, tip.to_string());
        assert_eq!(
            (receipt.materialized.files, receipt.materialized.directories),
            (1, 1)
        );
        assert!(objects < 2048 && descriptor > 0);
        if paged {
            let (_, bank) = remote
                .selected_bank_head(identity, &branch, Some(snapshot.id), "test")
                .unwrap();
            let (_, all) = remote
                .load_bank_descriptor(bank, identity, snapshot.id)
                .unwrap();
            assert!(descriptor < all, "selected {descriptor}, full {all}");
        }
        assert_eq!(fs::read(keep.join("doc/readme")).unwrap(), wanted);
        assert!(!keep.join("omitted").exists());
        assert!(!keep.join(".ravel").exists());
        if paged {
            let workspace = temp.path().join("exact-composed");
            let selected = ["app/doc/readme".parse().unwrap()];
            let (_, body_bytes, catalog_bytes) = remote
                .export_project_workspace_paths(
                    identity,
                    &branch,
                    &selected,
                    Some(snapshot.id),
                    &workspace,
                )
                .unwrap();
            let (_, bank) = remote
                .selected_bank_head(identity, &branch, Some(snapshot.id), "test")
                .unwrap();
            let (_, all) = remote
                .load_bank_descriptor(bank, identity, snapshot.id)
                .unwrap();
            assert!(catalog_bytes < all);
            assert!(body_bytes < 2048);
            assert_eq!(fs::read(workspace.join("app/doc/readme")).unwrap(), wanted);
            assert!(!workspace.join("app/omitted").exists());
            let bulk = temp.path().join("exact-manifest");
            let (bulk_receipt, bulk_body, bulk_catalog) = remote
                .export_project_workspace_manifest(
                    identity,
                    &branch,
                    &selected,
                    Some(snapshot.id),
                    &bulk,
                )
                .unwrap();
            assert_eq!((bulk_body, bulk_catalog), (body_bytes, catalog_bytes));
            assert_eq!(bulk_receipt.manifest_selection.unwrap().paths, 1);
            assert!(bulk_receipt.selected_paths.is_empty());
            assert_eq!(fs::read(bulk.join("app/doc/readme")).unwrap(), wanted);
            assert!(!bulk.join("app/omitted").exists());
        }

        let key = remote
            .transport
            .key(&format!("objects/{}", blob_id(wanted)))
            .unwrap();
        remote
            .transport
            .put(&key, vec![b'x'; wanted.len()], PutMode::Overwrite)
            .unwrap();
        let refused = temp.path().join("refused");
        assert!(
            remote
                .export_project_paths(identity, &branch, "app", &selected, &refused)
                .is_err()
        );
        assert!(!refused.exists());
        remote
            .transport
            .put(&key, Vec::new(), PutMode::Overwrite)
            .unwrap();
        let length_error = remote
            .export_project_paths(identity, &branch, "app", &selected, &refused)
            .unwrap_err();
        assert_eq!(length_error.kind(), io::ErrorKind::InvalidData);
        assert!(!refused.exists());
        assert!(
            remote
                .export_project_paths(identity, &branch, "app", &selected, &keep)
                .is_err()
        );
        assert_eq!(fs::read(keep.join("doc/readme")).unwrap(), wanted);
        let (head, _) = remote.read_project_ref(identity, &branch).unwrap().unwrap();
        assert_eq!(head.snapshot, snapshot.id.to_string());
    }

    #[test]
    fn bank_admission_is_independent_of_the_segmented_blob_profile() {
        let blob = blob_id(b"wide body");
        let tree = blob_id(b"selected metadata");
        let project = Uuid::new_v4();
        let part = PartRecord {
            id: blob.to_string(),
            etag: None,
            version: None,
        };
        let mut rows = vec![
            BankRecord {
                id: blob.to_string(),
                kind: Kind::Blob as u8,
                bytes: MAX_TOTAL,
                etag: None,
                version: None,
                parts: vec![part; (MAX_TOTAL / PART as u64) as usize],
            },
            BankRecord {
                id: tree.to_string(),
                kind: Kind::Tree as u8,
                bytes: 81,
                etag: None,
                version: None,
                parts: Vec::new(),
            },
        ];
        rows.sort_unstable_by(|x, y| x.id.cmp(&y.id));
        let mut descriptor = Descriptor {
            schema: 2,
            project,
            snapshot: tree.to_string(),
            header: "{}".into(),
            records: rows,
        };
        assert!(descriptor.inventory(project, tree, None).is_err());
        assert!(
            descriptor
                .inventory(project, tree, Some(MAX_TOTAL + 80))
                .is_err()
        );
        let (records, total) = descriptor
            .inventory(project, tree, Some(MAX_TOTAL + 81))
            .unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(total, MAX_TOTAL + 81);
        descriptor
            .records
            .iter_mut()
            .find(|row| row.kind == Kind::Blob as u8)
            .unwrap()
            .bytes += 1;
        assert!(descriptor.inventory(project, tree, Some(u64::MAX)).is_err());
    }

    #[test]
    fn segmented_descriptor_refuses_wrong_shapes_and_reads_refuse_different_bytes() {
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/segments").unwrap(),
        };
        let remote = S3Remote::create(transport).unwrap();
        let id = blob_id(b"part");
        let part = PartRecord {
            id: id.to_string(),
            etag: None,
            version: None,
        };
        let project = Uuid::new_v4();
        let mut descriptor = Descriptor {
            schema: 2,
            project,
            snapshot: id.to_string(),
            header: "{}".into(),
            records: vec![BankRecord {
                id: id.to_string(),
                kind: Kind::Blob as u8,
                bytes: (MAX_OBJECT + 1) as u64,
                etag: None,
                version: None,
                parts: vec![part; 9],
            }],
        };
        assert!(descriptor.inventory(project, id, None).is_ok());
        descriptor.schema = 1;
        assert!(descriptor.inventory(project, id, None).is_err());
        descriptor.schema = 2;
        descriptor.records[0].parts.pop();
        assert!(descriptor.inventory(project, id, None).is_err());
        let mut row = descriptor.records.pop().unwrap();
        row.parts.truncate(1);
        row.bytes = 4;
        let mut out = Vec::new();
        let err = io::copy(
            &mut remote.project_segment_reader(&row, None).unwrap(),
            &mut out,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        let key = remote.part_key(id).unwrap();
        remote
            .transport
            .put(&key, b"fake".to_vec(), PutMode::Create)
            .unwrap();
        let err = io::copy(
            &mut remote.project_segment_reader(&row, None).unwrap(),
            &mut out,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(out.is_empty());
    }

    #[test]
    fn streamed_project_install_refuses_a_late_bad_part_or_wrong_whole_blob() {
        let transport = Transport {
            store: Box::new(object_store::memory::InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/direct-project-segments").unwrap(),
        };
        let remote = S3Remote::create(transport).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let destination = crate::pool::LoosePool::open(temp.path()).unwrap();
        let first = vec![31; PART];
        let last = b"exact tiny tail";
        let ids = [blob_id(&first), blob_id(last)];
        let size = (PART + last.len()) as u64;
        let mut hash = crate::object::blob_hasher(size);
        hash.update(&first);
        hash.update(last);
        let full = ObjectId(*hash.finalize().as_bytes());
        remote
            .transport
            .put(&remote.part_key(ids[0]).unwrap(), first, PutMode::Create)
            .unwrap();
        let mut row = BankRecord {
            id: full.to_string(),
            kind: Kind::Blob as u8,
            bytes: size,
            etag: None,
            version: None,
            parts: ids
                .into_iter()
                .map(|id| PartRecord {
                    id: id.to_string(),
                    etag: None,
                    version: None,
                })
                .collect(),
        };
        let install = |row: &BankRecord| {
            destination.populate_provisional(|population| {
                remote.install_bank_rows(population, std::iter::once(row), None)
            })
        };
        assert_eq!(install(&row).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(destination.verify_blob(full).is_err());
        let last_key = remote.part_key(ids[1]).unwrap();
        remote
            .transport
            .put(&last_key, vec![0; last.len()], PutMode::Create)
            .unwrap();
        assert_eq!(
            install(&row).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(destination.verify_blob(full).is_err());
        remote
            .transport
            .put(&last_key, last.to_vec(), PutMode::Overwrite)
            .unwrap();
        let wrong = blob_id(b"independent wrong whole object");
        row.id = wrong.to_string();
        assert_eq!(
            install(&row).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(destination.verify_blob(wrong).is_err());
        assert!(destination.verify_blob(full).is_err());
        row.id = full.to_string();
        install(&row).unwrap();
        destination.verify_blob(full).unwrap();
        assert_eq!(destination.blob_length(full).unwrap(), size);
    }

    #[test]
    fn an_extra_verified_object_in_an_otherwise_valid_descriptor_cannot_publish_a_clone() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("source");
        fs::create_dir(&dir).unwrap();
        let project = Project::initialize(&dir, "extra-record").unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let prepared = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap();
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/extra").unwrap(),
        })
        .unwrap();
        remote
            .push_project(&project, &SnapshotSelector::Id(snapshot.id), &branch, None)
            .unwrap();
        let (mut prior, version) = remote
            .read_project_ref(project.info().id, &branch)
            .unwrap()
            .unwrap();
        let mut descriptor = remote
            .read_bank_descriptor(
                prior.bank.as_deref().unwrap().parse().unwrap(),
                project.info().id,
                snapshot.id,
            )
            .unwrap();
        let extra = b"valid native Blob, but not retained by the selected Project";
        let id = blob_id(extra);
        let key = remote.transport.key(&format!("objects/{id}")).unwrap();
        remote
            .transport
            .put(&key, extra.to_vec(), PutMode::Create)
            .unwrap();
        descriptor.records.push(BankRecord {
            id: id.to_string(),
            kind: Kind::Blob as u8,
            bytes: extra.len() as u64,
            etag: None,
            version: None,
            parts: Vec::new(),
        });
        let contents = encode(&descriptor).unwrap();
        let id = blob_id(&contents);
        let key = remote
            .transport
            .key(&format!("project-object-banks/{id}"))
            .unwrap();
        remote
            .transport
            .put(&key, contents, PutMode::Create)
            .unwrap();
        let key = remote
            .transport
            .key(&format!("projects/{}/refs/main", project.info().id))
            .unwrap();
        prior.bank = Some(id.to_string());
        remote
            .transport
            .put(&key, encode(&prior).unwrap(), PutMode::Update(version))
            .unwrap();
        let destination = temp.path().join("must-not-publish");
        let error = remote
            .clone_project(project.info().id, &branch, &destination, &branch)
            .unwrap_err();
        assert!(
            error.to_string().contains("outside the exact closure"),
            "{error}"
        );
        assert!(!destination.exists());
        let packed_error = remote
            .clone_packed_project(
                (project.info().id, snapshot.id),
                &branch,
                Some(id),
                (&destination, &branch),
                None,
            )
            .unwrap_err();
        assert!(
            packed_error
                .to_string()
                .contains("outside its exact closure")
        );
        assert!(!destination.exists());
    }
}
