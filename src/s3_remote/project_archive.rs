//! Read a separately stored, indexed archive without fetching unrelated
//! bodies. Provider entity identity prevents mixing generations; the
//! independently pinned native Snapshot and typed objects authorize output.
use super::project_archive_store::{PartArchive, native_id};
use super::{
    MAX_TOTAL, S3Config, S3Remote, Transport, checked_remote_reader, invalid, provider,
    safe_segment, stale,
};
use crate::project_exchange::{
    ArchiveWorkspacePathExport, ArchiveWorkspaceSelection, ProjectArchiveBudget,
    ProjectArchiveStreamCheck, family_frames,
};
use family_frames::SectionSource;
use futures_util::StreamExt;
use object_store::{GetOptions, GetRange, ObjectMeta, path::Path as Key};
use serde::Serialize;
use std::{cell::Cell, io, ops::Range, path::Path};

#[derive(Debug, Serialize)]
pub struct RemoteProjectArchiveProjection {
    pub archive_bytes: u64,
    pub fetched_range_bytes: u64,
    pub range_requests: u64,
    #[serde(skip_serializing_if = "zero")]
    pub descriptor_bytes: usize,
    pub selection: ArchiveWorkspacePathExport,
}

#[derive(Debug, Serialize)]
pub struct OffsiteProjectArchiveCheck {
    pub archive_bytes: u64,
    pub fetched_range_bytes: u64,
    pub range_requests: u64,
    #[serde(skip_serializing_if = "zero")]
    pub descriptor_bytes: usize,
    pub canonical_scratch_bytes: u64,
    pub verification: ProjectArchiveStreamCheck,
}

fn zero(bytes: &usize) -> bool {
    *bytes == 0
}

pub struct ProjectArchiveCheckRequest<'a> {
    pub name: &'a str,
    pub scratch: &'a Path,
    pub project: uuid::Uuid,
    pub snapshot: crate::object::ObjectId,
    pub budget: ProjectArchiveBudget,
    pub transfer_budget: Option<u64>,
    pub metadata_budget: Option<u64>,
}

impl S3Remote {
    /// Verify an independently pinned, complete Project archive. Read-only
    /// mirrors need neither a Ravel marker nor conditional-write support.
    pub fn check_project_archive(
        config: &S3Config<'_>,
        request: ProjectArchiveCheckRequest<'_>,
    ) -> io::Result<OffsiteProjectArchiveCheck> {
        let transport = Transport::s3(config)?;
        if let Some(id) = native_id(request.name)? {
            return check_parts(&transport, id, request);
        }
        let key = archive_key(&transport, request.name)?;
        check(&transport, &key, request)
    }

    /// Read one indexed archive object under the configured prefix.
    /// No marker, writable remote, or entire archive is required.
    pub fn recover_project_archive_paths(
        config: &S3Config<'_>,
        archive_name: &str,
        into: &Path,
        expected: ArchiveWorkspaceSelection<'_>,
        transfer_budget: Option<u64>,
    ) -> io::Result<RemoteProjectArchiveProjection> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "offsite Project recovery requires atomic directory publication",
            ));
        }
        let transport = Transport::s3(config)?;
        if let Some(id) = native_id(archive_name)? {
            let mut source = PartArchive::open(&transport, id, transfer_budget)?;
            let selection = family_frames::recover_workspace(&mut source, into, expected)?;
            return Ok(RemoteProjectArchiveProjection {
                archive_bytes: source.length()?,
                fetched_range_bytes: source.fetched,
                range_requests: source.part_requests,
                descriptor_bytes: source.descriptor_bytes,
                selection,
            });
        }
        let key = archive_key(&transport, archive_name)?;
        recover(&transport, &key, into, expected, transfer_budget)
    }
}

fn archive_key(transport: &Transport, name: &str) -> io::Result<Key> {
    if !safe_segment(name) {
        return Err(invalid(
            "archive object name must be a single portable segment",
        ));
    }
    let key = transport.key(&format!("archive-backups/{name}"))?;
    if key.as_ref().len() > 1024 {
        return Err(invalid("archive object key exceeds the S3 key byte limit"));
    }
    Ok(key)
}

fn pinned_entity(transport: &Transport, key: &Key) -> io::Result<ObjectMeta> {
    transport
        .runtime
        .block_on(transport.store.head(key))
        .map_err(provider)
}

fn check_parts(
    transport: &Transport,
    id: crate::object::ObjectId,
    request: ProjectArchiveCheckRequest<'_>,
) -> io::Result<OffsiteProjectArchiveCheck> {
    let mut source = PartArchive::open(transport, id, request.transfer_budget)?;
    source.admit_whole()?;
    let (verification, canonical_scratch_bytes) = family_frames::check_remote_archive(
        &mut source,
        request.scratch,
        (request.project, request.snapshot),
        request.budget,
        request.metadata_budget,
    )?;
    source.require_all()?;
    Ok(OffsiteProjectArchiveCheck {
        archive_bytes: source.length()?,
        fetched_range_bytes: source.fetched,
        range_requests: source.part_requests,
        descriptor_bytes: source.descriptor_bytes,
        canonical_scratch_bytes,
        verification,
    })
}

fn check(
    transport: &Transport,
    key: &Key,
    request: ProjectArchiveCheckRequest<'_>,
) -> io::Result<OffsiteProjectArchiveCheck> {
    let meta = pinned_entity(transport, key)?;
    let remaining = request.transfer_budget.unwrap_or(MAX_TOTAL);
    if meta.size > remaining {
        return Err(invalid(
            "complete offsite archive exceeds the transfer budget",
        ));
    }
    let bytes = Cell::new(0);
    let requests = Cell::new(0);
    let reader = ArchiveObject::pinned(transport, key, &meta, remaining, &bytes, &requests)?;
    let (verification, canonical_scratch_bytes) = family_frames::check_remote_archive(
        reader,
        request.scratch,
        (request.project, request.snapshot),
        request.budget,
        request.metadata_budget,
    )?;
    if bytes.get() != meta.size {
        return Err(invalid(
            "complete offsite archive verification did not consume every byte exactly once",
        ));
    }
    Ok(OffsiteProjectArchiveCheck {
        archive_bytes: meta.size,
        fetched_range_bytes: bytes.get(),
        range_requests: requests.get(),
        descriptor_bytes: 0,
        canonical_scratch_bytes,
        verification,
    })
}

fn recover(
    transport: &Transport,
    key: &Key,
    into: &Path,
    expected: ArchiveWorkspaceSelection<'_>,
    transfer_budget: Option<u64>,
) -> io::Result<RemoteProjectArchiveProjection> {
    let meta = pinned_entity(transport, key)?;
    let bytes = Cell::new(0);
    let requests = Cell::new(0);
    let reader = ArchiveObject::pinned(
        transport,
        key,
        &meta,
        transfer_budget.unwrap_or(MAX_TOTAL),
        &bytes,
        &requests,
    )?;
    let selection = family_frames::recover_workspace(reader, into, expected)?;
    Ok(RemoteProjectArchiveProjection {
        archive_bytes: meta.size,
        fetched_range_bytes: bytes.get(),
        range_requests: requests.get(),
        descriptor_bytes: 0,
        selection,
    })
}

struct ArchiveObject<'a> {
    transport: &'a Transport,
    key: &'a Key,
    meta: &'a ObjectMeta,
    e_tag: &'a str,
    remaining: u64,
    bytes: &'a Cell<u64>,
    requests: &'a Cell<u64>,
}

impl<'a> ArchiveObject<'a> {
    fn pinned(
        transport: &'a Transport,
        key: &'a Key,
        meta: &'a ObjectMeta,
        remaining: u64,
        bytes: &'a Cell<u64>,
        requests: &'a Cell<u64>,
    ) -> io::Result<Self> {
        let e_tag = meta
            .e_tag
            .as_deref()
            .filter(|tag| !tag.is_empty() && !tag.starts_with("W/"))
            .ok_or_else(|| {
                invalid("offsite archive provider did not return a stable entity tag")
            })?;
        Ok(Self {
            transport,
            key,
            meta,
            e_tag,
            remaining,
            bytes,
            requests,
        })
    }
}

impl family_frames::SectionSource for ArchiveObject<'_> {
    type Body<'a>
        = Box<dyn io::Read + 'a>
    where
        Self: 'a;

    fn length(&self) -> io::Result<u64> {
        Ok(self.meta.size)
    }

    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        if range.end > self.meta.size || range.start >= range.end {
            return Err(invalid(
                "Project archive range is outside the pinned object",
            ));
        }
        let length = range.end - range.start;
        self.remaining = self
            .remaining
            .checked_sub(length)
            .ok_or_else(|| invalid("selected Project archive exceeds the transfer budget"))?;
        let transport = self.transport;
        let response = transport
            .runtime
            .block_on(transport.store.get_opts(
                self.key,
                GetOptions {
                    range: Some(GetRange::Bounded(range.clone())),
                    if_match: Some(self.e_tag.to_owned()),
                    version: self.meta.version.clone(),
                    ..Default::default()
                },
            ))
            .map_err(provider)?;
        if response.meta.size != self.meta.size
            || response.range != range
            || response.meta.e_tag.as_deref() != Some(self.e_tag)
            || self
                .meta
                .version
                .as_ref()
                .is_some_and(|v| response.meta.version.as_ref() != Some(v))
        {
            return Err(stale(
                "offsite Project archive range did not match the pinned entity",
            ));
        }
        self.bytes.set(self.bytes.get() + length);
        self.requests.set(
            self.requests
                .get()
                .checked_add(1)
                .ok_or_else(|| invalid("offsite Project archive request counter overflow"))?,
        );
        let mut chunks = response.into_stream();
        Ok(Box::new(checked_remote_reader(length, move || {
            transport
                .runtime
                .block_on(chunks.next())
                .transpose()
                .map_err(provider)
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;
    use std::io::Read;

    #[test]
    fn archive_range_is_exact_budgeted_and_bound_to_the_observed_object() {
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            prefix: Key::parse("archive-fixture").unwrap(),
        };
        let key = transport.key("archive-backups/source").unwrap();
        let put = |bytes: &'static [u8]| {
            transport
                .runtime
                .block_on(transport.store.put(&key, bytes.into()))
                .unwrap();
        };
        put(b"independent records");
        let meta = transport
            .runtime
            .block_on(transport.store.head(&key))
            .unwrap();
        let transferred = Cell::new(0);
        let requests = Cell::new(0);
        let mut reader = ArchiveObject {
            transport: &transport,
            key: &key,
            meta: &meta,
            e_tag: meta.e_tag.as_deref().unwrap(),
            remaining: 10,
            bytes: &transferred,
            requests: &requests,
        };
        let mut slice = Vec::new();
        reader
            .section(0..5)
            .unwrap()
            .read_to_end(&mut slice)
            .unwrap();
        assert_eq!(slice, b"indep");
        assert_eq!(transferred.get(), 5);
        assert_eq!(requests.get(), 1);
        assert!(reader.section(0..6).is_err());
        assert!(reader.section(400..401).is_err());
        assert_eq!(requests.get(), 1);
        put(b"replacement records");
        let result = reader.section(5..10);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(transferred.get(), 5);
    }
    #[test]
    fn complete_offsite_proof_matches_native_for_all_encodings_and_leaves_no_destination() {
        use crate::{
            format::Identity,
            object::ObjectId,
            project::{ComponentSpec, Project},
            project_exchange::family_frames::{FamilyFrameBudget, frame_bundle},
            repository::Repository,
        };
        let temp = tempfile::tempdir().unwrap();
        let project_root = temp.path().join("project");
        let member = temp.path().join("owner");
        let scratch = temp.path().join("verifier-scratch");
        for path in [&project_root, &member, &scratch] {
            std::fs::create_dir(path).unwrap();
        }
        let project = Project::initialize(&project_root, "one-exact-member").unwrap();
        let owner = Repository::initialize(&member).unwrap();
        let mut body = vec![42; super::super::PART + 513];
        body[super::super::PART - 1] = 91;
        std::fs::write(member.join("body"), body).unwrap();
        owner.stage_files(vec!["body".parse().unwrap()]).unwrap();
        let branch = "main".parse().unwrap();
        owner
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"independent content".to_vec(),
            )
            .unwrap();
        project
            .add_component(
                &owner,
                ComponentSpec {
                    name: "code".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
        let pending = project
            .prepare_snapshot(&branch, None, &Default::default())
            .unwrap();
        let snapshot = project.resume_snapshot(pending.operation).unwrap();
        let raw = temp.path().join("raw");
        let compact = temp.path().join("compact");
        let family = temp.path().join("family");
        let expected = project.write_ref_bundle(&branch, &raw).unwrap();
        project.write_ref_bundle_compact(&branch, &compact).unwrap();
        frame_bundle(&raw, &family, FamilyFrameBudget::default()).unwrap();
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            prefix: Key::parse("read-only-proof").unwrap(),
        };
        let name = "picked";
        let key = archive_key(&transport, name).unwrap();
        let request = |size, id| ProjectArchiveCheckRequest {
            name,
            scratch: &scratch,
            project: expected.project,
            snapshot: id,
            budget: Default::default(),
            transfer_budget: Some(size),
            metadata_budget: None,
        };
        for encoded in [&raw, &compact, &family] {
            let body = std::fs::read(encoded).unwrap();
            let size = body.len() as u64;
            let publish = |bytes: Vec<u8>| {
                transport
                    .runtime
                    .block_on(transport.store.put(&key, bytes.into()))
                    .unwrap();
            };
            publish(body.clone());
            assert!(check(&transport, &key, request(size - 1, snapshot.id)).is_err());
            assert!(check(&transport, &key, request(size, ObjectId([9; 32]))).is_err());
            let receipt = check(&transport, &key, request(size, snapshot.id)).unwrap();
            assert_eq!(receipt.archive_bytes, size);
            assert_eq!(receipt.fetched_range_bytes, size);
            assert_eq!(
                receipt.canonical_scratch_bytes,
                if encoded == &family {
                    std::fs::metadata(&raw).unwrap().len()
                } else {
                    assert_eq!(receipt.range_requests, 2);
                    0
                }
            );
            assert_eq!(
                serde_json::to_value(&receipt.verification.archive).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            assert!(!receipt.verification.restore_rehearsed);
            let mut corrupted = body;
            *corrupted.last_mut().unwrap() ^= 1;
            publish(corrupted);
            assert!(check(&transport, &key, request(size, snapshot.id)).is_err());
            assert!(std::fs::read_dir(&scratch).unwrap().next().is_none());
        }

        use super::super::project_archive_store::{ProjectArchivePushRequest, publish};
        let push = |pin, wire| {
            let request = ProjectArchivePushRequest {
                path: &raw,
                scratch: &scratch,
                project: expected.project,
                snapshot: pin,
                archive: Default::default(),
                transfer_budget: wire,
                metadata_budget: None,
            };
            publish(&transport, request)
        };
        assert!(push(ObjectId([11; 32]), None).is_err());
        let first = push(snapshot.id, None).unwrap();
        assert!(first.descriptor_created);
        assert_eq!(first.part_count, 2);
        assert_eq!(first.distinct_parts, 2);
        assert_eq!(
            first.newly_uploaded_bytes,
            first.archive_bytes + first.descriptor_bytes as u64
        );
        let second = push(snapshot.id, None).unwrap();
        assert!(!second.descriptor_created);
        assert_eq!(first.selector, second.selector);
        assert_eq!(second.newly_uploaded_bytes, 0);
        let id = native_id(&first.selector).unwrap().unwrap();

        let admitted = first.archive_bytes + first.descriptor_bytes as u64;
        assert!(check_parts(&transport, id, request(admitted - 1, snapshot.id)).is_err());
        let complete = check_parts(&transport, id, request(admitted, snapshot.id)).unwrap();
        assert_eq!(complete.archive_bytes, complete.fetched_range_bytes);
        assert_eq!(complete.range_requests, 2);
        assert_eq!(complete.canonical_scratch_bytes, 0);
        assert_eq!(complete.descriptor_bytes, first.descriptor_bytes);

        let mut source = PartArchive::open(&transport, id, Some(admitted)).unwrap();
        let chunk = super::super::PART as u64;
        let mut portion = Vec::new();
        source
            .section(chunk - 4..chunk + 5)
            .unwrap()
            .read_to_end(&mut portion)
            .unwrap();
        assert_eq!(source.part_requests, 2);
        assert_eq!(
            portion,
            std::fs::read(raw).unwrap()[super::super::PART - 4..super::super::PART + 5]
        );
        assert!(source.require_all().is_ok());
        assert!(std::fs::read_dir(&scratch).unwrap().next().is_none());
    }
}
