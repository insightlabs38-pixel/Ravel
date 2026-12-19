//! A local filesystem remote. Filesystem permissions are its trust boundary.
//! Transfers are native immutable object bundles; refs move only by CAS.
use crate::{
    bundle::{self, BundleReceipt},
    object::ObjectId,
    refs::BranchName,
    repository::Repository,
    selector::Revision,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const READY: &[u8] = b"RAVEL-LOCAL-REMOTE 1\n";

pub struct LocalRemote {
    root: PathBuf,
    store: Repository,
}
impl LocalRemote {
    pub fn initialize(path: &Path) -> io::Result<Self> {
        fs::create_dir(path)?;
        let root = fs::canonicalize(path)?;
        let data = root.join("data");
        fs::create_dir(&data)?;
        let store = Repository::initialize(&data)?;
        crate::io::publish_new(&root.join("REMOTE"), READY)?;
        #[cfg(unix)]
        fs::File::open(&root)?.sync_all()?;
        Ok(Self { root, store })
    }
    pub fn open(path: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(path)?;
        let marker = root.join("REMOTE");
        if !fs::symlink_metadata(&marker)?.is_file()
            || crate::io::read_bounded(fs::File::open(marker)?, READY.len() as u64)? != READY
        {
            return Err(invalid("not a Ravel filesystem remote"));
        }
        let data = root.join("data");
        if !fs::symlink_metadata(&data)?.is_dir() {
            return Err(invalid(
                "remote native storage is not an ordinary directory",
            ));
        }
        Ok(Self {
            root,
            store: Repository::open(&data)?,
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn branches(&self) -> io::Result<Vec<(BranchName, ObjectId)>> {
        self.store.branches()
    }
    pub fn push(
        &self,
        source: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        if source.info().root == self.store.info().root {
            return Err(invalid("remote store cannot publish to itself"));
        }
        if self.store.read_branch(branch)? != expected {
            return Err(stale("remote ref does not match expected value"));
        }
        let head = source.inspect_revision(revision)?.id;
        if expected == Some(head) {
            self.store.verify_commit_closure(head)?;
            return Ok(BundleReceipt {
                commit: head.to_string(),
                source_repository: source.info().id,
                base: Some(head.to_string()),
                objects: 0,
                payload_bytes: 0,
            });
        }
        let scratch = tempfile::tempdir_in(&self.root)?;
        let path = scratch.path().join("push.bundle");
        let write = source.write_bundle_from(
            &Revision::Commit(head),
            expected.map(Revision::Commit).as_ref(),
            &path,
        )?;
        let receipt = bundle::import_objects(&self.store, &path)?;
        if receipt.commit != head.to_string() || receipt.objects != write.objects {
            return Err(invalid("remote receipt differs from transferred bundle"));
        }
        bundle::publish(&self.store, branch, expected, head)?;
        Ok(receipt)
    }
    pub fn fetch(
        &self,
        branch: &BranchName,
        destination: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        if destination.info().root == self.store.info().root {
            return Err(invalid("remote store cannot fetch to itself"));
        }
        let remote = self.tip(branch)?;
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("fetch.bundle");
        self.store.write_bundle_from(
            &Revision::Commit(remote),
            base.map(Revision::Commit).as_ref(),
            &path,
        )?;
        destination.receive_bundle(&path, into, base)
    }
    pub fn clone_to(&self, branch: &BranchName, into: &Path) -> io::Result<BundleReceipt> {
        let tip = self.tip(branch)?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let scratch = tempfile::tempdir_in(parent)?;
        let path = scratch.path().join("clone.bundle");
        let native = scratch.path().join("native");
        self.store.write_bundle(&Revision::Commit(tip), &path)?;
        let receipt = bundle::restore(&path, &native)?;
        materialize_verified_clone(&Repository::open(&native)?, tip, into)?;
        Ok(receipt)
    }
    #[cfg(unix)]
    pub fn pull_fast_forward(
        &self,
        branch: &BranchName,
        destination: &Repository,
    ) -> io::Result<ObjectId> {
        let tip = self.tip(branch)?;
        let active = destination.current_branch()?;
        let base = destination.read_branch(&active)?;
        if base == Some(tip) {
            return Ok(tip);
        }
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("pull.bundle");
        self.store.write_bundle_from(
            &Revision::Commit(tip),
            base.map(Revision::Commit).as_ref(),
            &path,
        )?;
        bundle::import_objects(destination, &path)?;
        // Use the original base as the CAS bound, rather than recomputing a
        // fresh merge that might absorb a competing local change.
        let operation = destination.record_advance_intent(&active, base, tip)?;
        destination.apply_pending_switch(operation)?;
        Ok(tip)
    }
    fn tip(&self, branch: &BranchName) -> io::Result<ObjectId> {
        self.store
            .read_branch(branch)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "remote branch does not exist"))
    }
}
pub(crate) fn materialize_verified_clone(
    repo: &Repository,
    tip: ObjectId,
    into: &Path,
) -> io::Result<()> {
    // A clone is discoverable only after verified bytes have been written
    // to a new destination and the already-ready metadata is moved in.
    repo.materialize(&Revision::Commit(tip), into)?;
    fs::rename(repo.info().root.join(".ravel"), into.join(".ravel"))?;
    #[cfg(unix)]
    fs::File::open(into)?.sync_all()?;
    Ok(())
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn stale(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, s)
}
