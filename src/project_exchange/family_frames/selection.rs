//! Selected recovery uses native proven path/Snapshot logic and checked typed
//! record bodies; unrequested frames and the raw footer are not whole-verified.
use super::{
    commands::{DEFAULT_DIRECTORY, FamilyFrameBudget, parent},
    extent::SectionSource,
    reader::{MAGIC, Reader},
};
use crate::{
    bundle::{MAX_BYTES, MAX_METADATA},
    format::{Kind, MetadataObject},
    object::ObjectId,
    project_exchange::{
        ArchivePathSelection, ArchiveWorkspacePathExport, ArchiveWorkspaceSelection,
        ProjectArchiveBudget, ProjectArchivePathExport, export_banked_component,
        export_banked_component_paths, export_banked_workspace, invalid,
        offline_paths::{copy_exact_blob, decode_exact_metadata, path_scope, workspace_scope},
    },
};
use serde::Serialize;
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Cursor, Read, Seek},
    path::Path,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct FamilyFrameWork {
    pub encoded_bytes: u64,
    pub decoded_bytes: u64,
}

pub(in crate::project_exchange) fn is_family(file: &mut File) -> io::Result<bool> {
    let mut marker = [0; MAGIC.len()];
    let mut prefix = (&mut *file).take(MAGIC.len() as u64);
    let mut read = 0;
    while read < marker.len() {
        let n = prefix.read(&mut marker[read..])?;
        if n == 0 {
            break;
        }
        read += n;
    }
    file.rewind()?;
    Ok(read == marker.len() && marker == MAGIC)
}

struct Selected<S> {
    inner: Reader<S>,
    body_budget: u64,
    verified: u64,
    typed_reads: usize,
}

impl<S: SectionSource> Selected<S> {
    fn open(
        file: S,
        into: &Path,
        byte_budget: Option<u64>,
        objects: Option<usize>,
        decode_budget: Option<u64>,
        meta: Option<u64>,
    ) -> io::Result<Self> {
        let (mut admitted, _, _) = FamilyFrameBudget {
            archive: ProjectArchiveBudget {
                payload_bytes: None,
                objects,
            },
            directory_bytes: meta,
            ..Default::default()
        }
        .limits()?;
        if let Some(allowed) = decode_budget {
            admitted.decoded = allowed;
            let encoded_ceiling = allowed
                .checked_add(allowed / 256 + (16 << 20))
                .ok_or_else(|| invalid("selected family archive encoded budget overflows"))?;
            admitted.encoded = admitted.encoded.max(encoded_ceiling);
        }
        Ok(Self {
            inner: Reader::open(file, parent(into), admitted)?,
            body_budget: byte_budget.unwrap_or(MAX_BYTES),
            verified: 0,
            typed_reads: 0,
        })
    }

    fn fixed(&mut self, metadata_budget: Option<u64>) -> io::Result<Vec<u8>> {
        self.inner
            .read_fixed(metadata_budget.unwrap_or(DEFAULT_DIRECTORY + (32 << 10)))
    }

    fn read<T>(
        &mut self,
        owner: Uuid,
        id: ObjectId,
        required: Kind,
        decode: impl FnOnce(&mut dyn Read, u64) -> io::Result<T>,
    ) -> io::Result<T> {
        let location = self.inner.locate(owner, id)?;
        if location.kind != required || (required != Kind::Blob && location.payload > MAX_METADATA)
        {
            return Err(invalid("family archive lacks the selected typed object"));
        }
        let after = self
            .verified
            .checked_add(location.payload)
            .filter(|&bytes| bytes <= self.body_budget)
            .ok_or_else(|| invalid("selected family archive bodies exceed byte admission"))?;
        let proof = self.inner.read_record(location, id, decode)?;
        self.verified = after;
        self.typed_reads = self
            .typed_reads
            .checked_add(1)
            .ok_or_else(|| invalid("typed read counter overflow"))?;
        Ok(proof)
    }

    fn metadata(&mut self, owner: Uuid, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
        self.read(owner, id, kind, |body, len| {
            let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
            body.read_exact(&mut bytes)?;
            decode_exact_metadata(id, kind, &bytes)
        })
    }

    fn blob(&mut self, owner: Uuid, id: ObjectId, into: &mut File) -> io::Result<()> {
        self.read(owner, id, Kind::Blob, |mut body, len| {
            copy_exact_blob(&mut body, into, id, len)
        })
    }

    fn work(&self) -> FamilyFrameWork {
        let (encoded_bytes, decoded_bytes) = self.inner.work();
        FamilyFrameWork {
            encoded_bytes,
            decoded_bytes,
        }
    }
}

pub(in crate::project_exchange) fn recover(
    input: impl SectionSource,
    into: &Path,
    req: ArchivePathSelection<'_>,
) -> io::Result<ProjectArchivePathExport> {
    let mut archive = Selected::open(
        input,
        into,
        req.byte_budget,
        req.object_budget,
        req.decode_byte_budget,
        req.metadata_budget,
    )?;
    let fixed = archive.fixed(req.metadata_budget)?;
    let (component, _) = path_scope(&mut Cursor::new(fixed), &req)?;
    let owner = component.repository;
    let archive = RefCell::new(archive);
    let selection = export_banked_component_paths(
        component,
        req.paths,
        into,
        |id, kind| archive.borrow_mut().metadata(owner, id, kind),
        |id, file| archive.borrow_mut().blob(owner, id, file),
    )?;
    let archive = archive.into_inner();
    Ok(ProjectArchivePathExport {
        selection,
        scanned_records: archive.typed_reads,
        skipped_earlier_repository_bytes: 0,
        verified_payload_bytes: archive.verified,
        decoded_compact_bytes: None,
        family_frame_work: Some(archive.work()),
        full_archive_verified: false,
    })
}

pub(crate) fn recover_workspace(
    input: impl SectionSource,
    into: &Path,
    req: ArchiveWorkspaceSelection<'_>,
) -> io::Result<ArchiveWorkspacePathExport> {
    let mut archive = Selected::open(
        input,
        into,
        req.byte_budget,
        req.object_budget,
        req.decode_byte_budget,
        req.metadata_budget,
    )?;
    let fixed = archive.fixed(req.metadata_budget)?;
    let (workspace, _) = workspace_scope(&mut Cursor::new(fixed), &req)?;
    let archive = RefCell::new(archive);
    let workspace = export_banked_workspace(workspace, into, |component, paths, target| {
        let owner = component.repository;
        export_banked_component(
            component,
            paths,
            target,
            false,
            |id, kind| archive.borrow_mut().metadata(owner, id, kind),
            |id, file| archive.borrow_mut().blob(owner, id, file),
        )
    })?;
    let archive = archive.into_inner();
    Ok(ArchiveWorkspacePathExport {
        workspace,
        scanned_records: archive.typed_reads,
        skipped_unselected_owner_bytes: 0,
        verified_payload_bytes: archive.verified,
        decoded_compact_bytes: None,
        family_frame_work: Some(archive.work()),
        full_archive_verified: false,
    })
}
