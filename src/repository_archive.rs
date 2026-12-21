//! Portable archive of an exact repository's named history, not its worktree.
use crate::{
    bundle::{self, HashReader, HashWriter, compact},
    format::{Kind, MetadataObject},
    object::ObjectId,
    refs::BranchName,
    repository::{Repository, database, sql_error},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-REPOSITORY-REFS\x01";
const MAX_REFS: usize = 8_192;
const MAX_HEADER: usize = 4 << 20;
const MAX_APPROVED_REFS: usize = 131_072;
// Portable ref names are at most 255 ASCII bytes and need no JSON escaping.
const HEADER_BYTES_PER_REF: usize = 384;

#[derive(Clone, Copy, Default)]
pub struct RepositoryArchiveBudget {
    pub payload_bytes: Option<u64>,
    pub refs: Option<usize>,
    pub objects: Option<usize>,
}

impl From<Option<u64>> for RepositoryArchiveBudget {
    fn from(payload_bytes: Option<u64>) -> Self {
        Self {
            payload_bytes,
            refs: None,
            objects: None,
        }
    }
}

impl RepositoryArchiveBudget {
    fn ref_limit(self) -> io::Result<usize> {
        let refs = self.refs.unwrap_or(MAX_REFS);
        if (1..=MAX_APPROVED_REFS).contains(&refs) {
            Ok(refs)
        } else {
            Err(invalid(
                "repository archive ref budget must be within 1..=131,072",
            ))
        }
    }

    fn header_limit(self, refs: usize) -> usize {
        MAX_HEADER.max(refs * HEADER_BYTES_PER_REF + 1024)
    }

    fn object_limit(self) -> io::Result<usize> {
        let objects = crate::verify::graph_budget(self.objects)?;
        if u32::try_from(objects).is_err() {
            return Err(invalid(
                "repository archive object budget exceeds its wire count",
            ));
        }
        Ok(objects)
    }

    fn compact_limits(self, header: usize, objects: usize) -> io::Result<compact::Limits> {
        if objects == bundle::MAX_COUNT {
            return self
                .payload_bytes
                .map_or(Ok(compact::Limits::with_header(header)), |limit| {
                    compact::Limits::with_header_budget(header, limit)
                });
        }
        let native = self
            .payload_bytes
            .unwrap_or(bundle::MAX_BYTES)
            .checked_add(objects as u64 * 41 + header as u64 + 128)
            .ok_or_else(|| invalid("repository archive decoded byte budget overflows"))?;
        compact::Limits::with_wire_budget(native)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Branch,
    LightweightTag,
    AnnotatedTag,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedRef {
    pub name: String,
    pub id: String,
    pub kind: RefKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    schema: u8,
    repository: Uuid,
    default_branch: String,
    active_branch: String,
    refs: Vec<NamedRef>,
    #[serde(default, skip_serializing_if = "false_value")]
    selected_refs_only: bool,
}

#[derive(Debug, Serialize)]
pub struct RepositoryArchive {
    pub repository: Uuid,
    pub default_branch: String,
    pub active_branch: String,
    pub refs: Vec<NamedRef>,
    pub objects: usize,
    pub payload_bytes: u64,
    #[serde(skip_serializing_if = "false_value")]
    pub selected_refs_only: bool,
}

/// Canonical declarations from the prefix, before reading or verifying any records.
#[derive(Debug, Serialize)]
pub struct RepositoryArchiveInspection {
    pub repository: Uuid,
    pub default_branch: String,
    pub active_branch: String,
    pub refs: Vec<NamedRef>,
    pub selected_refs_only: bool,
    pub declared_objects: usize,
    pub encoded_archive_bytes: u64,
    pub compact: bool,
    pub payload_verified: bool,
}

fn read_archive_prefix(
    reader: &mut impl Read,
    refs: usize,
    header_limit: usize,
) -> io::Result<(Header, usize)> {
    let mut magic = [0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != *MAGIC {
        return Err(invalid("unsupported repository named-ref archive version"));
    }
    let length = u32::from_le_bytes(read(reader)?) as usize;
    if !(1..=header_limit).contains(&length) {
        return Err(invalid("repository archive header exceeds its byte limit"));
    }
    let mut encoded = vec![0; length];
    reader.read_exact(&mut encoded)?;
    let header: Header = serde_json::from_slice(&encoded).map_err(io::Error::other)?;
    if header.refs.len() > refs {
        return Err(invalid("repository archive exceeds its ref count budget"));
    }
    if serde_json::to_vec(&header).map_err(io::Error::other)? != encoded {
        return Err(invalid("repository archive header is not canonical"));
    }
    header.roots()?;
    let count = u32::from_le_bytes(read(reader)?) as usize;
    Ok((header, count))
}

/// Inspect logical branch roles and declared count, without verifying payloads
/// or creating scratch files. A large archive can be inspected even when it
/// does not fit the caller's proposed restoration budget.
pub fn inspect_refs(
    input: &Path,
    ref_budget: Option<usize>,
) -> io::Result<RepositoryArchiveInspection> {
    let admission = RepositoryArchiveBudget {
        refs: ref_budget,
        ..Default::default()
    };
    let max_refs = admission.ref_limit()?;
    let max_header = admission.header_limit(max_refs);
    let file = crate::io::open_regular_nofollow(input)?;
    let encoded_archive_bytes = file.metadata()?.len();
    let mut stream = compact::Input::from_stream(
        file,
        compact::Limits::with_native((MAGIC.len() + 8 + max_header) as u64),
    )?;
    let compact = matches!(stream, compact::Input::Compact(_));
    let (header, declared_objects) = read_archive_prefix(&mut stream, max_refs, max_header)?;
    if declared_objects == 0 {
        return Err(invalid("named-ref archive declares no objects"));
    }
    Ok(RepositoryArchiveInspection {
        repository: header.repository,
        default_branch: header.default_branch,
        active_branch: header.active_branch,
        refs: header.refs,
        selected_refs_only: header.selected_refs_only,
        declared_objects,
        encoded_archive_bytes,
        compact,
        payload_verified: false,
    })
}

fn false_value(value: &bool) -> bool {
    !value
}

/// An explicitly scoped archive never claims to contain the whole ref set.
pub struct ArchiveRefSelection<'a> {
    pub branches: &'a [BranchName],
    pub tags: &'a [crate::tags::TagName],
    pub default: Option<&'a BranchName>,
    pub active: Option<&'a BranchName>,
}

#[derive(Debug, Serialize)]
pub struct PackedRepositoryArchive {
    pub archive: RepositoryArchive,
    pub pack: crate::pool::PackAttachment,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub additional_packs: Vec<crate::pool::PackAttachment>,
    pub minimum_repository_schema: u32,
}

impl RefKind {
    fn namespace(&self) -> &'static str {
        match self {
            Self::Branch => "branch",
            Self::LightweightTag | Self::AnnotatedTag => "tag",
        }
    }

    fn native(&self) -> Kind {
        match self {
            Self::Branch | Self::LightweightTag => Kind::Commit,
            Self::AnnotatedTag => Kind::Tag,
        }
    }
}

impl Header {
    #[cfg(test)]
    fn capture(repo: &Repository, selection: Option<&ArchiveRefSelection<'_>>) -> io::Result<Self> {
        Self::capture_bounded(repo, selection, MAX_REFS)
    }

    fn capture_bounded(
        repo: &Repository,
        selection: Option<&ArchiveRefSelection<'_>>,
        ref_limit: usize,
    ) -> io::Result<Self> {
        let mut db = database(&repo.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let active_branch = crate::workspace::active_branch(&tx)?.as_str().to_owned();
        let (repository, default_branch): (String, String) = tx
            .query_row(
                "SELECT uuid,default_branch FROM repository WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(sql_error)?;
        let repository: Uuid = repository.parse().map_err(io::Error::other)?;
        if repository != repo.info().id {
            return Err(invalid(
                "repository identity changed during archive selection",
            ));
        }
        let mut default_branch = default_branch;
        let mut active_branch = active_branch;
        let mut refs = if let Some(selection) = selection {
            let branches: BTreeSet<_> = selection.branches.iter().map(BranchName::as_str).collect();
            let tags: BTreeSet<_> = selection
                .tags
                .iter()
                .map(crate::tags::TagName::as_str)
                .collect();
            if branches.is_empty()
                || branches.len() != selection.branches.len()
                || tags.len() != selection.tags.len()
                || branches.len() + tags.len() > ref_limit
            {
                return Err(invalid(
                    "select distinct branch and tag names within archive ref budget",
                ));
            }
            default_branch = selected_role(&branches, selection.default, &default_branch)?;
            active_branch = selected_role(&branches, selection.active, &active_branch)?;
            let mut query = tx
                .prepare("SELECT object_id FROM refs WHERE namespace=?1 AND name=?2")
                .map_err(sql_error)?;
            let mut chosen = Vec::with_capacity(branches.len() + tags.len());
            for (kind, names) in [(RefKind::Branch, branches), (RefKind::LightweightTag, tags)] {
                for name in names {
                    let raw: [u8; 32] = query
                        .query_row(params![kind.namespace(), name], |row| row.get(0))
                        .optional()
                        .map_err(sql_error)?
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::NotFound,
                                format!("selected {} ref does not exist: {name}", kind.namespace()),
                            )
                        })?;
                    chosen.push(NamedRef {
                        name: name.to_owned(),
                        id: ObjectId(raw).to_string(),
                        kind: kind.clone(),
                    });
                }
            }
            chosen
        } else {
            let mut statement = tx
                .prepare(
                    "SELECT namespace,name,object_id FROM refs ORDER BY namespace,name LIMIT ?1",
                )
                .map_err(sql_error)?;
            let mut rows = statement.query([ref_limit + 1]).map_err(sql_error)?;
            let mut refs = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                if refs.len() == ref_limit {
                    return Err(invalid("repository archive exceeds its ref count limit"));
                }
                let namespace: String = row.get(0).map_err(sql_error)?;
                let kind = match namespace.as_str() {
                    "branch" => RefKind::Branch,
                    "tag" => RefKind::LightweightTag, // resolved from immutable bytes after commit
                    _ => return Err(invalid("unknown repository ref namespace")),
                };
                refs.push(NamedRef {
                    name: row.get(1).map_err(sql_error)?,
                    id: ObjectId(row.get::<_, [u8; 32]>(2).map_err(sql_error)?).to_string(),
                    kind,
                });
            }
            refs
        };
        tx.commit().map_err(sql_error)?;
        for row in &mut refs {
            if row.kind == RefKind::LightweightTag
                && tag_kind(repo, &row.name, row.id.parse().map_err(io::Error::other)?)?
                    == Kind::Tag
            {
                row.kind = RefKind::AnnotatedTag;
            }
        }
        let header = Self {
            schema: if selection.is_some() { 2 } else { 1 },
            repository,
            default_branch,
            active_branch,
            refs,
            selected_refs_only: selection.is_some(),
        };
        header.roots()?;
        Ok(header)
    }

    fn roots(&self) -> io::Result<Vec<(Kind, ObjectId)>> {
        if !matches!(
            (self.schema, self.selected_refs_only),
            (1, false) | (2, true)
        ) || self.repository.is_nil()
            || !(1..=MAX_APPROVED_REFS).contains(&self.refs.len())
        {
            return Err(invalid(
                "repository archive identity or ref count is invalid",
            ));
        }
        self.default_branch
            .parse::<BranchName>()
            .map_err(io::Error::other)?;
        self.active_branch
            .parse::<BranchName>()
            .map_err(io::Error::other)?;
        let mut previous = None;
        let mut has_default = false;
        let mut has_active = false;
        let mut roots = Vec::with_capacity(self.refs.len());
        for row in &self.refs {
            row.name.parse::<BranchName>().map_err(io::Error::other)?;
            let name = (row.kind.namespace(), row.name.as_str());
            if previous.is_some_and(|prior| prior >= name) {
                return Err(invalid(
                    "repository archive refs are not canonical and unique",
                ));
            }
            previous = Some(name);
            if row.kind == RefKind::Branch {
                has_default |= row.name == self.default_branch;
                has_active |= row.name == self.active_branch;
            }
            roots.push((row.kind.native(), row.id.parse().map_err(io::Error::other)?));
        }
        if !has_default || !has_active {
            return Err(invalid(
                "repository archive default and active branches must name archived branch refs",
            ));
        }
        Ok(roots)
    }

    fn closure(&self, repo: &Repository, objects: usize) -> io::Result<BTreeMap<ObjectId, Kind>> {
        // Emission or provisional ingestion verifies every Blob byte.
        self.closure_checked(repo, objects, |_| Ok(()))
    }

    fn closure_checked(
        &self,
        repo: &Repository,
        objects: usize,
        check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    ) -> io::Result<BTreeMap<ObjectId, Kind>> {
        let roots = self.roots()?;
        for (row, &(kind, id)) in self.refs.iter().zip(&roots) {
            if row.kind != RefKind::Branch && tag_kind(repo, &row.name, id)? != kind {
                return Err(invalid("archive tag kind does not match its exact ref"));
            }
        }
        let mut records = BTreeMap::new();
        crate::verify::walk_with_blob_check_and_budget(
            repo,
            roots,
            objects,
            |kind, id| {
                if records.insert(id, kind).is_some_and(|prior| prior != kind) {
                    return Err(invalid("archive uses one identity as multiple kinds"));
                }
                Ok(())
            },
            check_blob,
        )?;
        Ok(records)
    }

    fn receipt(self, count: usize, bytes: u64) -> RepositoryArchive {
        RepositoryArchive {
            repository: self.repository,
            default_branch: self.default_branch,
            active_branch: self.active_branch,
            refs: self.refs,
            objects: count,
            payload_bytes: bytes,
            selected_refs_only: self.selected_refs_only,
        }
    }
}

fn selected_role(
    selected: &BTreeSet<&str>,
    specified: Option<&BranchName>,
    original: &str,
) -> io::Result<String> {
    if let Some(name) = specified {
        if !selected.contains(name.as_str()) {
            return Err(invalid(
                "explicit archived branch role is outside the selection",
            ));
        }
        return Ok(name.as_str().to_owned());
    }
    if selected.contains(original) {
        return Ok(original.to_owned());
    }
    if selected.len() == 1 {
        return Ok(selected.first().expect("one selected branch").to_string());
    }
    Err(invalid(
        "choose an explicit archived active/default branch when its original role was omitted",
    ))
}

fn tag_kind(repo: &Repository, name: &str, id: ObjectId) -> io::Result<Kind> {
    match repo.pool().get_tag_or_commit(id)? {
        MetadataObject::Commit(_) => Ok(Kind::Commit),
        MetadataObject::Tag(tag) if tag.name == name.as_bytes() => Ok(Kind::Tag),
        _ => Err(invalid("archive tag name disagrees with its ref")),
    }
}

impl Repository {
    pub fn archive_refs(&self, into: &Path) -> io::Result<RepositoryArchive> {
        self.archive_refs_with_budget(into, false, None, None)
    }

    pub fn archive_refs_compact(&self, into: &Path) -> io::Result<RepositoryArchive> {
        self.archive_refs_with_budget(into, true, None, None)
    }

    pub fn archive_selected_refs(
        &self,
        into: &Path,
        selection: ArchiveRefSelection<'_>,
        compressed: bool,
    ) -> io::Result<RepositoryArchive> {
        self.archive_refs_with_budget(into, compressed, Some(selection), None)
    }

    pub fn archive_refs_with_budget(
        &self,
        into: &Path,
        compressed: bool,
        selection: Option<ArchiveRefSelection<'_>>,
        byte_budget: Option<u64>,
    ) -> io::Result<RepositoryArchive> {
        self.archive_refs_with_admission(into, compressed, selection, byte_budget.into())
    }

    pub fn archive_refs_with_admission(
        &self,
        into: &Path,
        compressed: bool,
        selection: Option<ArchiveRefSelection<'_>>,
        budget: RepositoryArchiveBudget,
    ) -> io::Result<RepositoryArchive> {
        let refs = budget.ref_limit()?;
        let object_limit = budget.object_limit()?;
        let header_limit = budget.header_limit(refs);
        let limits = compressed
            .then(|| budget.compact_limits(header_limit, object_limit))
            .transpose()?;
        let header = Header::capture_bounded(self, selection.as_ref(), refs)?;
        let encoded = serde_json::to_vec(&header).map_err(io::Error::other)?;
        if encoded.len() > header_limit {
            return Err(invalid("repository archive header exceeds its byte limit"));
        }
        let objects = header.closure(self, object_limit)?;
        if !(1..=object_limit).contains(&objects.len()) {
            return Err(invalid("bundle object count exceeds bounds"));
        }
        let byte_budget = budget.payload_bytes;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut draft = tempfile::NamedTempFile::new_in(parent)?;
        let bytes = if let Some(limits) = limits {
            let mut output = compact::start(draft.as_file_mut())?;
            let bytes = write_archive_body(self, &objects, &encoded, &mut output, byte_budget)?;
            output.finish()?;
            compact::check_stored(draft.as_file(), limits)?;
            bytes
        } else {
            write_archive_body(self, &objects, &encoded, draft.as_file_mut(), byte_budget)?
        };
        draft.as_file().sync_all()?;
        draft.persist_noclobber(into).map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(header.receipt(objects.len(), bytes))
    }
}

fn write_archive_body(
    repo: &Repository,
    objects: &BTreeMap<ObjectId, Kind>,
    header: &[u8],
    sink: &mut impl Write,
    byte_budget: Option<u64>,
) -> io::Result<u64> {
    let mut bytes = 0;
    let checksum = {
        let mut writer = HashWriter::new(&mut *sink);
        writer.write_all(MAGIC)?;
        writer.write_all(&(header.len() as u32).to_le_bytes())?;
        writer.write_all(header)?;
        writer.write_all(&(objects.len() as u32).to_le_bytes())?;
        bundle::write_records_with_budget(repo, objects, &mut writer, &mut bytes, byte_budget)?;
        writer.hash.finalize()
    };
    sink.write_all(checksum.as_bytes())?;
    Ok(bytes)
}

pub fn restore_refs(input: &Path, into: &Path) -> io::Result<RepositoryArchive> {
    restore_refs_with_budget(input, into, None)
}

pub fn restore_refs_with_budget(
    input: &Path,
    into: &Path,
    byte_budget: Option<u64>,
) -> io::Result<RepositoryArchive> {
    restore_refs_with_admission(input, into, byte_budget.into())
}

pub fn restore_refs_with_admission(
    input: &Path,
    into: &Path,
    budget: RepositoryArchiveBudget,
) -> io::Result<RepositoryArchive> {
    restore_refs_layout(input, into, false, CheckoutMode::None, budget).map(|result| result.archive)
}

#[derive(Debug, Serialize)]
pub struct CheckedOutRepositoryArchive {
    pub archive: RepositoryArchive,
    pub checkout: crate::materialize::Materialized,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_links: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<crate::pool::PackAttachment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub additional_packs: Vec<crate::pool::PackAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_repository_schema: Option<u32>,
}

pub fn restore_refs_checkout(
    input: &Path,
    into: &Path,
    packed: bool,
) -> io::Result<CheckedOutRepositoryArchive> {
    restore_refs_checkout_with_budget(input, into, packed, None)
}

pub fn restore_refs_checkout_with_budget(
    input: &Path,
    into: &Path,
    packed: bool,
    byte_budget: Option<u64>,
) -> io::Result<CheckedOutRepositoryArchive> {
    restore_refs_checkout_with_admission(input, into, packed, byte_budget.into())
}

pub fn restore_refs_checkout_with_admission(
    input: &Path,
    into: &Path,
    packed: bool,
    budget: RepositoryArchiveBudget,
) -> io::Result<CheckedOutRepositoryArchive> {
    restore_refs_checkout_with_link_policy(input, into, packed, budget, false)
}

/// Permit checked native links only inside the private, fresh checkout.
pub fn restore_refs_checkout_with_link_policy(
    input: &Path,
    into: &Path,
    packed: bool,
    budget: RepositoryArchiveBudget,
    checked_links: bool,
) -> io::Result<CheckedOutRepositoryArchive> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "archive checkout requires atomic new-directory publication",
        ));
    }
    let mode = if checked_links {
        CheckoutMode::CheckedLinks
    } else {
        CheckoutMode::Regular
    };
    let result = restore_refs_layout(input, into, packed, mode, budget)?;
    let (checkout, checked_links) = result
        .checkout
        .ok_or_else(|| invalid("archive checkout lost its receipt"))?;
    Ok(CheckedOutRepositoryArchive {
        archive: result.archive,
        checkout,
        checked_links,
        pack: result.pack,
        additional_packs: result.additional_packs,
        minimum_repository_schema: packed.then_some(bundle::PACKED_RESTORE_SCHEMA),
    })
}

pub fn restore_refs_packed(input: &Path, into: &Path) -> io::Result<PackedRepositoryArchive> {
    restore_refs_packed_with_budget(input, into, None)
}

pub fn restore_refs_packed_with_budget(
    input: &Path,
    into: &Path,
    byte_budget: Option<u64>,
) -> io::Result<PackedRepositoryArchive> {
    restore_refs_packed_with_admission(input, into, byte_budget.into())
}

pub fn restore_refs_packed_with_admission(
    input: &Path,
    into: &Path,
    budget: RepositoryArchiveBudget,
) -> io::Result<PackedRepositoryArchive> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "packed restore requires atomic new-directory publication",
        ));
    }
    let result = restore_refs_layout(input, into, true, CheckoutMode::None, budget)?;
    Ok(PackedRepositoryArchive {
        archive: result.archive,
        pack: result
            .pack
            .ok_or_else(|| invalid("named-ref packed restore lost its receipt"))?,
        additional_packs: result.additional_packs,
        minimum_repository_schema: bundle::PACKED_RESTORE_SCHEMA,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckoutMode {
    None,
    Regular,
    CheckedLinks,
}

struct RestoreLayout {
    archive: RepositoryArchive,
    pack: Option<crate::pool::PackAttachment>,
    additional_packs: Vec<crate::pool::PackAttachment>,
    checkout: Option<(crate::materialize::Materialized, Option<usize>)>,
}

fn restore_refs_layout(
    input: &Path,
    into: &Path,
    packed: bool,
    checkout_mode: CheckoutMode,
    budget: impl Into<RepositoryArchiveBudget>,
) -> io::Result<RestoreLayout> {
    restore_refs_layout_with_pack_rows(
        input,
        into,
        packed,
        checkout_mode,
        budget.into(),
        crate::blob_pack::MAX_ROWS,
    )
}

fn restore_refs_layout_with_pack_rows(
    input: &Path,
    into: &Path,
    packed: bool,
    checkout_mode: CheckoutMode,
    budget: RepositoryArchiveBudget,
    rows_per_pack: usize,
) -> io::Result<RestoreLayout> {
    let refs = budget.ref_limit()?;
    let object_limit = budget.object_limit()?;
    let byte_budget = budget.payload_bytes;
    let header_limit = budget.header_limit(refs);
    let mut reader = HashReader::new(compact::Input::open(
        crate::io::open_regular_nofollow(input)?,
        budget.compact_limits(header_limit, object_limit)?,
    )?);
    let (header, count) = read_archive_prefix(&mut reader, refs, header_limit)?;
    if !(1..=object_limit).contains(&count) {
        return Err(invalid(
            "named-ref archive exceeds its admitted object count",
        ));
    }
    bundle::restore_new(
        into,
        |target| {
            let mut bytes = 0;
            let mut attachments = Vec::new();
            let mut checkout = None;
            Repository::initialize_bundle_restore(target, Some(header.repository), |repo| {
                let (actual, builder) = if packed {
                    let (records, completed, builder) = read_named_packed_records(
                        repo,
                        count,
                        &mut reader,
                        &mut bytes,
                        byte_budget,
                        object_limit,
                        rows_per_pack,
                    )?;
                    attachments = completed;
                    (records, builder)
                } else {
                    (
                        bundle::read_private_records_with_admission(
                            repo.pool(),
                            count,
                            &mut reader,
                            &mut bytes,
                            byte_budget,
                            object_limit,
                        )?,
                        None,
                    )
                };
                let footer = read::<32>(&mut reader.source)?;
                if reader.hash.finalize().as_bytes() != &footer
                    || reader.source.read(&mut [0])? != 0
                {
                    return Err(invalid(
                        "repository archive checksum mismatch or trailing bytes",
                    ));
                }
                let expected = if packed {
                    if let Some(builder) = builder {
                        attachments.push(builder.publish()?);
                    }
                    if attachments.is_empty() {
                        return Err(invalid(
                            "packed named-ref restore requires at least one Blob",
                        ));
                    }
                    bundle::restore_cut("packed-refs-before-verify");
                    header.closure_checked(repo, object_limit, |id| repo.pool().verify_blob(id))?
                } else {
                    header.closure(repo, object_limit)?
                };
                if actual != expected {
                    return Err(invalid(
                        "archive records differ from the exact named-ref closure",
                    ));
                }
                if packed {
                    bundle::fence_reader(repo)?;
                }
                install_refs(repo, &header)?;
                if checkout_mode != CheckoutMode::None {
                    let active: BranchName =
                        header.active_branch.parse().map_err(io::Error::other)?;
                    let tip = repo
                        .read_branch(&active)?
                        .ok_or_else(|| invalid("archive checkout has no active branch tip"))?;
                    bundle::restore_cut("refs-before-checkout");
                    checkout = Some(repo.materialize_pending_archive(
                        tip,
                        checkout_mode == CheckoutMode::CheckedLinks,
                    )?);
                    bundle::restore_cut("refs-after-checkout");
                }
                if packed {
                    bundle::restore_cut("packed-refs-before-ready");
                }
                Ok(())
            })?;
            let mut packs = attachments.into_iter();
            Ok(RestoreLayout {
                archive: header.receipt(count, bytes),
                pack: packs.next(),
                additional_packs: packs.collect(),
                checkout,
            })
        },
        || {},
    )
}

fn read_named_packed_records(
    repo: &Repository,
    count: usize,
    input: &mut impl Read,
    total: &mut u64,
    byte_budget: Option<u64>,
    object_limit: usize,
    rows_per_pack: usize,
) -> io::Result<bundle::ArchivePackedRecords> {
    bundle::read_multi_packed_records(
        repo,
        count,
        input,
        total,
        bundle::PackedArchiveRead {
            byte_budget,
            object_limit,
            rows_per_pack,
            data_end_limit: crate::blob_pack::MAX_BYTES,
            between_packs: "packed-refs-between-packs",
        },
    )
}

fn install_refs(repo: &Repository, header: &Header) -> io::Result<()> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db.transaction().map_err(sql_error)?;
    tx.execute(
        "UPDATE repository SET default_branch=?1 WHERE singleton=1",
        [&header.default_branch],
    )
    .map_err(sql_error)?;
    crate::workspace::ensure_workspace(&tx)?;
    tx.execute(
        "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
        [&header.active_branch],
    )
    .map_err(sql_error)?;
    {
        let mut insert = tx
            .prepare("INSERT INTO refs(namespace,name,object_id) VALUES(?1,?2,?3)")
            .map_err(sql_error)?;
        for row in &header.refs {
            let id: ObjectId = row.id.parse().map_err(io::Error::other)?;
            insert
                .execute(params![row.kind.namespace(), row.name, &id.0[..]])
                .map_err(sql_error)?;
        }
    }
    validate_roots(&tx, &header.refs)?;
    tx.commit().map_err(sql_error)
}

fn validate_roots(db: &Connection, expected: &[NamedRef]) -> io::Result<()> {
    let mut statement = db
        .prepare("SELECT namespace,name,object_id FROM refs ORDER BY namespace,name")
        .map_err(sql_error)?;
    let mut rows = statement.query([]).map_err(sql_error)?;
    for row in expected {
        let read = rows
            .next()
            .map_err(sql_error)?
            .ok_or_else(|| invalid("archive ref was not installed"))?;
        let namespace: String = read.get(0).map_err(sql_error)?;
        let name: String = read.get(1).map_err(sql_error)?;
        let id = ObjectId(read.get::<_, [u8; 32]>(2).map_err(sql_error)?);
        if namespace != row.kind.namespace() || name != row.name || id.to_string() != row.id {
            return Err(invalid(
                "installed repository archive ref differs from its header",
            ));
        }
    }
    if rows.next().map_err(sql_error)?.is_some() {
        return Err(invalid("unexpected ref after restore"));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct RepositoryArchiveStreamCheck {
    pub archive: RepositoryArchive,
    pub retained_metadata_bytes: u64,
    pub restore_rehearsed: bool,
}

/// Check checksum, recorded roles, exact typed closure and every payload
/// without creating a recovery repository. Not a restore rehearsal.
pub fn check_refs_streamed(
    input: &Path,
    budget: RepositoryArchiveBudget,
    metadata_budget: Option<u64>,
) -> io::Result<RepositoryArchiveStreamCheck> {
    use crate::bundle::stream_verify::{DEFAULT_METADATA_BUDGET, StreamVerifiedRecords};
    let refs = budget.ref_limit()?;
    let objects = budget.object_limit()?;
    let header_limit = budget.header_limit(refs);
    let mut reader = HashReader::new(compact::Input::open(
        crate::io::open_regular_nofollow(input)?,
        budget.compact_limits(header_limit, objects)?,
    )?);
    let (header, count) = read_archive_prefix(&mut reader, refs, header_limit)?;
    if !(1..=objects).contains(&count) {
        return Err(invalid(
            "named-ref archive exceeds its admitted object count",
        ));
    }
    let mut bytes = 0;
    let recorded = StreamVerifiedRecords::read(
        &mut reader,
        count,
        &mut bytes,
        budget.payload_bytes,
        metadata_budget.unwrap_or(DEFAULT_METADATA_BUDGET),
    )?;
    let footer = read::<32>(&mut reader.source)?;
    if reader.hash.finalize().as_bytes() != &footer || reader.source.read(&mut [0])? != 0 {
        return Err(invalid(
            "repository archive checksum mismatch or trailing bytes",
        ));
    }
    let roots = header.roots()?;
    for (reference, &(kind, id)) in header.refs.iter().zip(&roots) {
        if kind == Kind::Tag {
            let MetadataObject::Tag(tag) = recorded.metadata(id, kind)? else {
                return Err(invalid(
                    "named archive ref does not contain its annotated tag",
                ));
            };
            if tag.name != reference.name.as_bytes() {
                return Err(invalid("archive tag name disagrees with its ref"));
            }
        }
    }
    recorded.check_closure(roots, objects, |_, _| Ok(()))?;
    Ok(RepositoryArchiveStreamCheck {
        archive: header.receipt(count, bytes),
        retained_metadata_bytes: recorded.retained_metadata_bytes,
        restore_rehearsed: false,
    })
}

pub fn verify_refs(input: &Path, scratch: Option<&Path>) -> io::Result<RepositoryArchive> {
    verify_refs_with_budget(input, scratch, None)
}

pub fn verify_refs_with_budget(
    input: &Path,
    scratch: Option<&Path>,
    byte_budget: Option<u64>,
) -> io::Result<RepositoryArchive> {
    verify_refs_with_admission(input, scratch, byte_budget.into())
}

pub fn verify_refs_with_admission(
    input: &Path,
    scratch: Option<&Path>,
    budget: RepositoryArchiveBudget,
) -> io::Result<RepositoryArchive> {
    verify_refs_layout(input, scratch, budget, false)
}

pub fn verify_packed_refs_with_admission(
    input: &Path,
    scratch: Option<&Path>,
    budget: RepositoryArchiveBudget,
) -> io::Result<RepositoryArchive> {
    verify_refs_layout(input, scratch, budget, true)
}

fn verify_refs_layout(
    input: &Path,
    scratch: Option<&Path>,
    budget: RepositoryArchiveBudget,
    packed: bool,
) -> io::Result<RepositoryArchive> {
    let temp = match scratch {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let location = temp.path().join("repository");
    let receipt = if packed {
        restore_refs_packed_with_admission(input, &location, budget)?.archive
    } else {
        restore_refs_with_admission(input, &location, budget)?
    };
    let repo = Repository::open(&location)?;
    let actual = Header::capture_bounded(&repo, None, budget.ref_limit()?)?;
    let deep = repo.verify_with_object_budget(true, budget.objects)?;
    let count = deep.objects.commits + deep.objects.trees + deep.objects.blobs + deep.objects.tags;
    if actual.repository != receipt.repository
        || actual.refs != receipt.refs
        || actual.active_branch != receipt.active_branch
        || actual.default_branch != receipt.default_branch
        || count != receipt.objects
    {
        return Err(invalid(
            "independently opened named-ref archive differs from the verified receipt",
        ));
    }
    // Pack index readers keep file handles open until the pool is dropped.
    drop(repo);
    temp.close()?;
    Ok(receipt)
}

fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod packed_tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, process::Command};

    #[test]
    fn explicit_named_archive_object_budget_keeps_exact_bytes_and_refuses_before_visibility() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("source");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        fs::write(root.join("one"), b"archive admission fixture").unwrap();
        repo.stage_files(vec!["one".parse().unwrap()]).unwrap();
        let tip = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"exact three objects".to_vec(),
            )
            .unwrap();
        let narrow = RepositoryArchiveBudget {
            objects: Some(2),
            ..Default::default()
        };
        let exact = RepositoryArchiveBudget {
            objects: Some(3),
            ..Default::default()
        };
        for compact in [false, true] {
            let path = |name| temp.path().join(format!("{name}-{compact}"));
            let ordinary = path("ordinary");
            let admitted = path("admitted");
            let cancelled = path("denied");
            assert!(
                repo.archive_refs_with_admission(&cancelled, compact, None, narrow)
                    .is_err()
            );
            assert!(!cancelled.exists());
            repo.archive_refs_with_admission(&ordinary, compact, None, Default::default())
                .unwrap();
            repo.archive_refs_with_admission(&admitted, compact, None, exact)
                .unwrap();
            assert_eq!(fs::read(&ordinary).unwrap(), fs::read(&admitted).unwrap());
            assert!(restore_refs_packed_with_admission(&admitted, &cancelled, narrow).is_err());
            assert!(!cancelled.exists());
            let result =
                restore_refs_packed_with_admission(&admitted, &path("packed"), exact).unwrap();
            assert_eq!(result.archive.objects, 3);
            assert_eq!(result.pack.entries, 1);
            assert!(result.additional_packs.is_empty());
            let scratch = tempfile::tempdir_in(temp.path()).unwrap();
            let proof =
                verify_packed_refs_with_admission(&admitted, Some(scratch.path()), exact).unwrap();
            assert_eq!(proof.refs[0].id, tip.to_string());
            assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
        }
    }

    #[test]
    fn named_record_reader_splits_the_physical_pack_inside_one_private_restore() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let mut objects = BTreeMap::new();
        for n in 0..5 {
            let body = [n; 31];
            let id = repo
                .pool()
                .put_blob(body.as_slice(), body.len() as u64)
                .unwrap();
            objects.insert(id, Kind::Blob);
        }
        let mut wire = Vec::new();
        bundle::write_records_with_budget(&repo, &objects, &mut wire, &mut 0, None).unwrap();
        // Below the real format ceiling for the fixture: a compact
        // pack prefix and two uncompressed 49-byte frame headers + 31-byte
        // bodies fit exactly. The footer is counted separately by the format.
        let exact_two_data_end = 172;
        for (index, row_limit, data_limit) in [
            (0, 2, crate::blob_pack::MAX_BYTES),
            (1, crate::blob_pack::MAX_ROWS, exact_two_data_end),
        ] {
            let target = temp.path().join(format!("target-{index}"));
            fs::create_dir(&target).unwrap();
            Repository::initialize_bundle_restore(&target, None, |repo| {
                let (seen, mut packs, tail) = bundle::read_multi_packed_records(
                    repo,
                    objects.len(),
                    &mut wire.as_slice(),
                    &mut 0,
                    bundle::PackedArchiveRead {
                        byte_budget: None,
                        object_limit: objects.len(),
                        rows_per_pack: row_limit,
                        data_end_limit: data_limit,
                        between_packs: "packed-refs-between-packs",
                    },
                )?;
                assert_eq!(seen, objects);
                assert_eq!(
                    packs.iter().map(|pack| pack.entries).collect::<Vec<_>>(),
                    [2, 2]
                );
                packs.push(tail.unwrap().publish()?);
                assert_eq!(packs.last().unwrap().entries, 1);
                for id in objects.keys() {
                    repo.pool().verify_blob(*id)?;
                }
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn named_archive_budgets_are_independent_and_preserve_wire_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        fs::write(source.join("data"), vec![42; 64 << 10]).unwrap();
        repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"archive budget fixture".to_vec(),
        )
        .unwrap();

        for compressed in [false, true] {
            let path = |label: &str| dir.path().join(format!("{label}-{compressed}"));
            let before = repo
                .archive_refs_with_budget(&path("original"), compressed, None, None)
                .unwrap();
            let exact = before.payload_bytes;
            let after = repo
                .archive_refs_with_budget(&path("same"), compressed, None, Some(exact))
                .unwrap();
            assert_eq!(after.payload_bytes, exact);
            assert_eq!(
                fs::read(path("original")).unwrap(),
                fs::read(path("same")).unwrap()
            );
            let fail =
                repo.archive_refs_with_budget(&path("no-write"), compressed, None, Some(exact - 1));
            assert!(
                fail.unwrap_err()
                    .to_string()
                    .contains("decoded byte budget")
            );
            assert!(!path("no-write").exists());

            for packed in [false, true] {
                let target = path(if packed { "packed" } else { "loose" });
                let fail = restore_refs_layout(
                    &path("same"),
                    &target,
                    packed,
                    CheckoutMode::None,
                    Some(exact - 1),
                );
                assert!(
                    fail.err()
                        .unwrap()
                        .to_string()
                        .contains("decoded byte budget")
                );
                assert!(!target.exists());
                let accepted = restore_refs_layout(
                    &path("same"),
                    &target,
                    packed,
                    CheckoutMode::None,
                    Some(exact),
                )
                .unwrap();
                assert_eq!(accepted.archive.refs, before.refs);
                assert_eq!(accepted.archive.payload_bytes, exact);
            }
            assert!(
                verify_refs_with_budget(&path("same"), Some(dir.path()), Some(exact - 1)).is_err()
            );
            assert_eq!(
                verify_refs_with_budget(&path("same"), Some(dir.path()), Some(exact))
                    .unwrap()
                    .refs,
                before.refs
            );
        }
        assert!(
            RepositoryArchiveBudget::from(Some(u64::MAX))
                .compact_limits(MAX_HEADER, bundle::MAX_COUNT)
                .is_err()
        );
    }

    #[test]
    fn packed_named_cut_child() {
        let Some(input) = std::env::var_os("RAVEL_TEST_PACKED_REFS_INPUT") else {
            return;
        };
        let output = std::env::var_os("RAVEL_TEST_PACKED_REFS_OUTPUT").unwrap();
        if std::env::var_os("RAVEL_TEST_CHECKOUT_REFS_LINKS").is_some() {
            restore_refs_checkout_with_link_policy(
                Path::new(&input),
                Path::new(&output),
                true,
                Default::default(),
                true,
            )
            .unwrap();
        } else if std::env::var_os("RAVEL_TEST_CHECKOUT_REFS").is_some() {
            restore_refs_checkout(Path::new(&input), Path::new(&output), true).unwrap();
        } else if std::env::var_os("RAVEL_TEST_PACKED_REFS_SPLIT").is_some() {
            restore_refs_layout_with_pack_rows(
                Path::new(&input),
                Path::new(&output),
                true,
                CheckoutMode::None,
                Default::default(),
                1,
            )
            .unwrap();
        } else {
            restore_refs_packed(Path::new(&input), Path::new(&output)).unwrap();
        }
        panic!("expected named packed restore process cut");
    }

    #[test]
    fn named_packed_restore_cut_never_exposes_a_partial_ref_set() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let main = "main".parse().unwrap();
        let side = "review".parse().unwrap();
        let who = Identity {
            name: b"Named fixture".to_vec(),
            email: b"named@example.test".to_vec(),
            seconds: 7,
            offset_minutes: 0,
        };
        fs::write(source.join("file"), b"base").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let base = repo
            .commit_staged(&main, who.clone(), b"base".to_vec())
            .unwrap();
        repo.compare_and_set_branch(&side, None, base).unwrap();
        assert!(repo.switch_identical(&side).unwrap());
        fs::write(source.join("file"), b"side contents").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let tip = repo
            .commit_staged(&side, who.clone(), b"side".to_vec())
            .unwrap();
        let tag_name = "release".parse().unwrap();
        let tag = repo
            .create_tag(&tag_name, base, Some((who, b"kept exact tag".to_vec())))
            .unwrap();
        let input = temporary.path().join("complete");
        repo.archive_refs_compact(&input).unwrap();
        let output = temporary.path().join("new-repo");
        for (variable, boundary, exit) in [
            ("RAVEL_TEST_LIVE_PACK_CUT", "staged-payload", 77),
            ("RAVEL_TEST_LIVE_PACK_CUT", "after-catalog-commit", 77),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-refs-before-verify", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-refs-before-ready", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "before-directory", 81),
        ] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "repository_archive::packed_tests::packed_named_cut_child",
                ])
                .env("RAVEL_TEST_PACKED_REFS_INPUT", &input)
                .env("RAVEL_TEST_PACKED_REFS_OUTPUT", &output)
                .env(variable, boundary)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(exit), "{boundary}: {result:?}");
            assert!(!output.exists());
        }
        let boundary = "packed-refs-between-packs";
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "repository_archive::packed_tests::packed_named_cut_child",
            ])
            .env("RAVEL_TEST_PACKED_REFS_INPUT", &input)
            .env("RAVEL_TEST_PACKED_REFS_OUTPUT", &output)
            .env("RAVEL_TEST_PACKED_REFS_SPLIT", "1")
            .env("RAVEL_TEST_BUNDLE_CUT", boundary)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(81), "{boundary}: {result:?}");
        assert!(!output.exists());

        for boundary in [
            "refs-before-checkout",
            "refs-after-checkout",
            "before-directory",
        ] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "repository_archive::packed_tests::packed_named_cut_child",
                ])
                .env("RAVEL_TEST_PACKED_REFS_INPUT", &input)
                .env("RAVEL_TEST_PACKED_REFS_OUTPUT", &output)
                .env("RAVEL_TEST_CHECKOUT_REFS", "1")
                .env("RAVEL_TEST_BUNDLE_CUT", boundary)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(81), "{boundary}: {result:?}");
            assert!(!output.exists());
        }
        let result = restore_refs_packed(&input, &output).unwrap();
        assert_eq!(result.pack.entries, 2);
        let fresh = Repository::open(&output).unwrap();
        assert_eq!(fresh.info().id, repo.info().id);
        assert_eq!(fresh.current_branch().unwrap(), side);
        assert_eq!(fresh.read_branch(&main).unwrap(), Some(base));
        assert_eq!(fresh.read_branch(&side).unwrap(), Some(tip));
        assert_eq!(fresh.tags().unwrap()[0].id, tag.id);
        fresh.verify(true).unwrap();
    }

    #[test]
    fn checked_archive_does_not_turn_a_dangling_link_into_a_worktree() {
        use crate::format::{Commit, MetadataObject, Mode, TreeEntry};
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("owner");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let pool = repo.pool();
        let target: &[u8] = b"missing-target";
        let body = pool.put_blob(target, target.len() as u64).unwrap();
        let tree = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"retained-link".to_vec(),
                mode: Mode::Symlink,
                child: body,
            }]))
            .unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = pool
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: Vec::new(),
                author: who.clone(),
                committer: who,
                message: b"retain a not-checkoutable Git-style link".to_vec(),
            }))
            .unwrap();
        repo.compare_and_set_branch(&"main".parse().unwrap(), None, commit)
            .unwrap();
        let archive = tmp.path().join("retained.ravel");
        repo.archive_refs(&archive).unwrap();
        let recovered = tmp.path().join("metadata-only");
        restore_refs(&archive, &recovered).unwrap();
        let read = Repository::open(&recovered).unwrap();
        assert_eq!(
            read.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(commit)
        );
        read.verify(true).unwrap();
        let no_checkout = tmp.path().join("checked-destination");
        assert!(
            restore_refs_checkout_with_link_policy(
                &archive,
                &no_checkout,
                false,
                Default::default(),
                true
            )
            .is_err()
        );
        assert!(!no_checkout.exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn packed_checked_archive_links_survive_both_prepublication_cuts() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let owner = home.join("owner");
        fs::create_dir(&owner).unwrap();
        let repo = Repository::initialize(&owner).unwrap();
        let main = "main".parse().unwrap();
        fs::create_dir(owner.join("assets")).unwrap();
        fs::write(owner.join("assets/item.txt"), b"checked contents").unwrap();
        symlink("assets", owner.join("asset-dir")).unwrap();
        symlink("assets/item.txt", owner.join("asset-file")).unwrap();
        repo.stage_files_and_links(
            ["asset-dir", "asset-file", "assets/item.txt"]
                .map(|p| p.parse().unwrap())
                .to_vec(),
        )
        .unwrap();
        let author = crate::format::Identity {
            name: b"Archive Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = repo
            .commit_staged(&main, author, b"exact portable links".to_vec())
            .unwrap();
        let id = repo.info().id;
        let archive = home.join("portable.ravel");
        repo.archive_refs(&archive).unwrap();
        drop(repo);
        fs::rename(&owner, home.join("owner-offline")).unwrap();
        let into = home.join("recovered");
        assert!(restore_refs_checkout(&archive, &into, true).is_err());
        assert!(!into.exists());
        for event in ["refs-after-checkout", "before-directory"] {
            let run = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "repository_archive::packed_tests::packed_named_cut_child",
                ])
                .env("RAVEL_TEST_PACKED_REFS_INPUT", &archive)
                .env("RAVEL_TEST_PACKED_REFS_OUTPUT", &into)
                .env("RAVEL_TEST_CHECKOUT_REFS_LINKS", "1")
                .env("RAVEL_TEST_BUNDLE_CUT", event)
                .output()
                .unwrap();
            assert_eq!(run.status.code(), Some(81), "{event}: {run:?}");
            assert!(!into.exists());
        }
        let receipt =
            restore_refs_checkout_with_link_policy(&archive, &into, true, Default::default(), true)
                .unwrap();
        assert_eq!(receipt.checked_links, Some(2));
        assert!(receipt.pack.is_some());
        let fresh = Repository::open(&into).unwrap();
        assert_eq!(fresh.info().id, id);
        assert_eq!(fresh.read_branch(&main).unwrap(), Some(commit));
        assert_eq!(
            fs::read_link(into.join("asset-file")).unwrap(),
            Path::new("assets/item.txt")
        );
        assert_eq!(
            fs::read_link(into.join("asset-dir")).unwrap(),
            Path::new("assets")
        );
        assert_eq!(
            fs::read(into.join("asset-dir/item.txt")).unwrap(),
            b"checked contents"
        );
        assert!(fresh.workspace_status(false).unwrap().is_empty());
        fresh.verify(true).unwrap();
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn archive_roles_can_only_reference_present_branch_rows() {
        let row = |name: &str, kind| NamedRef {
            name: name.into(),
            kind,
            id: ObjectId([7; 32]).to_string(),
        };
        let mut header = Header {
            schema: 1,
            selected_refs_only: false,
            repository: Uuid::new_v4(),
            default_branch: "main".into(),
            active_branch: "work".into(),
            refs: vec![row("main", RefKind::Branch), row("work", RefKind::Branch)],
        };
        assert_eq!(header.roots().unwrap().len(), 2);
        header.refs[1].kind = RefKind::LightweightTag;
        assert!(header.roots().is_err());
        header.refs[1].kind = RefKind::Branch;
        header.default_branch = "absent".into();
        assert!(header.roots().is_err());
        header.default_branch = "main".into();
        header.active_branch = "main".into();
        assert_eq!(header.roots().unwrap().len(), 2);
    }
}

#[cfg(test)]
mod selected_archive_scale_tests {
    use super::*;
    use crate::format::Identity;

    #[test]
    fn selected_header_reads_one_branch_past_the_full_archive_ref_cap() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let repo = Repository::initialize(root).unwrap();
        std::fs::write(root.join("file"), b"retained once").unwrap();
        let branch: BranchName = "main".parse().unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let tip = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"valid target for many names".to_vec(),
            )
            .unwrap();
        let mut con = database(&root.join(".ravel"), false).unwrap();
        let tx = con.transaction().unwrap();
        {
            let mut statement = tx
                .prepare("INSERT INTO refs(namespace,name,object_id) VALUES('branch',?1,?2)")
                .unwrap();
            for index in 0..MAX_REFS {
                statement
                    .execute(params![format!("archived/{index:05}"), &tip.0[..]])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
        assert!(Header::capture(&repo, None).is_err());
        let selected: BranchName = format!("archived/{:05}", MAX_REFS - 1).parse().unwrap();
        let header = Header::capture(
            &repo,
            Some(&ArchiveRefSelection {
                branches: std::slice::from_ref(&selected),
                tags: &[],
                default: None,
                active: None,
            }),
        )
        .unwrap();
        assert!(header.selected_refs_only);
        assert_eq!(header.active_branch, selected.as_str());
        assert_eq!(header.default_branch, selected.as_str());
        assert_eq!(header.roots().unwrap(), [(Kind::Commit, tip)]);

        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let budget = RepositoryArchiveBudget {
                payload_bytes: Some(8192),
                refs: Some(MAX_REFS + 1),
                objects: None,
            };
            let complete = root.join("wide-compact-refs");
            let receipt = repo
                .archive_refs_with_admission(&complete, true, None, budget)
                .unwrap();
            assert_eq!(receipt.refs.len(), MAX_REFS + 1);
            let refused = root.join("unpublished");
            assert!(restore_refs(&complete, &refused).is_err());
            assert!(!refused.exists());
            let recovered = root.join("recovered");
            let restored =
                restore_refs_checkout_with_admission(&complete, &recovered, true, budget).unwrap();
            assert_eq!(restored.archive.refs, receipt.refs);
            assert_eq!(
                std::fs::read(recovered.join("file")).unwrap(),
                b"retained once"
            );
        }
    }
}
