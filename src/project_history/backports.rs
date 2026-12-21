//! Backport status of every component whose pin differs between Snapshots.
use crate::{
    backport_status::BackportPreview,
    history::load_commit,
    project::{Project, bindings},
    repository::sql_error,
    snapshots::{SnapshotQueryReader, SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ComponentBackports {
    pub component: Uuid,
    pub name: String,
    pub repository: Uuid,
    pub upstream_commit: String,
    pub release_commit: String,
    pub report: crate::backport_status::BackportReport,
}

#[derive(Debug, Serialize)]
pub struct ComponentSkipped {
    pub component: Uuid,
    pub name: String,
    pub reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ProjectBackportStatus {
    pub upstream: String,
    pub release: String,
    pub components: Vec<ComponentBackports>,
    pub unchanged: Vec<String>,
    pub skipped: Vec<ComponentSkipped>,
}

impl Project {
    /// For every component whose pin differs between two Snapshots, classify
    /// each upstream-only Commit against the release pin's own history.
    /// Read-only; each component is compared in its own native repository.
    pub fn backport_status(
        &self,
        release: &SnapshotSelector,
        upstream: &SnapshotSelector,
        budget: usize,
        plan: bool,
    ) -> io::Result<ProjectBackportStatus> {
        self.backport_status_with_preview(release, upstream, budget, plan.into())
    }

    pub fn backport_status_with_preview(
        &self,
        release: &SnapshotSelector,
        upstream: &SnapshotSelector,
        budget: usize,
        preview: BackportPreview,
    ) -> io::Result<ProjectBackportStatus> {
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        let mut reader = SnapshotQueryReader::new(&read);
        let local = bindings(&read)?;
        let up_id = reader.select(upstream)?;
        let rel_id = reader.select(release)?;
        let up = reader.row(up_id, 65_536)?;
        let rel = reader.row(rel_id, 65_536)?;
        let names: std::collections::BTreeMap<Uuid, String> = reader
            .manifest(up.manifest)?
            .manifest
            .components
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        let mut out = ProjectBackportStatus {
            upstream: up_id.to_string(),
            release: rel_id.to_string(),
            components: Vec::new(),
            unchanged: Vec::new(),
            skipped: Vec::new(),
        };
        for pin in &up.pins {
            let name = names.get(&pin.component).cloned().unwrap_or_default();
            let Some(other) = rel.pins.iter().find(|p| p.component == pin.component) else {
                out.skipped.push(ComponentSkipped {
                    component: pin.component,
                    name,
                    reason: "not pinned in the release Snapshot",
                });
                continue;
            };
            if other.repository != pin.repository {
                out.skipped.push(ComponentSkipped {
                    component: pin.component,
                    name,
                    reason: "pinned to a different repository in the release Snapshot",
                });
                continue;
            }
            if other.commit == pin.commit {
                out.unchanged.push(name);
                continue;
            }
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            for (commit, tree) in [(pin.commit, pin.tree), (other.commit, other.tree)] {
                if load_commit(&repo, commit)?.root != tree {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "native Commit Tree does not match the published component pin",
                    ));
                }
            }
            out.components.push(ComponentBackports {
                component: pin.component,
                name,
                repository: pin.repository,
                upstream_commit: pin.commit.to_string(),
                release_commit: other.commit.to_string(),
                report: repo.backport_status_with_preview(
                    pin.commit,
                    other.commit,
                    budget,
                    preview,
                )?,
            });
        }
        read.commit().map_err(sql_error)?;
        Ok(out)
    }
}
