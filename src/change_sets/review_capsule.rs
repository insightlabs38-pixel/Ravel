//! Explicit offline review of selected draft metadata. Ordinary Project
//! archives remain unchanged; a reader never installs a draft or proposal.
use super::{ChangeSet, ChangeSetDiff, Member, SetPhase, selection_digest};
use crate::{
    bundle::{HashReader, HashWriter, MAX_BYTES, finish_archive, ingest_review_increment},
    changes::{ChangeRevision, revision},
    object::ObjectId,
    project::Project,
    project_exchange::restore_snapshot_bundle,
    selector::Revision,
    snapshots::{SnapshotSelector, bound_repository},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub mod delta;

const MAGIC: &[u8] = b"RAVEL-DRAFT-REVIEW\x01";
const META_LIMIT: usize = 1 << 20;
const MEMBER_LIMIT: usize = 32;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    project: Uuid,
    set: Uuid,
    name: String,
    description: String,
    base: String,
    selection: String,
    base_bytes: u64,
    members: Vec<WireMember>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireMember {
    component: Uuid,
    repository: Uuid,
    change: Uuid,
    revision: String,
    previous: Option<String>,
    old: String,
    proposed: String,
    description: String,
    bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct ReviewCapsuleReceipt {
    pub project: Uuid,
    pub snapshot: String,
    pub selection: String,
    pub members: usize,
    pub archive_bytes: u64,
}

impl Header {
    fn validate(&self) -> io::Result<(ChangeSet, u64)> {
        if self.project.is_nil()
            || self.set.is_nil()
            || !crate::project_manifest::valid_name(&self.name)
            || self.name.parse::<Uuid>().is_ok()
            || self.description.trim().is_empty()
            || self.description.len() > 16 * 1024
            || self.description.contains('\0')
            || !(1..=MEMBER_LIMIT).contains(&self.members.len())
        {
            return Err(invalid("invalid or oversized offline review selection"));
        }
        let mut size = charge(0, self.base_bytes)?;
        let mut members: Vec<Member> = Vec::with_capacity(self.members.len());
        let mut repositories = std::collections::BTreeSet::new();
        for row in &self.members {
            let (member, rd) = row.checked()?;
            if member.component.is_nil()
                || member.repository.is_nil()
                || member.change.is_nil()
                || member.old_commit == member.proposed_commit
                || members
                    .last()
                    .is_some_and(|last| last.component >= member.component)
                || !repositories.insert(member.repository)
                || rd.id != member.revision
            {
                return Err(invalid("offline review member is not exact and canonical"));
            }
            size = charge(size, row.bytes)?;
            members.push(member);
        }
        let base = object(&self.base)?;
        let selection = object(&self.selection)?;
        if selection_digest(self.project, self.set, base, &members) != selection {
            return Err(invalid("offline review selection identity differs"));
        }
        Ok((
            ChangeSet {
                id: self.set,
                name: self.name.clone(),
                description: self.description.clone(),
                selection,
                base,
                phase: SetPhase::Draft,
                operation: None,
                published: None,
                members,
            },
            size,
        ))
    }
}

impl WireMember {
    fn checked(&self) -> io::Result<(Member, ChangeRevision)> {
        crate::changes::validate_description(&self.description)?;
        let member = Member {
            component: self.component,
            repository: self.repository,
            change: self.change,
            revision: object(&self.revision)?,
            old_commit: object(&self.old)?,
            proposed_commit: object(&self.proposed)?,
        };
        let previous = self.previous.as_deref().map(object).transpose()?;
        let typed = revision(
            self.repository,
            self.change,
            previous,
            member.old_commit,
            member.proposed_commit,
            self.description.clone(),
        );
        Ok((member, typed))
    }
}

impl Project {
    /// Export a selected, exact draft into a new file. This neither prepares
    /// the draft nor exports published execution/approval state.
    pub fn write_review_capsule(
        &self,
        selector: &str,
        output: &Path,
    ) -> io::Result<ReviewCapsuleReceipt> {
        match fs::symlink_metadata(output) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "offline review destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let set = self.change_set(selector)?;
        if set.phase != SetPhase::Draft || !(1..=MEMBER_LIMIT).contains(&set.members.len()) {
            return Err(invalid(
                "offline review requires a draft with one to 32 members",
            ));
        }
        let base = self
            .snapshot(set.base)?
            .ok_or_else(|| invalid("offline review base is missing"))?;
        let locations = crate::project::bindings(&self.connection()?)?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let scratch = tempfile::tempdir_in(parent)?;
        let base_path = scratch.path().join("base");
        self.write_snapshot_bundle(&SnapshotSelector::Id(set.base), &base_path)?;
        let base_bytes = fs::metadata(&base_path)?.len();
        let mut charged = charge(0, base_bytes)?;
        let mut members = Vec::with_capacity(set.members.len());
        for (i, item) in set.members.iter().enumerate() {
            let repo = bound_repository(&locations, item.component, item.repository)?;
            super::validate_member_identity(&base, item, &repo)?;
            let change = repo.change_revision(item.revision)?;
            let increment = member_file(scratch.path(), i);
            repo.write_bundle_from(
                &Revision::Commit(item.proposed_commit),
                Some(&Revision::Commit(item.old_commit)),
                &increment,
            )?;
            let bytes = fs::metadata(&increment)?.len();
            charged = charge(charged, bytes)?;
            members.push(WireMember {
                component: item.component,
                repository: item.repository,
                change: item.change,
                revision: item.revision.to_string(),
                previous: change.previous.map(|id| id.to_string()),
                old: item.old_commit.to_string(),
                proposed: item.proposed_commit.to_string(),
                description: change.description,
                bytes,
            });
        }
        let h = Header {
            project: self.info().id,
            set: set.id,
            name: set.name,
            description: set.description,
            base: set.base.to_string(),
            selection: set.selection.to_string(),
            base_bytes,
            members,
        };
        let (verified, total) = h.validate()?;
        if total != charged || verified.members != set.members {
            return Err(invalid(
                "offline review assembly differs from frozen members",
            ));
        }
        let raw = serde_json::to_vec(&h).map_err(io::Error::other)?;
        if raw.len() > META_LIMIT {
            return Err(invalid("offline review header exceeds 1 MiB"));
        }
        let mut staging = tempfile::NamedTempFile::new_in(parent)?;
        let checksum = {
            let mut out = HashWriter::new(staging.as_file_mut());
            out.write_all(MAGIC)?;
            out.write_all(&(raw.len() as u32).to_le_bytes())?;
            out.write_all(&raw)?;
            copy_exact_source(&base_path, h.base_bytes, &mut out)?;
            for (i, row) in h.members.iter().enumerate() {
                copy_exact_source(&member_file(scratch.path(), i), row.bytes, &mut out)?;
            }
            out.hash.finalize()
        };
        staging.write_all(checksum.as_bytes())?;
        staging.as_file().sync_all()?;
        let archive_bytes = staging.as_file().metadata()?.len();
        staging
            .persist_noclobber(output)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(ReviewCapsuleReceipt {
            project: h.project,
            snapshot: h.base,
            selection: h.selection,
            members: h.members.len(),
            archive_bytes,
        })
    }
}

/// Independently verify all selected bytes and compute the normal mounted
/// review in disposable scratch. Never reconstruct local editable state.
pub fn read_review_capsule(
    input: &Path,
    scratch_parent: Option<&Path>,
    patch: bool,
) -> io::Result<ChangeSetDiff> {
    with_checked_capsule(input, scratch_parent, |project, set, _| {
        project.diff_captured_change_set(set, patch, |base, item, _| check_pin(base, item))
    })
}

#[derive(Debug, Serialize)]
pub struct DraftMaterialization {
    pub project: Uuid,
    pub snapshot_base: String,
    pub selection: String,
    pub content: String,
    pub components: usize,
    pub files: usize,
}

/// Materialize the exact proposed composition into a fresh plain tree.
/// This neither publishes a Snapshot nor installs editable draft state.
pub fn materialize_review_capsule(
    input: &Path,
    scratch_parent: Option<&Path>,
    into: &Path,
) -> io::Result<DraftMaterialization> {
    with_checked_capsule(input, scratch_parent, |project, set, base| {
        let manifest = project.snapshot_manifest(base.manifest)?;
        let local = crate::project::bindings(&project.connection()?)?;
        let mut pins = base.pins;
        for member in &set.members {
            let repo = bound_repository(&local, member.component, member.repository)?;
            let proposed = crate::history::load_commit(&repo, member.proposed_commit)?;
            let pin = pins
                .iter_mut()
                .find(|pin| pin.component == member.component)
                .ok_or_else(|| invalid("verified draft component pin is missing"))?;
            pin.commit = member.proposed_commit;
            pin.tree = proposed.root;
        }
        // An in-memory composition only. It is never installed in the Project
        // catalog, and there is no published Snapshot ID in the receipt.
        let composed =
            crate::snapshot_identity::Snapshot::assemble(&manifest, vec![set.base], pins)?;
        let exact = project.materialize_exact(&composed, into)?;
        Ok(DraftMaterialization {
            project: project.info().id,
            snapshot_base: set.base.to_string(),
            selection: set.selection.to_string(),
            content: exact.content,
            components: exact.components,
            files: exact.files,
        })
    })
}

fn with_checked_capsule<T>(
    input: &Path,
    scratch_parent: Option<&Path>,
    use_verified: impl FnOnce(Project, ChangeSet, crate::snapshot_identity::Snapshot) -> io::Result<T>,
) -> io::Result<T> {
    let file = crate::io::open_regular_nofollow(input)?;
    let length = file.metadata()?.len();
    if length > MAX_BYTES + META_LIMIT as u64 + MAGIC.len() as u64 + 36 {
        return Err(invalid("offline review exceeds the complete archive bound"));
    }
    let mut input = HashReader::new(std::io::BufReader::new(file));
    let (header, set, _) = read_frame(&mut input, length)?;
    let scratch = match scratch_parent {
        Some(parent) => tempfile::tempdir_in(parent)?,
        None => tempfile::tempdir()?,
    };
    let base_file = scratch.path().join("base");
    split_exact(&mut input, header.base_bytes, &base_file)?;
    for (i, row) in header.members.iter().enumerate() {
        split_exact(&mut input, row.bytes, &member_file(scratch.path(), i))?;
    }
    finish_archive(input)?;
    let into = scratch.path().join("restored");
    let restored = restore_snapshot_bundle(
        &base_file,
        &into,
        &"main".parse().map_err(io::Error::other)?,
    )?;
    if restored.project != header.project || restored.snapshot != header.base {
        return Err(invalid("offline review base Project or Snapshot differs"));
    }
    let project = Project::open(&into)?;
    let base = project
        .snapshot(set.base)?
        .ok_or_else(|| invalid("offline review base is missing"))?;
    let locations = crate::project::bindings(&project.connection()?)?;
    for (i, item) in set.members.iter().enumerate() {
        check_pin(&base, item)?;
        let repo = bound_repository(&locations, item.component, item.repository)?;
        ingest_review_increment(
            &repo,
            &member_file(scratch.path(), i),
            item.old_commit,
            item.proposed_commit,
        )?;
    }
    // Both commits and all selected revision identities are independently
    // verified above. The ordinary review codec and output budgets still apply.
    use_verified(project, set, base)
}

fn read_frame(input: &mut impl Read, length: u64) -> io::Result<(Header, ChangeSet, Vec<u8>)> {
    let mut magic = [0u8; MAGIC.len()];
    input.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(invalid("unknown offline review format"));
    }
    let mut size = [0u8; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if !(1..=META_LIMIT).contains(&size) {
        return Err(invalid("offline review header exceeds 1 MiB"));
    }
    let mut raw = vec![0; size];
    input.read_exact(&mut raw)?;
    let header: Header = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    let (set, payload_bytes) = header.validate()?;
    if length != payload_bytes + size as u64 + MAGIC.len() as u64 + 36 {
        return Err(invalid(
            "offline review lengths differ from the exact archive size",
        ));
    }
    let mut frame = Vec::with_capacity(MAGIC.len() + 4 + raw.len());
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    frame.extend_from_slice(&raw);
    Ok((header, set, frame))
}

fn check_pin(base: &crate::snapshot_identity::Snapshot, member: &Member) -> io::Result<()> {
    if !base.pins.iter().any(|pin| {
        pin.component == member.component
            && pin.repository == member.repository
            && pin.commit == member.old_commit
    }) {
        return Err(invalid("offline review member base pin differs"));
    }
    Ok(())
}

fn member_file(root: &Path, index: usize) -> PathBuf {
    root.join(format!("member-{index}"))
}

fn charge(total: u64, count: u64) -> io::Result<u64> {
    total
        .checked_add(count)
        .filter(|sum| count != 0 && *sum <= MAX_BYTES)
        .ok_or_else(|| invalid("offline review sections exceed the 2 GiB bound"))
}

fn object(value: &str) -> io::Result<ObjectId> {
    value.parse().map_err(io::Error::other)
}

fn copy_exact_source(source: &Path, count: u64, out: &mut impl Write) -> io::Result<()> {
    let mut file = crate::io::open_regular_nofollow(source)?;
    let mut head = (&mut file).take(count);
    let mut tail = [0u8; 1];
    if io::copy(&mut head, out)? != count || file.read(&mut tail)? != 0 {
        return Err(invalid(
            "offline review section changed while being written",
        ));
    }
    Ok(())
}

fn split_exact(input: &mut impl Read, count: u64, out: &Path) -> io::Result<()> {
    if io::copy(&mut input.take(count), &mut File::create_new(out)?)? != count {
        return Err(invalid("truncated offline review section"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
