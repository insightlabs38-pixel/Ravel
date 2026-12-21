//! Verify canonical archive records with no pool or restore directory.
//! Blob bodies flow into the ordinary content hasher; only metadata and a few
//! kind/shape indexes remain for exact reachability and Project pin checks.
use super::{MAX_METADATA, add_archive_budget, invalid, read};
use crate::{
    format::{Kind, MetadataObject},
    object::ObjectId,
};
use std::{
    collections::BTreeMap,
    io::{self, Read},
};

pub(crate) const DEFAULT_METADATA_BUDGET: u64 = 256 << 20;

struct RecordedObject {
    kind: Kind,
    metadata: Option<Box<[u8]>>,
}

pub(crate) struct StreamVerifiedRecords {
    entries: BTreeMap<ObjectId, RecordedObject>,
    valid_gitlink_shapes: Vec<ObjectId>,
    pub(crate) retained_metadata_bytes: u64,
}

impl StreamVerifiedRecords {
    pub(crate) fn read(
        input: &mut impl Read,
        count: usize,
        payload_bytes: &mut u64,
        payload_budget: Option<u64>,
        metadata_budget: u64,
    ) -> io::Result<Self> {
        let mut entries = BTreeMap::new();
        let mut valid_gitlink_shapes = Vec::new();
        let mut retained = 0u64;
        let mut last = None;
        for _ in 0..count {
            let id = ObjectId(read(input)?);
            if last.is_some_and(|prior| id <= prior) {
                return Err(invalid("bundle object order is not strictly canonical"));
            }
            last = Some(id);
            let kind = Kind::try_from(read::<1>(input)?[0]).map_err(io::Error::other)?;
            let len = u64::from_le_bytes(read(input)?);
            add_archive_budget(payload_bytes, len, payload_budget)?;
            let metadata = if kind == Kind::Blob {
                let mut digest = crate::object::blob_hasher(len);
                if matches!(len, 20 | 32) {
                    let mut small = [0u8; 32];
                    let bytes = &mut small[..len as usize];
                    input.read_exact(bytes)?;
                    digest.update(bytes);
                    if crate::git_exchange::decode_gitlink_bytes(bytes).is_ok() {
                        charge(
                            &mut retained,
                            std::mem::size_of::<ObjectId>() as u64,
                            metadata_budget,
                        )?;
                        valid_gitlink_shapes.push(id);
                    }
                } else {
                    let mut span = (&mut *input).take(len);
                    digest.update_reader(&mut span)?;
                    if span.limit() != 0 {
                        return Err(invalid("streamed archive Blob is truncated"));
                    }
                }
                expect_id(id, digest)?;
                None
            } else {
                if len > MAX_METADATA {
                    return Err(invalid("bundle metadata exceeds decoded limit"));
                }
                charge(&mut retained, len, metadata_budget)?;
                let mut data = vec![0; len as usize];
                input.read_exact(&mut data)?;
                let mut digest = crate::object::object_hasher(kind as u8, len);
                digest.update(&data);
                expect_id(id, digest)?;
                let object = MetadataObject::decode(kind, &data).map_err(io::Error::other)?;
                if object.canonical().map_err(io::Error::other)? != data {
                    return Err(invalid("bundle metadata is not canonical"));
                }
                Some(data.into_boxed_slice())
            };
            entries.insert(id, RecordedObject { kind, metadata });
        }
        Ok(Self {
            entries,
            valid_gitlink_shapes,
            retained_metadata_bytes: retained,
        })
    }

    pub(crate) fn metadata(&self, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
        let Some(RecordedObject {
            kind: actual,
            metadata: Some(body),
        }) = self.entries.get(&id)
        else {
            return Err(invalid(
                "streamed archive is missing reachable typed metadata",
            ));
        };
        if kind != *actual {
            return Err(invalid(
                "streamed archive object kind does not match its reachable use",
            ));
        }
        MetadataObject::decode(kind, body).map_err(io::Error::other)
    }

    pub(crate) fn check_closure(
        &self,
        roots: Vec<(Kind, ObjectId)>,
        object_budget: usize,
        commit_tree: impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut reached = 0;
        crate::verify::walk_streamed_archive(
            roots,
            object_budget,
            |kind, id| {
                if self.entries.get(&id).map(|x| x.kind) != Some(kind) {
                    return Err(invalid("streamed archive lacks an exact reachable object"));
                }
                reached += 1;
                Ok(())
            },
            |id, kind| self.metadata(id, kind),
            |id| {
                if self.valid_gitlink_shapes.binary_search(&id).is_err() {
                    return Err(invalid(
                        "streamed archive contains an invalid Gitlink pointer",
                    ));
                }
                Ok(())
            },
            commit_tree,
        )?;
        if reached != self.entries.len() {
            return Err(invalid("streamed archive contains unreferenced records"));
        }
        Ok(())
    }
}

fn charge(retained: &mut u64, bytes: u64, budget: u64) -> io::Result<()> {
    *retained = retained
        .checked_add(bytes)
        .filter(|&size| size <= budget)
        .ok_or_else(|| invalid("streamed archive exceeds its retained metadata byte budget"))?;
    Ok(())
}

fn expect_id(id: ObjectId, digest: blake3::Hasher) -> io::Result<()> {
    if digest.finalize().as_bytes() != &id.0 {
        return Err(invalid("streamed archive object has a different identity"));
    }
    Ok(())
}
