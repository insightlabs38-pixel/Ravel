//! Explicit worktree export from selected checked immutable remote paths.
use super::*;
use crate::{
    materialize::{Materialized, materialize_private_paths},
    object::blob_hasher,
    path::RepoPath,
};
use std::{
    cell::Cell,
    io::{Read, Write},
};

impl S3Remote {
    /// Export selected files without reading the rest of the remote history.
    /// The returned byte count excludes ref/descriptor bytes and HTTP overhead.
    pub fn export_paths(
        &self,
        branch: &BranchName,
        paths: &[RepoPath],
        into: &Path,
    ) -> io::Result<(Materialized, u64)> {
        self.export_paths_at(branch, paths, None, into)
    }

    /// Export paths only from the optional exact Commit observed on the ref.
    pub fn export_paths_at(
        &self,
        branch: &BranchName,
        paths: &[RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<(Materialized, u64)> {
        let tip = self.tip(branch)?;
        crate::local_remote::require_remote_commit(tip.head, expected)?;
        let transferred = Cell::new(0);
        let objects = Cell::new(0);
        let output = bundle::restore_new(
            into,
            |staged| {
                let MetadataObject::Commit(commit) =
                    self.sparse_metadata(tip.head, Kind::Commit, &transferred, &objects)?
                else {
                    return Err(invalid("remote sparse root does not identify a Commit"));
                };
                materialize_private_paths(
                    tip.head,
                    commit.root,
                    paths,
                    staged,
                    |id| self.sparse_metadata(id, Kind::Tree, &transferred, &objects),
                    |id, output| self.sparse_blob(id, output, &transferred, &objects),
                )
            },
            || {},
        )?;
        Ok((output, transferred.get()))
    }

    fn sparse_metadata(
        &self,
        id: ObjectId,
        kind: Kind,
        bytes: &Cell<u64>,
        objects: &Cell<usize>,
    ) -> io::Result<MetadataObject> {
        sparse_charge_object(objects)?;
        let key = self.transport.key(&format!("objects/{id}"))?;
        let data = self
            .transport
            .get(&key, bundle::MAX_METADATA as usize)?
            .ok_or_else(|| missing("required remote export metadata is missing"))?;
        sparse_charge_bytes(bytes, data.bytes.len() as u64)?;
        let object = MetadataObject::decode(kind, &data.bytes).map_err(io::Error::other)?;
        if object.canonical().map_err(io::Error::other)? != data.bytes
            || object.id().map_err(io::Error::other)? != id
        {
            return Err(invalid(
                "remote sparse metadata differs from its exact typed identity",
            ));
        }
        Ok(object)
    }

    fn sparse_blob(
        &self,
        id: ObjectId,
        output: &mut fs::File,
        bytes: &Cell<u64>,
        objects: &Cell<usize>,
    ) -> io::Result<()> {
        sparse_charge_object(objects)?;
        let key = self.transport.key(&format!("objects/{id}"))?;
        if self.transport.copy_export_blob(
            &key,
            id,
            None,
            |size| sparse_charge_bytes(bytes, size),
            output,
        )? {
            return Ok(());
        }
        let mut charged = bytes.get();
        let (len, mut reader) = self.repository_segment_reader(id, &mut charged)?;
        bytes.set(charged);
        let mut checksum = blob_hasher(len);
        let mut remaining = len;
        let mut buffer = [0; 64 * 1024];
        while remaining != 0 {
            let next = remaining.min(buffer.len() as u64) as usize;
            reader.read_exact(&mut buffer[..next])?;
            checksum.update(&buffer[..next]);
            output.write_all(&buffer[..next])?;
            remaining -= next as u64;
        }
        if reader.read(&mut [0])? != 0 || checksum.finalize().as_bytes() != &id.0 {
            return Err(invalid(
                "remote segmented export Blob differs from its exact identity",
            ));
        }
        Ok(())
    }
}

pub(super) fn sparse_charge_bytes(total: &Cell<u64>, amount: u64) -> io::Result<()> {
    let mut value = total.get();
    budget(&mut value, amount)?;
    total.set(value);
    Ok(())
}

pub(super) fn sparse_charge_object(total: &Cell<usize>) -> io::Result<()> {
    let value = total.get();
    if value >= MAX_COUNT {
        return Err(invalid(
            "sparse export exceeds its native object-read budget",
        ));
    }
    total.set(value + 1);
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::format::Identity;

    #[test]
    fn remote_path_export_skips_siblings_and_refuses_damaged_selected_payload() {
        let remote = S3Remote {
            profile: SegmentProfile::Standard,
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
                prefix: Key::parse("sparse-path-check").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("source");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("docs")).unwrap();
        let repo = Repository::initialize(&dir).unwrap();
        let wanted = b"exact retained document";
        let other = vec![3; 1 << 20];
        fs::write(dir.join("docs/ravel"), wanted).unwrap();
        fs::write(dir.join("omitted"), &other).unwrap();
        repo.stage_files(vec![
            "docs/ravel".parse().unwrap(),
            "omitted".parse().unwrap(),
        ])
        .unwrap();
        let branch = "main".parse().unwrap();
        let head = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"typed sparse fixture".to_vec(),
            )
            .unwrap();
        remote
            .push(&repo, &Revision::Commit(head), &branch, None)
            .unwrap();
        let omitted = remote
            .transport
            .key(&format!("objects/{}", blob_id(&other)))
            .unwrap();
        remote
            .transport
            .runtime
            .block_on(remote.transport.store.delete(&omitted))
            .unwrap();
        let fresh = t.path().join("sparse");
        let (receipt, bytes) = remote
            .export_paths(&branch, &["docs".parse().unwrap()], &fresh)
            .unwrap();
        assert_eq!(receipt.commit, head.to_string());
        assert_eq!((receipt.files, receipt.directories), (1, 1));
        assert!(bytes < 2048);
        assert_eq!(fs::read(fresh.join("docs/ravel")).unwrap(), wanted);
        assert!(!fresh.join("omitted").exists());
        assert!(!fresh.join(".ravel").exists());
        let want_key = remote
            .transport
            .key(&format!("objects/{}", blob_id(wanted)))
            .unwrap();
        remote
            .transport
            .put(
                &want_key,
                b"wrong selected bytes".to_vec(),
                PutMode::Overwrite,
            )
            .unwrap();
        let refused = t.path().join("refused");
        assert!(
            remote
                .export_paths(&branch, &["docs/ravel".parse().unwrap()], &refused)
                .is_err()
        );
        assert!(!refused.exists());
        assert!(
            remote
                .export_paths(&branch, &["docs/ravel".parse().unwrap()], &fresh)
                .is_err()
        );
        assert_eq!(fs::read(fresh.join("docs/ravel")).unwrap(), wanted);
        assert_eq!(remote.branches().unwrap(), vec![(branch, head)]);
    }
}
