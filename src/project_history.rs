//! Typed history filters in the Project Snapshot domain, never the repository DAG.
mod delivery;
pub use delivery::{DeliveryObservation, DeliveryQuery, DeliveryRef, DeliveryReport};
mod evidence;
mod release_pins;
pub use evidence::{
    ChangeSetEvidence, SnapshotEvidence, SnapshotGenerationEvidence, SnapshotOutputEvidence,
    SnapshotRunEvidence, SnapshotServiceEvidence,
};
pub use release_pins::{
    RolloutArtifactMatch, RolloutArtifactPage, RolloutArtifactQuery, RolloutChangeSetMatch,
    RolloutChangeSetPage, RolloutChangeSetQuery, RolloutPinMatch, RolloutPinPage, RolloutPinQuery,
};
mod backports;
mod change_trace;
mod overlap;
pub use backports::{ComponentBackports, ComponentSkipped, ProjectBackportStatus};
pub use change_trace::{
    DEFAULT_SNAPSHOT_TRACE_BUDGET, SnapshotChangeQuery, SnapshotChangeRow, SnapshotChangeTrace,
};
pub use overlap::{
    ChangeSetOverlap, DuplicateChange, DuplicateMember, SetComponentOverlap, SetOverlap,
};
mod native_pins;
mod path_manifest;
mod pending_exposure;
pub use pending_exposure::{
    ChangeSetExposurePage, ChangeSetExposureQuery, ExposedChangeSet, ExposedPin,
};
mod sets;
pub use sets::{SnapshotSetResult, SnapshotSetRow};

use crate::{
    format::Mode,
    object::ObjectId,
    path::{PathScope, RepoPath},
    project::{ManifestVersion, Project},
    repository::{Repository, sql_error},
    snapshot_identity::Snapshot,
    snapshots::{SnapshotQueryReader, SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum ProjectHistoryFilter<'a> {
    All,
    EffectiveContent,
    Component {
        selector: &'a str,
        content_only: bool,
    },
    Path(&'a RepoPath),
}
#[derive(Clone, Copy)]
enum HistoryPageFilter<'a> {
    Ordinary(ProjectHistoryFilter<'a>),
    PathManifest(&'a PathScope),
    Contains {
        component: &'a str,
        commit: ObjectId,
    },
}

#[derive(Debug, Serialize)]
pub struct ProjectHistory {
    pub target: String,
    pub since: Option<String>,
    pub total: usize,
    pub rows: Vec<ProjectHistoryRow>,
}
/// An exact first-parent page. The continuation is itself a retained
/// Snapshot ID, never a cursor relative to a mutable ref.
#[derive(Debug, Serialize)]
pub struct ProjectHistoryPage {
    pub anchor: String,
    pub examined: usize,
    pub next_anchor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_scope: Option<HistoryPathScope>,
    pub rows: Vec<ProjectHistoryRow>,
}

#[derive(Debug, Serialize)]
pub struct HistoryPathScope {
    pub id: String,
    pub paths: usize,
    pub payload_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct ProjectHistoryRow {
    pub snapshot: String,
    pub previous: Option<String>,
    pub content: String,
    pub reason: &'static str,
}

impl Project {
    pub fn query_snapshot_history_page(
        &self,
        target: &SnapshotSelector,
        filter: ProjectHistoryFilter<'_>,
        limit: usize,
        scan: usize,
    ) -> io::Result<ProjectHistoryPage> {
        self.history_page(target, HistoryPageFilter::Ordinary(filter), limit, scan)
    }

    /// Page exact mounted paths listed in a literal independently byte-bounded manifest.
    pub fn query_snapshot_path_manifest_page(
        &self,
        target: &SnapshotSelector,
        manifest: impl io::BufRead,
        bytes: u64,
        limit: usize,
        scan: usize,
    ) -> io::Result<ProjectHistoryPage> {
        let paths = PathScope::from_manifest(manifest, bytes)?;
        self.history_page(target, HistoryPageFilter::PathManifest(&paths), limit, scan)
    }

    /// An exact bounded Snapshot page filtered by inclusive component ancestry.
    pub fn query_snapshot_contains_page(
        &self,
        target: &SnapshotSelector,
        component: &str,
        commit: ObjectId,
        limit: usize,
        scan: usize,
    ) -> io::Result<ProjectHistoryPage> {
        self.history_page(
            target,
            HistoryPageFilter::Contains { component, commit },
            limit,
            scan,
        )
    }

    fn history_page(
        &self,
        target: &SnapshotSelector,
        filter: HistoryPageFilter<'_>,
        limit: usize,
        scan: usize,
    ) -> io::Result<ProjectHistoryPage> {
        if !(1..=1000).contains(&limit) || !(1..=4096).contains(&scan) {
            return Err(invalid(
                "history page needs 1–1000 results and a 1–4096 Snapshot scan window",
            ));
        }
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        let mut reader = SnapshotQueryReader::new(&read);
        let bindings = if matches!(
            filter,
            HistoryPageFilter::Ordinary(ProjectHistoryFilter::Path(_))
                | HistoryPageFilter::PathManifest(_)
                | HistoryPageFilter::Contains { .. }
        ) {
            crate::project::bindings(&read)?
        } else {
            BTreeMap::new()
        };
        let mut sources = SourceProjection {
            bindings: &bindings,
            repositories: BTreeMap::new(),
            entries: BTreeMap::new(),
        };
        let mut ancestry = native_pins::PinAncestry::new(&bindings);
        let mut ancestry_budget = 1_000_000usize;
        let anchor = reader.select(target)?;
        let mut next = Some(anchor);
        let mut lookahead = None;
        let mut rows = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut next_path = None;
        let mut path_manifest = path_manifest::ProjectPaths::new(&bindings);
        let mut next_projection = None;
        let mut examined = 0;
        while let Some(id) = next.filter(|_| examined < scan && rows.len() < limit) {
            if !seen.insert(id) {
                return Err(invalid(
                    "Project Snapshot page contains a first-parent cycle",
                ));
            }
            let current = match lookahead.take() {
                Some(row) => row,
                None => reader.row(id, 1024)?,
            };
            next = current.parents.first().copied();
            if next.is_some_and(|candidate| seen.contains(&candidate)) {
                return Err(invalid(
                    "Project Snapshot page contains a first-parent cycle",
                ));
            }
            let reason = match filter {
                HistoryPageFilter::Ordinary(ProjectHistoryFilter::All) => Some("retained Snapshot"),
                HistoryPageFilter::Contains { component, commit } => {
                    let manifest = reader.manifest(current.manifest)?;
                    if let Some(pin) = native_pins::component_pin(&current, manifest, component) {
                        let (contains, used) = ancestry.contains(pin, commit, ancestry_budget)?;
                        ancestry_budget -= used;
                        contains.then_some("component history contains Commit")
                    } else {
                        None
                    }
                }
                HistoryPageFilter::PathManifest(paths) => {
                    let state = if let Some(previously_checked) = next_projection.take() {
                        previously_checked
                    } else {
                        path_manifest.observe(
                            &current,
                            reader.manifest(current.manifest)?,
                            paths,
                        )?
                    };
                    lookahead = next.map(|id| reader.row(id, 1024)).transpose()?;
                    let earlier = lookahead
                        .as_ref()
                        .map(|row| {
                            path_manifest.observe(row, reader.manifest(row.manifest)?, paths)
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let found = path_manifest::changed(&state, &earlier);
                    next_projection = Some(earlier);
                    found.then_some("composed immutable paths changed")
                }
                HistoryPageFilter::Ordinary(ordinary) => {
                    lookahead = next.map(|id| reader.row(id, 1024)).transpose()?;
                    let previous = lookahead
                        .as_ref()
                        .map(|row| {
                            reader
                                .manifest(row.manifest)
                                .map(|definition| (row, definition))
                        })
                        .transpose()?;
                    history_reason(
                        ordinary,
                        (&current, reader.manifest(current.manifest)?),
                        previous,
                        &mut sources,
                        &mut next_path,
                    )?
                }
            };
            examined += 1;
            if let Some(reason) = reason {
                rows.push(ProjectHistoryRow {
                    snapshot: id.to_string(),
                    previous: next.map(|id| id.to_string()),
                    content: current.content.to_string(),
                    reason,
                });
            }
        }
        Ok(ProjectHistoryPage {
            anchor: anchor.to_string(),
            examined,
            next_anchor: next.map(|id| id.to_string()),
            path_scope: if let HistoryPageFilter::PathManifest(paths) = filter {
                let mut canonical = Vec::new();
                for path in paths.roots() {
                    canonical.extend_from_slice(path.as_str().as_bytes());
                    canonical.push(b'\n');
                }
                Some(HistoryPathScope {
                    id: crate::object::blob_id(&canonical).to_string(),
                    paths: paths.roots().len(),
                    payload_verified: false,
                })
            } else {
                None
            },
            rows,
        })
    }

    pub fn query_snapshot_history(
        &self,
        target: &SnapshotSelector,
        since: Option<&SnapshotSelector>,
        filter: ProjectHistoryFilter<'_>,
        limit: usize,
    ) -> io::Result<ProjectHistory> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid("Project history display limit must be 1–1000"));
        }
        let ((history, manifests, bindings), since) = self.history_selection(target, since)?;
        let target = history
            .last()
            .ok_or_else(|| invalid("Project Snapshot history is empty"))?
            .id;

        let begin = if let Some(base) = since {
            history.iter().position(|s| s.id == base).ok_or_else(|| {
                invalid("Project history baseline is not an ancestor of the selected Snapshot")
            })? + 1
        } else {
            0
        };
        let mut sources = SourceProjection {
            bindings: &bindings,
            repositories: BTreeMap::new(),
            entries: BTreeMap::new(),
        };
        let mut rows = Vec::new();
        let mut total = 0;
        let mut next_path = None;
        for index in (begin..history.len()).rev() {
            let snapshot = &history[index];
            let previous = index.checked_sub(1).map(|i| &history[i]);
            let current_manifest = pinned_manifest(&manifests, snapshot)?;
            let before = previous
                .map(|s| pinned_manifest(&manifests, s))
                .transpose()?;
            let found = history_reason(
                filter,
                (snapshot, current_manifest),
                previous.zip(before),
                &mut sources,
                &mut next_path,
            )?;
            if let Some(reason) = found {
                total += 1;
                if rows.len() < limit {
                    rows.push(ProjectHistoryRow {
                        snapshot: snapshot.id.to_string(),
                        previous: previous.map(|s| s.id.to_string()),
                        content: snapshot.content.to_string(),
                        reason,
                    });
                }
            }
        }
        Ok(ProjectHistory {
            target: target.to_string(),
            since: since.map(|id| id.to_string()),
            total,
            rows,
        })
    }
}

fn history_reason(
    filter: ProjectHistoryFilter<'_>,
    (snapshot, manifest): (&Snapshot, &ManifestVersion),
    previous: Option<(&Snapshot, &ManifestVersion)>,
    sources: &mut SourceProjection<'_>,
    next_path: &mut Option<PathValue>,
) -> io::Result<Option<&'static str>> {
    Ok(match filter {
        ProjectHistoryFilter::All => Some("published Snapshot"),
        ProjectHistoryFilter::EffectiveContent => previous
            .is_none_or(|(p, _)| p.content != snapshot.content)
            .then_some("effective Project content changed"),
        ProjectHistoryFilter::Component {
            selector,
            content_only,
        } => {
            let old = previous.and_then(|(s, m)| component(s, m, selector));
            let new = component(snapshot, manifest, selector);
            let changed = if content_only {
                old.map(|(loc, _, tree)| (loc, tree)) != new.map(|(loc, _, tree)| (loc, tree))
            } else {
                old != new
            };
            changed.then_some(if content_only {
                "component mount or tree changed"
            } else {
                "component mount or exact pin changed"
            })
        }
        ProjectHistoryFilter::Path(path) => {
            let current = match next_path.take() {
                Some(value) => value,
                None => sources.project(snapshot, manifest, path)?,
            };
            let old = match previous {
                Some((s, m)) => sources.project(s, m, path)?,
                None => Vec::new(),
            };
            let changed = current != old;
            *next_path = Some(old);
            changed.then_some("composed immutable path changed")
        }
    })
}

fn pinned_manifest<'a>(
    manifests: &'a BTreeMap<ObjectId, ManifestVersion>,
    snapshot: &Snapshot,
) -> io::Result<&'a ManifestVersion> {
    manifests
        .get(&snapshot.manifest)
        .ok_or_else(|| invalid("Project history is missing a pinned manifest"))
}
fn component<'a>(
    snapshot: &Snapshot,
    manifest: &'a ManifestVersion,
    selector: &str,
) -> Option<(&'a str, ObjectId, ObjectId)> {
    let by_id = Uuid::parse_str(selector).ok();
    manifest
        .manifest
        .components
        .iter()
        .find(|c| {
            if let Some(id) = by_id {
                c.id == id
            } else {
                c.name == selector
            }
        })
        .and_then(|c| {
            snapshot
                .pins
                .iter()
                .find(|p| p.component == c.id)
                .map(|p| (c.mount.as_str(), p.commit, p.tree))
        })
}

type PathValue = Vec<(String, Mode, ObjectId)>;
struct SourceProjection<'a> {
    bindings: &'a BTreeMap<Uuid, (Uuid, PathBuf)>,
    repositories: BTreeMap<Uuid, Repository>,
    entries: BTreeMap<(Uuid, ObjectId, String), Option<(Mode, ObjectId)>>,
}
impl SourceProjection<'_> {
    fn project(
        &mut self,
        snapshot: &Snapshot,
        definition: &ManifestVersion,
        path: &RepoPath,
    ) -> io::Result<PathValue> {
        let expression = path.as_str();
        let mut out = Vec::new();
        for (component, pin) in definition.manifest.components.iter().zip(&snapshot.pins) {
            if contains(expression, &component.mount) {
                out.push((component.mount.clone(), Mode::Directory, pin.tree));
                continue;
            }
            let Some(relative) = expression
                .strip_prefix(&component.mount)
                .and_then(|tail| tail.strip_prefix('/'))
            else {
                continue;
            };
            // A historical component can be replaced by a new binding to
            // another physical checkout of the same logical repository.
            let key = (component.id, pin.tree, relative.to_owned());
            let value = match self.entries.entry(key) {
                Entry::Occupied(row) => *row.get(),
                Entry::Vacant(row) => {
                    let repo = match self.repositories.entry(component.id) {
                        Entry::Occupied(repo) => repo.into_mut(),
                        Entry::Vacant(repo) => repo.insert(bound_repository(
                            self.bindings,
                            component.id,
                            pin.repository,
                        )?),
                    };
                    let path: RepoPath = relative.parse().map_err(io::Error::other)?;
                    *row.insert(crate::restore::tree_entry(repo, pin.tree, &path)?)
                }
            };
            if let Some((mode, id)) = value {
                out.push((expression.into(), mode, id));
            }
        }
        out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}
fn contains(prefix: &str, path: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.starts_with('/'))
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
