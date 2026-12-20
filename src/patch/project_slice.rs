//! Prepare an explicit edit handoff from one Project Snapshot and capture
//! ordinary native patches without inventing a Project commit or moving refs.
use super::{slice::private_destination, *};
use crate::{
    history::load_commit,
    object::blob_id,
    project::Project,
    repository::sql_error,
    snapshots::{SnapshotQueryReader, SnapshotSelector, bound_repository},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Deserialize;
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
}

#[derive(Debug, Serialize)]
pub struct ProjectEditReceipt {
    pub id: String,
    #[serde(flatten)]
    selection: ProjectSelection,
}

#[derive(Debug, Serialize)]
pub struct ProjectPatchReceipt {
    pub project: Uuid,
    pub snapshot: String,
    pub selection: String,
    pub unchanged_components: usize,
    pub patches: Vec<ComponentPatch>,
}

#[derive(Debug, Serialize)]
pub struct ComponentPatch {
    pub component: Uuid,
    pub repository: Uuid,
    pub name: String,
    pub file: PathBuf,
    pub patch: PatchReceipt,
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
        require_atomic_host()?;
        if scopes.is_empty() || scopes.len() > MAX_COMPONENTS * 32 {
            return invalid("a Project edit slice needs explicit component paths");
        }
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
                    let made = repo.create_edit_slice(
                        &Revision::Commit(pin.commit),
                        &paths,
                        &private.join(component.id.to_string()),
                        true,
                    )?;
                    components.push(ComponentSlice {
                        component: component.id,
                        repository: component.repository,
                        name: component.name.clone(),
                        base: made.base,
                        slice: made.id,
                        paths: made.paths,
                    });
                }
                let selection = ProjectSelection {
                    schema: 1,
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
    ) -> io::Result<ProjectPatchReceipt> {
        require_atomic_host()?;
        let slice = fs::canonicalize(slice)?;
        let into = private_destination(into)?;
        if into.starts_with(&slice) {
            return invalid("captured Project patches must be outside the edit slice");
        }
        let root = Dir::open_ambient_dir(&slice, ambient_authority())?;
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        if !root.symlink_metadata(INDEX)?.is_file() {
            return invalid("Project edit selection must be an ordinary file");
        }
        let file = root.open_with(INDEX, &options)?;
        if !file.metadata()?.is_file() {
            return invalid("Project edit selection must be an ordinary file");
        }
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
        if selection.schema != 1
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
                        include_removals,
                        compressed,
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
                Ok(receipt)
            },
            || {},
        )
    }
}

fn require_atomic_host() -> io::Result<()> {
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        Ok(())
    } else {
        invalid("Project edit slices require atomic new-directory publication")
    }
}
