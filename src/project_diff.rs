//! Read-only comparison of two exact, published composed file trees.
use crate::{
    diff::{DiffRow, Side, diff_composed_maps},
    history::load_commit,
    path::{PathScope, RepoPath},
    project::{ManifestVersion, Project},
    project_manifest_delta::{ManifestDelta, describe_manifest_change},
    repository::Repository,
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, bound_repository},
    transition::{Files, ordered_files},
    tree_review::changed_tree_files,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    io,
    path::PathBuf,
};
use uuid::Uuid;

const ENTRY_BUDGET: usize = 250_000;
const PATH_BUDGET: usize = 32 << 20;
type Repositories = BTreeMap<(Uuid, Uuid), Repository>;
type Bindings = BTreeMap<Uuid, (Uuid, PathBuf)>;
type Mounts<'a> = BTreeMap<&'a str, Pin>;

pub(crate) struct Comparison {
    pub(crate) before: Snapshot,
    pub(crate) after: Snapshot,
    pub(crate) old_manifest: ManifestVersion,
    pub(crate) new_manifest: ManifestVersion,
    pub(crate) bindings: Bindings,
}

#[derive(Debug, Serialize)]
pub struct SnapshotDiff {
    pub project: Uuid,
    pub from: String,
    pub to: String,
    pub from_manifest: String,
    pub to_manifest: String,
    pub from_content: String,
    pub to_content: String,
    pub patch: bool,
    pub paths: Vec<DiffRow>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotPathDiff {
    pub project: Uuid,
    pub from: String,
    pub to: String,
    pub paths: Vec<String>,
    /// This report reads exact immutable metadata, not the selected Blob bodies.
    pub payload_verified: bool,
}

#[derive(Clone, Copy)]
pub enum WorkspaceCompareScope {
    Layout,
    Files { patch: bool },
}

#[derive(Debug, Serialize)]
pub struct WorkspaceComparison {
    pub project: Uuid,
    pub from: WorkspaceEndpoint,
    pub to: WorkspaceEndpoint,
    pub manifest_change: Option<ManifestDelta>,
    pub pins: Vec<WorkspacePinDelta>,
    /// None means native files were not inspected, not that there were no changes.
    pub files: Option<SnapshotDiff>,
    /// Names-only selection reads exact tree metadata, never Blob bodies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_diff: Option<SnapshotPathDiff>,
}

enum WorkspaceComparisonMode<'a> {
    Layout,
    Files { patch: bool },
    Names(Option<&'a PathScope>),
}

#[derive(Debug, Serialize)]
pub struct WorkspaceEndpoint {
    pub id: Uuid,
    pub name: String,
    pub snapshot: String,
    pub manifest: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct WorkspacePinDelta {
    pub component: Uuid,
    pub before: Option<WorkspacePinIdentity>,
    pub after: Option<WorkspacePinIdentity>,
}

#[derive(Debug, Serialize)]
pub struct WorkspacePinIdentity {
    pub repository: Uuid,
    pub commit: String,
    pub tree: String,
}

impl Project {
    pub fn diff_snapshots(
        &self,
        before: &SnapshotSelector,
        after: &SnapshotSelector,
        patch: bool,
    ) -> io::Result<SnapshotDiff> {
        let selection = self.snapshot_comparison(before, after)?;
        self.diff_composition(&selection, patch)
    }

    /// Compare mounted path identities and modes without reading Blob bodies.
    /// Optional literal prefixes omit out-of-scope owners and subtrees.
    pub fn diff_snapshot_paths(
        &self,
        before: &SnapshotSelector,
        after: &SnapshotSelector,
        paths: &[RepoPath],
    ) -> io::Result<SnapshotPathDiff> {
        let scope = (!paths.is_empty())
            .then(|| PathScope::new(paths, "Project diff needs 1–32 literal selected paths"))
            .transpose()?;
        self.diff_snapshot_paths_at(before, after, scope.as_ref())
    }

    /// A bounded UTF-8 list is the same literal path semantics as direct
    /// flags, without an argument-count ceiling or one query per selector.
    pub fn diff_snapshot_paths_manifest(
        &self,
        before: &SnapshotSelector,
        after: &SnapshotSelector,
        input: impl io::BufRead,
        manifest_bytes: u64,
    ) -> io::Result<SnapshotPathDiff> {
        let scope = PathScope::from_manifest(input, manifest_bytes)?;
        self.diff_snapshot_paths_at(before, after, Some(&scope))
    }

    fn diff_snapshot_paths_at(
        &self,
        before: &SnapshotSelector,
        after: &SnapshotSelector,
        scope: Option<&PathScope>,
    ) -> io::Result<SnapshotPathDiff> {
        let selection = self.snapshot_comparison(before, after)?;
        self.diff_composition_paths(&selection, scope)
    }

    fn diff_composition_paths(
        &self,
        sel: &Comparison,
        scope: Option<&PathScope>,
    ) -> io::Result<SnapshotPathDiff> {
        let a = mounts(&sel.before, &sel.old_manifest);
        let b = mounts(&sel.after, &sel.new_manifest);
        let (old, new, _) = composition_files(&a, &b, &sel.bindings, scope)?;
        let mut bytes = 0;
        let mut paths = Vec::new();
        for (path, before, after) in ordered_files(&old, &new) {
            if before != after {
                bytes += path.as_str().len() + 16;
                if bytes > PATH_BUDGET {
                    return Err(invalid("composed path diff exceeds its response budget"));
                }
                paths.push(path.as_str().to_owned());
            }
        }
        Ok(SnapshotPathDiff {
            project: self.info().id,
            from: sel.before.id.to_string(),
            to: sel.after.id.to_string(),
            paths,
            payload_verified: false,
        })
    }

    /// Anchor both workspace names and their published layouts together.
    /// Existing independent checkout HEADs, index and working files are excluded.
    pub fn compare_pinned_workspaces(
        &self,
        from: &str,
        to: &str,
        scope: WorkspaceCompareScope,
    ) -> io::Result<WorkspaceComparison> {
        let mode = match scope {
            WorkspaceCompareScope::Layout => WorkspaceComparisonMode::Layout,
            WorkspaceCompareScope::Files { patch } => WorkspaceComparisonMode::Files { patch },
        };
        self.compare_pinned_workspaces_at(from, to, mode)
    }

    /// Compare exact mounted names selected by literal prefixes.
    pub fn compare_pinned_workspace_paths(
        &self,
        from: &str,
        to: &str,
        paths: &[RepoPath],
    ) -> io::Result<WorkspaceComparison> {
        let scope = (!paths.is_empty())
            .then(|| PathScope::new(paths, "Workspace diff needs 1–32 literal selected paths"))
            .transpose()?;
        self.compare_pinned_workspaces_at(from, to, WorkspaceComparisonMode::Names(scope.as_ref()))
    }

    /// Same projection as direct selectors, with a bounded UTF-8 path manifest.
    pub fn compare_pinned_workspace_paths_manifest(
        &self,
        from: &str,
        to: &str,
        input: impl io::BufRead,
        manifest_bytes: u64,
    ) -> io::Result<WorkspaceComparison> {
        let scope = PathScope::from_manifest(input, manifest_bytes)?;
        self.compare_pinned_workspaces_at(from, to, WorkspaceComparisonMode::Names(Some(&scope)))
    }

    fn compare_pinned_workspaces_at(
        &self,
        from: &str,
        to: &str,
        mode: WorkspaceComparisonMode<'_>,
    ) -> io::Result<WorkspaceComparison> {
        let (before, after, selection) = self.workspace_snapshot_comparison(
            from,
            to,
            !matches!(mode, WorkspaceComparisonMode::Layout),
        )?;
        let endpoint = |view: crate::project_workspace::WorkspaceView, snapshot: &Snapshot| {
            WorkspaceEndpoint {
                id: view.id,
                name: view.name,
                snapshot: snapshot.id.to_string(),
                manifest: snapshot.manifest.to_string(),
                content: snapshot.content.to_string(),
            }
        };
        let pins = |snapshot: &Snapshot| -> BTreeMap<_, _> {
            snapshot
                .pins
                .iter()
                .map(|row| (row.component, *row))
                .collect()
        };
        let identity = |pin: &Pin| WorkspacePinIdentity {
            repository: pin.repository,
            commit: pin.commit.to_string(),
            tree: pin.tree.to_string(),
        };
        let (old, new) = (pins(&selection.before), pins(&selection.after));
        let ids: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
        let pin_changes = ids
            .into_iter()
            .filter_map(|component| {
                let (a, b) = (old.get(&component), new.get(&component));
                (a != b).then(|| WorkspacePinDelta {
                    component,
                    before: a.map(identity),
                    after: b.map(identity),
                })
            })
            .collect();
        let manifest_change = (selection.old_manifest.id != selection.new_manifest.id)
            .then(|| describe_manifest_change(&selection.old_manifest, &selection.new_manifest));
        let (files, path_diff) = match mode {
            WorkspaceComparisonMode::Layout => (None, None),
            WorkspaceComparisonMode::Files { patch } => {
                (Some(self.diff_composition(&selection, patch)?), None)
            }
            WorkspaceComparisonMode::Names(scope) => {
                (None, Some(self.diff_composition_paths(&selection, scope)?))
            }
        };
        Ok(WorkspaceComparison {
            project: self.info().id,
            from: endpoint(before, &selection.before),
            to: endpoint(after, &selection.after),
            manifest_change,
            pins: pin_changes,
            files,
            path_diff,
        })
    }

    fn diff_composition(&self, selection: &Comparison, patch: bool) -> io::Result<SnapshotDiff> {
        let a = mounts(&selection.before, &selection.old_manifest);
        let b = mounts(&selection.after, &selection.new_manifest);
        let (before, after, repos) = composition_files(&a, &b, &selection.bindings, None)?;
        let source = |side, path: &RepoPath| {
            let endpoints = match side {
                Side::Before => &a,
                Side::After => &b,
            };
            let full = path.as_str();
            let pin = full
                .match_indices('/')
                .find_map(|(n, _)| endpoints.get(&full[..n]))
                .ok_or_else(|| invalid("composed diff path has no pinned owner"))?;
            repos
                .get(&(pin.component, pin.repository))
                .ok_or_else(|| invalid("composed diff owner not loaded"))
        };
        let paths = diff_composed_maps(
            &before,
            &after,
            patch,
            |side, path, id| source(side, path)?.content(id),
            |side, path, id| source(side, path)?.pool().verify_blob(id),
        )?;
        Ok(SnapshotDiff {
            project: self.info().id,
            from: selection.before.id.to_string(),
            to: selection.after.id.to_string(),
            from_manifest: selection.before.manifest.to_string(),
            to_manifest: selection.after.manifest.to_string(),
            from_content: selection.before.content.to_string(),
            to_content: selection.after.content.to_string(),
            patch,
            paths,
        })
    }
}

fn composition_files(
    a: &Mounts<'_>,
    b: &Mounts<'_>,
    bindings: &Bindings,
    scope: Option<&PathScope>,
) -> io::Result<(Files, Files, Repositories)> {
    let mut repos = Repositories::new();
    let mut budget = Budget {
        entries: ENTRY_BUDGET,
        paths: PATH_BUDGET,
    };
    let mut before = project_files(a, b, bindings, &mut repos, &mut budget, scope)?;
    let mut after = project_files(b, a, bindings, &mut repos, &mut budget, scope)?;
    for (&mount, old) in a {
        let Some(new) = b
            .get(mount)
            .filter(|new| paired(old, new) && old.tree != new.tree)
        else {
            continue;
        };
        let Some(picked) = mount_selection(scope, mount)? else {
            continue;
        };
        let repo = member(&mut repos, bindings, old)?;
        verify_pin(repo, old)?;
        verify_pin(repo, new)?;
        let (left, right) = match picked {
            MountSelection::All => {
                changed_tree_files(repo, old.tree, new.tree, &mut budget.entries)?
            }
            MountSelection::Selected(paths) => crate::tree_review::changed_tree_files_under(
                repo,
                old.tree,
                new.tree,
                &paths,
                &mut budget.entries,
            )?,
        };
        append(&mut before, mount, left, &mut budget)?;
        append(&mut after, mount, right, &mut budget)?;
    }
    Ok((before, after, repos))
}

enum MountSelection {
    All,
    Selected(BTreeSet<RepoPath>),
}

fn mount_selection(scope: Option<&PathScope>, mount: &str) -> io::Result<Option<MountSelection>> {
    let Some(scope) = scope else {
        return Ok(Some(MountSelection::All));
    };
    if scope.contains(mount) {
        return Ok(Some(MountSelection::All));
    }
    let prefix = format!("{mount}/");
    let mut paths = BTreeSet::new();
    for path in scope.descendants(mount) {
        let relative = path
            .as_str()
            .strip_prefix(&prefix)
            .ok_or_else(|| invalid("composed diff path escaped its exact mount"))?;
        paths.insert(relative.parse().map_err(io::Error::other)?);
    }
    Ok((!paths.is_empty()).then_some(MountSelection::Selected(paths)))
}

fn mounts<'a>(snapshot: &Snapshot, manifest: &'a ManifestVersion) -> Mounts<'a> {
    manifest
        .manifest
        .components
        .iter()
        .zip(&snapshot.pins)
        .map(|(component, pin)| (component.mount.as_str(), *pin))
        .collect()
}

struct Budget {
    entries: usize,
    paths: usize,
}
fn project_files(
    this: &Mounts<'_>,
    other: &Mounts<'_>,
    bindings: &Bindings,
    repos: &mut Repositories,
    budget: &mut Budget,
    scope: Option<&PathScope>,
) -> io::Result<Files> {
    let mut files = Files::new();
    for (&mount, pin) in this {
        if other.get(mount).is_some_and(|compare| {
            (compare.repository == pin.repository && compare.tree == pin.tree)
                || paired(pin, compare)
        }) {
            // Equal mounts do not enter the projection. Paired changed mounts
            // are visited together so they can prune identical subtrees.
            continue;
        }
        let Some(picked) = mount_selection(scope, mount)? else {
            continue;
        };
        let repo = member(repos, bindings, pin)?;
        verify_pin(repo, pin)?;
        let projected = match picked {
            MountSelection::All => repo.tree_files_from_root(pin.tree, &mut budget.entries)?,
            MountSelection::Selected(paths) => {
                repo.tree_files_under_root(pin.tree, &paths, &mut budget.entries)?
            }
        };
        append(&mut files, mount, projected, budget)?;
    }
    Ok(files)
}

fn paired(a: &Pin, b: &Pin) -> bool {
    a.component == b.component && a.repository == b.repository
}

fn member<'a>(
    repos: &'a mut Repositories,
    bindings: &Bindings,
    pin: &Pin,
) -> io::Result<&'a Repository> {
    match repos.entry((pin.component, pin.repository)) {
        Entry::Occupied(entry) => Ok(entry.into_mut()),
        Entry::Vacant(entry) => {
            Ok(entry.insert(bound_repository(bindings, pin.component, pin.repository)?))
        }
    }
}

fn verify_pin(repo: &Repository, pin: &Pin) -> io::Result<()> {
    if load_commit(repo, pin.commit)?.root != pin.tree {
        return Err(invalid("Snapshot pin does not match its tree"));
    }
    Ok(())
}

fn append(files: &mut Files, mount: &str, local: Files, budget: &mut Budget) -> io::Result<()> {
    for (file, entry) in local {
        let full: RepoPath = format!("{mount}/{}", file.as_str())
            .parse()
            .map_err(io::Error::other)?;
        budget.paths = budget
            .paths
            .checked_sub(full.as_str().len())
            .ok_or_else(|| invalid("composed diff exceeds its path memory budget"))?;
        if files.insert(full, entry).is_some() {
            return Err(invalid("composed diff has overlapping mounts"));
        }
    }
    Ok(())
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
