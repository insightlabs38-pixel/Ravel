//! Prepare an explicit edit handoff from one Project Snapshot and capture
//! ordinary native patches without inventing a Project commit or moving refs.
use super::{
    slice::{ExpectedComponentSlice, private_destination},
    *,
};
use crate::{
    format::Identity,
    history::load_commit,
    object::blob_id,
    project::{Project, load_current},
    refs::BranchName,
    repository::sql_error,
    snapshots::{
        SnapshotIntent, SnapshotQueryReader, SnapshotSelector, bound_repository, read_ref,
        verify_snapshot_ancestry,
    },
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{fs, path::PathBuf};
use uuid::Uuid;

const INDEX: &str = "project-edit.json";
const INDEX_BYTES: u64 = 2 << 20;
const MAX_COMPONENTS: usize = 32;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectSelection {
    schema: u8,
    project: Uuid,
    snapshot: String,
    components: Vec<ComponentSlice>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComponentSlice {
    component: Uuid,
    repository: Uuid,
    name: String,
    base: String,
    slice: String,
    paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    absent_paths: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ProjectEditReceipt {
    pub id: String,
    #[serde(flatten)]
    selection: ProjectSelection,
}

#[derive(Debug, Serialize)]
pub struct SealedProjectPatches {
    pub id: String,
    #[serde(flatten)]
    pub receipt: ProjectPatchReceipt,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatchReceipt {
    schema: u8,
    pub project: Uuid,
    pub snapshot: String,
    pub selection: String,
    pub unchanged_components: usize,
    pub patches: Vec<ComponentPatch>,
}

#[derive(Debug, Serialize)]
pub struct ProjectPatchPreflight {
    pub set: String,
    pub source_snapshot: String,
    pub target_snapshot: String,
    pub components: Vec<ProjectComponentPreflight>,
}

#[derive(Debug, Serialize)]
pub struct ProjectComponentPreflight {
    pub component: Uuid,
    pub repository: Uuid,
    pub source_patch: String,
    pub checked_tip: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentPatch {
    pub component: Uuid,
    pub repository: Uuid,
    pub name: String,
    pub file: PathBuf,
    pub patch: PatchReceipt,
}

pub struct ProjectPatchPreparation<'a> {
    pub directory: &'a Path,
    pub expected_set: ObjectId,
    pub reference: &'a BranchName,
    pub expected_snapshot: ObjectId,
    pub author: Identity,
    pub message: Vec<u8>,
    pub payload_byte_budget: Option<u64>,
    pub retarget: bool,
}

enum ProjectSliceScopes<'a> {
    Components(&'a [(String, RepoPath)]),
    Mounted(Vec<RepoPath>),
}

impl Project {
    /// Output independent path-local editable slices pinned to one exact
    /// published Snapshot. Only the selected repositories are opened.
    pub fn create_project_edit_slice(
        &self,
        snapshot: &SnapshotSelector,
        scopes: &[(String, RepoPath)],
        into: &Path,
    ) -> io::Result<ProjectEditReceipt> {
        self.create_project_edit_slice_with_absent_paths(snapshot, scopes, into, false)
    }

    /// Optionally reserve missing names as exact prospective ordinary files.
    pub fn create_project_edit_slice_with_absent_paths(
        &self,
        snapshot: &SnapshotSelector,
        scopes: &[(String, RepoPath)],
        into: &Path,
        allow_missing: bool,
    ) -> io::Result<ProjectEditReceipt> {
        if scopes.is_empty() || scopes.len() > MAX_COMPONENTS * 32 {
            return invalid("a Project edit slice needs explicit component paths");
        }
        self.create_project_slice_scopes(
            snapshot,
            ProjectSliceScopes::Components(scopes),
            into,
            allow_missing,
        )
    }

    /// Adopt the same mounted path inventory used by exact Project review.
    pub fn create_project_edit_slice_manifest(
        &self,
        snapshot: &SnapshotSelector,
        manifest: impl io::BufRead,
        manifest_bytes: u64,
        into: &Path,
        allow_missing: bool,
    ) -> io::Result<ProjectEditReceipt> {
        let paths = crate::path::read_literal_path_manifest(manifest, manifest_bytes)?;
        self.create_project_slice_scopes(
            snapshot,
            ProjectSliceScopes::Mounted(paths),
            into,
            allow_missing,
        )
    }

    fn create_project_slice_scopes(
        &self,
        snapshot: &SnapshotSelector,
        scopes: ProjectSliceScopes<'_>,
        into: &Path,
        allow_missing: bool,
    ) -> io::Result<ProjectEditReceipt> {
        require_atomic_host()?;
        let into = private_destination(into)?;
        if into.starts_with(&self.info().root) {
            return invalid("Project edit slice must be outside the source Project");
        }
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        let mut reader = SnapshotQueryReader::new(&read);
        let id = reader.select(snapshot)?;
        let snap = reader.row(id, 1024)?;
        let manifest = reader.manifest(snap.manifest)?;
        let bindings = crate::project::bindings(&read)?;
        let mut grouped = BTreeMap::<Uuid, Vec<RepoPath>>::new();
        match scopes {
            ProjectSliceScopes::Components(scopes) => {
                for (name, path) in scopes {
                    let component = manifest
                        .manifest
                        .components
                        .iter()
                        .find(|c| c.name == *name)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "unknown exact Snapshot component name",
                            )
                        })?;
                    let picks = grouped.entry(component.id).or_default();
                    if picks.len() == 32 {
                        return invalid(
                            "a Project edit slice allows at most 32 literal paths per component",
                        );
                    }
                    picks.push(path.clone());
                }
            }
            ProjectSliceScopes::Mounted(paths) => {
                let mounts: BTreeMap<_, _> = manifest
                    .manifest
                    .components
                    .iter()
                    .map(|component| (component.mount.as_str(), component.id))
                    .collect();
                for path in paths {
                    let full = path.as_str();
                    let (owner, relative) = full.match_indices('/')
                        .find_map(|(cut, _)| mounts.get(&full[..cut]).map(|id| (*id, &full[cut+1..])))
                        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,
                            "edit manifest path must name a file or directory below an exact component mount"))?;
                    grouped
                        .entry(owner)
                        .or_default()
                        .push(relative.parse().map_err(io::Error::other)?);
                }
            }
        }
        if grouped.len() > MAX_COMPONENTS {
            return invalid("too many selected Project edit components");
        }
        bundle::restore_new(
            &into,
            |private| {
                let mut components = Vec::new();
                for component in &manifest.manifest.components {
                    let Some(paths) = grouped.remove(&component.id) else {
                        continue;
                    };
                    let pin = snap
                        .pins
                        .iter()
                        .find(|p| p.component == component.id)
                        .filter(|p| p.repository == component.repository)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                "Snapshot component has no exact repository pin",
                            )
                        })?;
                    let repo = bound_repository(&bindings, component.id, component.repository)?;
                    if load_commit(&repo, pin.commit)?.root != pin.tree {
                        return invalid("selected component differs from the Snapshot Tree");
                    }
                    let scope = PathScope::normalize(paths);
                    let made = repo.create_edit_slice_from_scope(
                        &Revision::Commit(pin.commit),
                        &scope,
                        &private.join(component.id.to_string()),
                        true,
                        allow_missing,
                    )?;
                    components.push(ComponentSlice {
                        component: component.id,
                        repository: component.repository,
                        name: component.name.clone(),
                        base: made.base,
                        slice: made.id,
                        paths: made.paths,
                        absent_paths: made.absent_paths,
                    });
                }
                let selection = ProjectSelection {
                    schema: if components.iter().any(|row| !row.absent_paths.is_empty()) {
                        2
                    } else {
                        1
                    },
                    project: snap.project,
                    snapshot: snap.id.to_string(),
                    components,
                };
                let raw = serde_json::to_vec(&selection).map_err(io::Error::other)?;
                if raw.len() as u64 > INDEX_BYTES {
                    return invalid("Project edit selection exceeds its metadata budget");
                }
                crate::io::publish_new(&private.join(INDEX), &raw)?;
                Ok(ProjectEditReceipt {
                    id: blob_id(&raw).to_string(),
                    selection,
                })
            },
            || {},
        )
    }

    /// Capture every changed component into one atomic new directory. This
    /// is offline packaging, not a coordinated staging/commit operation.
    pub fn capture_project_edit_slice(
        slice: &Path,
        expected: ObjectId,
        into: &Path,
        include_removals: bool,
        compressed: bool,
    ) -> io::Result<SealedProjectPatches> {
        Self::capture_project_edit_slice_with_options(
            slice,
            expected,
            into,
            EditCaptureOptions {
                include_removals,
                compact: compressed,
                topology: false,
            },
        )
    }

    pub fn capture_project_edit_slice_with_options(
        slice: &Path,
        expected: ObjectId,
        into: &Path,
        options: EditCaptureOptions,
    ) -> io::Result<SealedProjectPatches> {
        require_atomic_host()?;
        let slice = fs::canonicalize(slice)?;
        let into = private_destination(into)?;
        if into.starts_with(&slice) {
            return invalid("captured Project patches must be outside the edit slice");
        }
        let root = Dir::open_ambient_dir(&slice, ambient_authority())?;
        let file = open_regular(&root, Path::new(INDEX))?;
        let raw = crate::io::read_bounded(file, INDEX_BYTES)?;
        if blob_id(&raw) != expected {
            return invalid("Project edit selection does not match its independently expected ID");
        }
        let selection: ProjectSelection = serde_json::from_slice(&raw).map_err(io::Error::other)?;
        crate::io::require_canonical_json(
            &selection,
            &raw,
            "Project edit selection is not canonical",
        )?;
        let reserved = selection
            .components
            .iter()
            .any(|row| !row.absent_paths.is_empty());
        if !matches!((selection.schema, reserved), (1, false) | (2, true))
            || selection.project.is_nil()
            || !(1..=MAX_COMPONENTS).contains(&selection.components.len())
        {
            return invalid("unsupported Project edit selection");
        }
        selection
            .snapshot
            .parse::<ObjectId>()
            .map_err(io::Error::other)?;
        let mut previous = None;
        let mut owners = BTreeSet::new();
        for row in &selection.components {
            if row.component.is_nil()
                || row.repository.is_nil()
                || !owners.insert(row.repository)
                || previous.is_some_and(|id| id >= row.component)
            {
                return invalid("Project edit selection has duplicate or unordered identities");
            }
            previous = Some(row.component);
        }
        bundle::restore_new(
            &into,
            |private| {
                let mut receipt = ProjectPatchReceipt {
                    schema: 1,
                    project: selection.project,
                    snapshot: selection.snapshot,
                    selection: expected.to_string(),
                    unchanged_components: 0,
                    patches: Vec::new(),
                };
                for row in selection.components {
                    let child = root.open_dir_nofollow(row.component.to_string())?;
                    let expected = row.slice.parse::<ObjectId>().map_err(io::Error::other)?;
                    let name = PathBuf::from(format!("{}.rvp", row.component));
                    let captured = Repository::capture_from_dir(
                        None,
                        &child,
                        expected,
                        &private.join(&name),
                        options,
                        Some(ExpectedComponentSlice {
                            repository: row.repository,
                            base: &row.base,
                            paths: &row.paths,
                            absent_paths: &row.absent_paths,
                        }),
                    )?;
                    if let Some(patch) = captured {
                        if patch.source_from != row.base {
                            return invalid(
                                "captured patch base differs from the Project edit selection",
                            );
                        }
                        receipt.patches.push(ComponentPatch {
                            component: row.component,
                            repository: row.repository,
                            name: row.name,
                            file: name,
                            patch,
                        });
                    } else {
                        receipt.unchanged_components += 1;
                    }
                }
                if receipt.patches.is_empty() {
                    return invalid("Project edit slice contains no changes");
                }
                let raw = serde_json::to_vec(&receipt).map_err(io::Error::other)?;
                crate::io::publish_new(&private.join("patches.json"), &raw)?;
                let id = blob_id(&raw).to_string();
                Ok(SealedProjectPatches { id, receipt })
            },
            || {},
        )
    }

    /// Read-only, path-local verification of a whole pinned patch set against
    /// the recipient's exact immutable Snapshot pins. This observation
    /// does not check a separate working index or approve publication.
    pub fn check_project_patch_set(
        &self,
        directory: &Path,
        expected_set: ObjectId,
        target: &SnapshotSelector,
    ) -> io::Result<ProjectPatchPreflight> {
        let (root, set) = self.open_checked_patch_set(directory, expected_set)?;
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        let mut reader = SnapshotQueryReader::new(&read);
        let id = reader.select(target)?;
        let target = reader.row(id, 1024)?;
        let bindings = crate::project::bindings(&read)?;
        let mut previous = None;
        let mut verified = Vec::with_capacity(set.patches.len());
        for component in set.patches {
            let required_file = PathBuf::from(format!("{}.rvp", component.component));
            if component.file != required_file
                || previous.is_some_and(|prev| prev >= component.component)
            {
                return invalid("Project patch set contains inconsistent component paths");
            }
            previous = Some(component.component);
            let pin = target.pins.iter().find(|p| p.component == component.component)
                .filter(|p| p.repository == component.repository)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target Snapshot does not bind a patch component to its original repository"))?;
            let repo = bound_repository(&bindings, pin.component, pin.repository)?;
            if load_commit(&repo, pin.commit)?.root != pin.tree {
                return invalid("target component differs from its Snapshot Tree");
            }
            let patch = open_regular(&root, &required_file)?;
            let expected = component
                .patch
                .id
                .parse::<ObjectId>()
                .map_err(io::Error::other)?;
            let checked = repo.check_project_patch(patch.into_std(), pin.commit, expected)?;
            if checked.patch != component.patch {
                return invalid("verified component patch differs from the checked set receipt");
            }
            verified.push(ProjectComponentPreflight {
                component: pin.component,
                repository: pin.repository,
                source_patch: checked.patch.id,
                checked_tip: checked.destination,
            });
        }
        Ok(ProjectPatchPreflight {
            set: expected_set.to_string(),
            source_snapshot: set.snapshot,
            target_snapshot: target.id.to_string(),
            components: verified,
        })
    }
    /// Turn exact portable edit sets into an ordinary protected Snapshot
    /// proposal. The owner worktrees, indexes, and branch tips never move.
    pub fn prepare_project_patch_set(
        &self,
        request: ProjectPatchPreparation<'_>,
    ) -> io::Result<SnapshotIntent> {
        let ProjectPatchPreparation {
            directory,
            expected_set,
            reference,
            expected_snapshot,
            author,
            message,
            payload_byte_budget,
            retarget,
        } = request;
        if author.name.is_empty() || author.email.is_empty() || message.is_empty() {
            return invalid("author name, author email, and commit message are required");
        }
        let (input, set) = self.open_checked_patch_set(directory, expected_set)?;
        let source_id = set.snapshot.parse::<ObjectId>().map_err(io::Error::other)?;
        if source_id.to_string() != set.snapshot {
            return invalid("Project patch set source Snapshot ID is not canonical");
        }
        if source_id != expected_snapshot && !retarget {
            return invalid(
                "Project patch set starts at a different Snapshot; explicit retargeting is required",
            );
        }
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        if read_ref(&read, reference)? != Some(expected_snapshot) {
            return invalid("Project ref changed before patch preparation");
        }
        let mut query = SnapshotQueryReader::new(&read);
        let target = query.row(expected_snapshot, 1024)?;
        let manifest = load_current(&read)?;
        if target.manifest != manifest.id {
            return invalid("Project patch publication requires the exact current composition");
        }
        let source = if source_id == target.id {
            target.clone()
        } else {
            let source = query.row(source_id, 1024)?;
            verify_snapshot_ancestry(&read, &target, source.id, &manifest, 65_536)?;
            source
        };
        let source_manifest = query.manifest(source.manifest)?.manifest.clone();
        let bindings = crate::project::bindings(&read)?;
        read.commit().map_err(sql_error)?;
        let mut previous = None;
        let mut ready = Vec::new();
        let mut remaining = payload_byte_budget.unwrap_or(2 << 30);
        for component in set.patches {
            let required_file = PathBuf::from(format!("{}.rvp", component.component));
            if component.file != required_file
                || previous.is_some_and(|id| id >= component.component)
            {
                return invalid("Project patch set contains inconsistent component paths");
            }
            previous = Some(component.component);
            let source_pin = source_manifest
                .components
                .iter()
                .zip(&source.pins)
                .find(|(entry, pin)| {
                    entry.id == component.component
                        && entry.name == component.name
                        && pin.repository == component.repository
                })
                .map(|(_, pin)| pin)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Project patch component does not match its original exact composition",
                    )
                })?;
            let (binding, pin) = manifest
                .manifest
                .components
                .iter()
                .zip(&target.pins)
                .find(|(binding, pin)| {
                    binding.id == component.component && pin.repository == source_pin.repository
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Project patch component no longer binds its original repository",
                    )
                })?;
            let repo = bound_repository(&bindings, pin.component, pin.repository)?;
            if load_commit(&repo, pin.commit)?.root != pin.tree {
                return invalid("target component differs from its Snapshot Tree");
            }
            let expected = component
                .patch
                .id
                .parse::<ObjectId>()
                .map_err(io::Error::other)?;
            let file = open_regular(&input, &required_file)?;
            let stage = repo.prepare_project_patch(
                file.into_std(),
                source_pin.commit,
                pin.commit,
                expected,
                remaining,
            )?;
            if stage.receipt != component.patch {
                return invalid("verified component patch differs from the checked set receipt");
            }
            remaining = remaining
                .checked_sub(stage.receipt.payload_bytes)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Project patch set exceeds its combined payload budget",
                    )
                })?;
            ready.push((binding.name.clone(), repo, *pin, stage));
        }
        let mut overrides = BTreeMap::new();
        for (name, repo, pin, stage) in ready {
            let child = repo.write_project_patch_child(
                pin.commit,
                pin.tree,
                stage,
                author.clone(),
                message.clone(),
            )?;
            overrides.insert(name, Revision::Commit(child));
        }
        self.prepare_snapshot_from_patch_set(
            reference,
            expected_snapshot,
            manifest.id,
            expected_set,
            source_id,
            &overrides,
        )
    }

    fn open_checked_patch_set(
        &self,
        directory: &Path,
        expected_set: ObjectId,
    ) -> io::Result<(Dir, ProjectPatchReceipt)> {
        let directory = fs::canonicalize(directory)?;
        let root = Dir::open_ambient_dir(directory, ambient_authority())?;
        let patchset = open_regular(&root, Path::new("patches.json"))?;
        let raw = crate::io::read_bounded(patchset, INDEX_BYTES)?;
        if blob_id(&raw) != expected_set {
            return invalid("Project patch set differs from the independently expected ID");
        }
        let set: ProjectPatchReceipt = serde_json::from_slice(&raw).map_err(io::Error::other)?;
        crate::io::require_canonical_json(&set, &raw, "Project patch set is not canonical")?;
        if set.schema != 1
            || set.project != self.info().id
            || !(1..=MAX_COMPONENTS).contains(&set.patches.len())
            || set.unchanged_components > MAX_COMPONENTS - set.patches.len()
        {
            return invalid("Project patch set does not match the recipient Project");
        }
        set.snapshot.parse::<ObjectId>().map_err(io::Error::other)?;
        set.selection
            .parse::<ObjectId>()
            .map_err(io::Error::other)?;
        Ok((root, set))
    }
}

fn open_regular(root: &Dir, path: &Path) -> io::Result<cap_std::fs::File> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    if !root.symlink_metadata(path)?.is_file() {
        return invalid("Project patch input is not an ordinary file");
    }
    let opened = root.open_with(path, &options)?;
    if !opened.metadata()?.is_file() {
        return invalid("Project patch input is not an ordinary file");
    }
    Ok(opened)
}

fn require_atomic_host() -> io::Result<()> {
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        Ok(())
    } else {
        invalid("Project edit slices require atomic new-directory publication")
    }
}
