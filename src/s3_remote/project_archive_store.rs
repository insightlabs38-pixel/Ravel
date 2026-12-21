//! Content-addressed offsite Project archives. The descriptor binds the
//! ordered checked body parts. It is published only after a private source
//! capture has passed complete native archive verification.
use super::{
    PART, S3Config, S3Remote, Transport, blob_id, decode, encode, invalid, project_bank::PartWriter,
};
use crate::{
    object::ObjectId,
    project_exchange::{
        ProjectArchiveBudget, ProjectArchiveStreamCheck, check_project_archive_file,
        family_frames::SectionSource,
    },
};
use object_store::path::Path as Key;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, Read, Seek},
    ops::Range,
    path::Path,
};
use uuid::Uuid;

const DESCRIPTOR_BYTES: usize = 4 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u8,
    archive_bytes: u64,
    parts: Vec<String>,
}

pub struct ProjectArchivePushRequest<'a> {
    pub path: &'a Path,
    pub scratch: &'a Path,
    pub project: Uuid,
    pub snapshot: ObjectId,
    pub archive: ProjectArchiveBudget,
    pub transfer_budget: Option<u64>,
    pub metadata_budget: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ProjectArchivePublication {
    pub selector: String,
    pub archive_bytes: u64,
    pub descriptor_bytes: usize,
    pub part_count: usize,
    pub distinct_parts: usize,
    pub newly_uploaded_bytes: u64,
    pub descriptor_created: bool,
    pub verification: ProjectArchiveStreamCheck,
}

fn manifest(transport: &Transport, id: ObjectId) -> io::Result<Key> {
    transport.key(&format!("archive-backup-descriptors/v1/{id}"))
}
fn part_key(transport: &Transport, id: ObjectId) -> io::Result<Key> {
    // Independent namespace from repository/object-bank routes. Neither
    // kind of publisher can grant authority over the other's refs.
    transport.key(&format!("archive-backup-parts/v1/{id}"))
}
pub(super) fn native_id(selector: &str) -> io::Result<Option<ObjectId>> {
    let Some(id) = selector.strip_prefix("native:") else {
        return Ok(None);
    };
    let parsed: ObjectId = id.parse().map_err(io::Error::other)?;
    if parsed.to_string() != id {
        return Err(invalid(
            "native archive selector must use the exact lowercase descriptor ID",
        ));
    }
    Ok(Some(parsed))
}

fn admit_descriptor(bytes: u64) -> io::Result<usize> {
    let count = bytes.div_ceil(PART as u64);
    if count == 0 || count > (DESCRIPTOR_BYTES as u64 - 256) / 67 {
        return Err(invalid(
            "offsite archive exceeds its descriptor metadata admission",
        ));
    }
    Ok(count as usize)
}

impl S3Remote {
    /// Publish an exact archive and no remote refs. An independent named
    /// direct S3 archive is not replaced by this operation.
    pub fn publish_project_archive(
        config: &S3Config<'_>,
        request: ProjectArchivePushRequest<'_>,
    ) -> io::Result<ProjectArchivePublication> {
        let transport = Transport::s3(config)?;
        publish(&transport, request)
    }
}

pub(super) fn publish(
    transport: &Transport,
    request: ProjectArchivePushRequest<'_>,
) -> io::Result<ProjectArchivePublication> {
    publish_with(transport, request, || Ok(()))
}

fn publish_with(
    transport: &Transport,
    request: ProjectArchivePushRequest<'_>,
    before_descriptor: impl FnOnce() -> io::Result<()>,
) -> io::Result<ProjectArchivePublication> {
    let limit = request.transfer_budget.unwrap_or(super::MAX_TOTAL);
    let mut source = crate::io::open_regular_nofollow(request.path)?;
    let bytes = source.metadata()?.len();
    if bytes > limit {
        return Err(invalid(
            "offsite archive exceeds the publication transfer budget",
        ));
    }
    let count = admit_descriptor(bytes)?;
    let mut frozen = tempfile::tempfile_in(request.scratch)?;
    if io::copy(&mut source.by_ref().take(bytes), &mut frozen)? != bytes
        || source.read(&mut [0])? != 0
    {
        return Err(invalid(
            "Project archive changed length during private capture",
        ));
    }
    frozen.rewind()?;
    let verification = check_project_archive_file(
        frozen.try_clone()?,
        request.scratch,
        request.archive,
        request.metadata_budget,
        Some((request.project, request.snapshot)),
    )?;
    // Fix the complete encoded layout before performing any writes. The
    // exact digest also makes an interrupted attempt safely replayable.
    let mut names = Vec::with_capacity(count);
    let mut distinct = BTreeMap::new();
    frozen.rewind()?;
    let mut indexing = PartWriter::new(|bytes: Vec<u8>| {
        let id = blob_id(&bytes);
        if distinct
            .insert(id, bytes.len())
            .is_some_and(|len| len != bytes.len())
        {
            return Err(invalid(
                "offsite archive assigns two lengths to the same body part",
            ));
        }
        names.push(id);
        Ok(())
    });
    if io::copy(&mut frozen, &mut indexing)? != bytes {
        return Err(invalid(
            "verified Project archive has the wrong encoded length",
        ));
    }
    indexing.finish()?;
    if names.len() != count {
        return Err(invalid(
            "verified Project archive did not fill its part layout",
        ));
    }
    let raw = encode(&Descriptor {
        schema: 1,
        archive_bytes: bytes,
        parts: names.iter().map(ToString::to_string).collect(),
    })?;
    if raw.len() > DESCRIPTOR_BYTES
        || bytes
            .checked_add(raw.len() as u64)
            .is_none_or(|v| v > limit)
    {
        return Err(invalid(
            "offsite archive and descriptor exceed the publication budget",
        ));
    }
    let id = blob_id(&raw);
    let key = manifest(transport, id)?;
    let already = transport.get(&key, DESCRIPTOR_BYTES)?;
    if let Some(existing) = &already {
        if existing.bytes != raw {
            return Err(invalid(
                "existing offsite archive descriptor does not match its identity",
            ));
        }
    } else {
        transport.require_conditional_puts()?;
    }
    let reconcile = already.is_some();
    let mut sent = BTreeSet::new();
    let mut uploaded = 0;
    let mut ids = names.iter();
    frozen.rewind()?;
    let mut writer = PartWriter::new(|body: Vec<u8>| {
        let expected = *ids
            .next()
            .ok_or_else(|| invalid("archive has an extra body part"))?;
        if blob_id(&body) != expected {
            return Err(invalid(
                "Project archive changed after verifying its private capture",
            ));
        }
        if sent.insert(expected) {
            let (_, new_bytes) =
                transport.confirm_batch(vec![(part_key(transport, expected)?, body)], reconcile)?;
            uploaded += new_bytes;
        }
        Ok(())
    });
    if io::copy(&mut frozen, &mut writer)? != bytes {
        return Err(invalid("Project archive changed length during publication"));
    }
    writer.finish()?;
    if ids.next().is_some() {
        return Err(invalid("Project archive lost an expected body part"));
    }
    // Returning before this point leaves only body keys, never a
    // descriptor that names a partial archive.
    before_descriptor()?;
    let descriptor_bytes = raw.len();
    let (written, descriptor_upload) = transport.confirm_batch(vec![(key, raw)], reconcile)?;
    Ok(ProjectArchivePublication {
        selector: format!("native:{id}"),
        archive_bytes: bytes,
        descriptor_bytes,
        part_count: count,
        distinct_parts: sent.len(),
        newly_uploaded_bytes: uploaded + descriptor_upload,
        descriptor_created: written != 0,
        verification,
    })
}

pub(super) struct PartArchive<'a> {
    transport: &'a Transport,
    total: u64,
    parts: Vec<ObjectId>,
    // Keep one active body part and one recent catalog/body part. A
    // framed index can alternate probing its trailer and first frame.
    cached: VecDeque<(ObjectId, Vec<u8>)>,
    visited: Vec<bool>,
    pub(super) fetched: u64,
    pub(super) part_requests: u64,
    pub(super) descriptor_bytes: usize,
    wire_cap: u64,
    minimum_full_wire: u64,
}

impl<'a> PartArchive<'a> {
    pub(super) fn open(
        transport: &'a Transport,
        id: ObjectId,
        limit: Option<u64>,
    ) -> io::Result<Self> {
        let wire_cap = limit.unwrap_or(super::MAX_TOTAL);
        let bound =
            usize::try_from(wire_cap.min(DESCRIPTOR_BYTES as u64)).map_err(io::Error::other)?;
        let raw = transport
            .get(&manifest(transport, id)?, bound)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "offsite native archive descriptor is absent",
                )
            })?
            .bytes;
        if blob_id(&raw) != id {
            return Err(invalid(
                "offsite native archive descriptor ID does not match the selector",
            ));
        }
        let layout: Descriptor = decode(&raw)?;
        let count = admit_descriptor(layout.archive_bytes)?;
        if layout.schema != 1 || layout.parts.len() != count {
            return Err(invalid(
                "offsite native archive descriptor has an invalid part layout",
            ));
        }
        let parts =
            super::repository_segments::decode_part_ids(layout.parts.iter().map(String::as_str))?;
        let mut lengths = BTreeMap::new();
        for (ordinal, &id) in parts.iter().enumerate() {
            let length = (layout.archive_bytes - ordinal as u64 * PART as u64).min(PART as u64);
            if lengths
                .insert(id, length)
                .is_some_and(|prior| prior != length)
            {
                return Err(invalid(
                    "offsite native archive assigns inconsistent lengths to one part",
                ));
            }
        }
        let minimum_full_wire = lengths.into_values().sum::<u64>() + raw.len() as u64;
        Ok(Self {
            transport,
            total: layout.archive_bytes,
            parts,
            cached: VecDeque::with_capacity(2),
            visited: vec![false; count],
            fetched: 0,
            part_requests: 0,
            descriptor_bytes: raw.len(),
            wire_cap,
            minimum_full_wire,
        })
    }

    pub(super) fn admit_whole(&self) -> io::Result<()> {
        if self.minimum_full_wire > self.wire_cap {
            return Err(invalid(
                "complete native offsite archive exceeds the transfer budget",
            ));
        }
        Ok(())
    }

    pub(super) fn require_all(&self) -> io::Result<()> {
        if self.visited.iter().any(|v| !v) {
            return Err(invalid(
                "complete offsite archive check did not visit every body part",
            ));
        }
        Ok(())
    }

    fn read_part(&mut self, ordinal: usize) -> io::Result<&[u8]> {
        let id = *self
            .parts
            .get(ordinal)
            .ok_or_else(|| invalid("offsite archive span has no body part"))?;
        let length = (self.total - ordinal as u64 * PART as u64).min(PART as u64);
        if let Some(at) = self.cached.iter().position(|(cached, _)| *cached == id) {
            let hit = self.cached.remove(at).expect("checked cache slot");
            self.cached.push_front(hit);
        } else {
            let next = self
                .fetched
                .checked_add(length)
                .filter(|&n| n <= self.wire_cap.saturating_sub(self.descriptor_bytes as u64))
                .ok_or_else(|| invalid("native offsite archive exceeds the transfer budget"))?;
            if self.cached.len() == 2 {
                self.cached.pop_back();
            }
            let data = self
                .transport
                .get(&part_key(self.transport, id)?, length as usize)?
                .ok_or_else(|| invalid("native offsite archive body part is absent"))?
                .bytes;
            if data.len() != length as usize || blob_id(&data) != id {
                return Err(invalid(
                    "native offsite archive body part changed or has the wrong length",
                ));
            }
            self.fetched = next;
            self.part_requests = self
                .part_requests
                .checked_add(1)
                .ok_or_else(|| invalid("native offsite archive part counter overflow"))?;
            self.cached.push_front((id, data));
        }
        self.visited[ordinal] = true;
        Ok(&self.cached.front().expect("body checked").1)
    }
}

pub(super) struct PartSpan<'a, 's> {
    archive: &'a mut PartArchive<'s>,
    start: u64,
    end: u64,
}

impl<'s> SectionSource for PartArchive<'s> {
    type Body<'a>
        = PartSpan<'a, 's>
    where
        Self: 'a;
    fn length(&self) -> io::Result<u64> {
        Ok(self.total)
    }
    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        if range.end > self.total || range.start >= range.end {
            return Err(invalid(
                "native offsite archive section lies outside the encoded input",
            ));
        }
        Ok(PartSpan {
            archive: self,
            start: range.start,
            end: range.end,
        })
    }
}

impl Read for PartSpan<'_, '_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.start == self.end {
            return Ok(0);
        }
        let ordinal = self.start / PART as u64;
        let offset = (self.start % PART as u64) as usize;
        let body = self.archive.read_part(ordinal as usize)?;
        let n = (self.end - self.start)
            .min((body.len() - offset) as u64)
            .min(out.len() as u64) as usize;
        out[..n].copy_from_slice(&body[offset..offset + n]);
        self.start += n as u64;
        Ok(n)
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::project::Project;
    use object_store::memory::InMemory;

    #[test]
    fn interruption_before_descriptor_never_exposes_a_partial_archive() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "archive-cut").unwrap();
        let main = "main".parse().unwrap();
        let pending = project
            .prepare_snapshot(&main, None, &Default::default())
            .unwrap();
        let snapshot = project.resume_snapshot(pending.operation).unwrap();
        let file = temp.path().join("raw");
        let expected = project.write_ref_bundle(&main, &file).unwrap();
        let request = || ProjectArchivePushRequest {
            path: &file,
            scratch: temp.path(),
            project: expected.project,
            snapshot: snapshot.id,
            archive: Default::default(),
            transfer_budget: None,
            metadata_budget: None,
        };
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            prefix: Key::parse("interrupted").unwrap(),
        };
        let body = std::fs::read(&file).unwrap();
        let part = blob_id(&body);
        let descriptor = encode(&Descriptor {
            schema: 1,
            archive_bytes: body.len() as u64,
            parts: vec![part.to_string()],
        })
        .unwrap();
        let id = blob_id(&descriptor);
        let failure = publish_with(&transport, request(), || {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "before durable descriptor",
            ))
        })
        .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::Interrupted);
        assert!(
            transport
                .get(&manifest(&transport, id).unwrap(), DESCRIPTOR_BYTES)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            transport
                .get(&part_key(&transport, part).unwrap(), PART)
                .unwrap()
                .unwrap()
                .bytes,
            body
        );
        let resumed = publish(&transport, request()).unwrap();
        assert_eq!(resumed.selector, format!("native:{id}"));
        assert!(resumed.descriptor_created);
        assert_eq!(resumed.newly_uploaded_bytes, descriptor.len() as u64);
        assert!(PartArchive::open(&transport, id, None).is_ok());
    }
}
