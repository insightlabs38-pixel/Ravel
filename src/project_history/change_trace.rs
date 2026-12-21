//! Exact change presence across retained Project Snapshots.
//!
//! `snapshot log --contains` answers whether each Snapshot's component pin
//! descends from one Commit. Release work also needs the copies: a fix that
//! reached a release only as a cherry-pick, or a faulty change that was
//! backported and later reverted. This walks the first-parent Snapshot page
//! once and resolves every component pin through one shared memoized
//! [`ChangeTracer`], so a hundred Snapshots over one history cost one walk.
use super::{invalid, native_pins::component_pin};
use crate::{
    change_trace::{CarrierRow, ChangeTracer, DEFAULT_TRACE_BUDGET, Presence, State, TraceStats},
    history::load_commit,
    object::ObjectId,
    project::{Project, bindings},
    repository::sql_error,
    snapshots::{SnapshotQueryReader, SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct SnapshotChangeQuery<'a> {
    pub from: &'a SnapshotSelector,
    pub component: &'a str,
    pub target: ObjectId,
    pub fix: Option<ObjectId>,
    pub scan: usize,
    pub budget: usize,
    /// Preview an in-memory replay of the change onto each pin that lacks it.
    pub plan: bool,
}

#[derive(Debug, Serialize)]
pub struct SnapshotChangeRow {
    pub snapshot: String,
    /// Exact component pin; absent when the Snapshot does not include it.
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<State>,
    pub by_ancestry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<State>,
    /// The whole change is present and, when a fix is named, the whole fix
    /// is not. Exact identity only; never a claim about behavior.
    pub exposed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::change_trace::ReplayPreview>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotChangeTrace {
    pub anchor: String,
    pub component: Uuid,
    pub repository: Uuid,
    pub target: String,
    pub fix: Option<String>,
    pub examined: usize,
    pub next_anchor: Option<String>,
    pub rows: Vec<SnapshotChangeRow>,
    pub carriers: Vec<CarrierRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fix_carriers: Vec<CarrierRow>,
    pub stats: TraceStats,
}

fn carried(state: &State) -> bool {
    matches!(
        state.presence,
        Presence::Carried | Presence::PartiallyReverted | Presence::Ambiguous
    )
}

impl Project {
    /// Read-only. The component's repository is the one bound to the pin in
    /// the anchor Snapshot; a pin of another repository reports no state.
    pub fn trace_change_in_snapshots(
        &self,
        q: SnapshotChangeQuery<'_>,
    ) -> io::Result<SnapshotChangeTrace> {
        if !(1..=4096).contains(&q.scan) {
            return Err(invalid("change trace needs a 1–4096 Snapshot scan window"));
        }
        let mut db = self.connection()?;
        let read = db.transaction().map_err(sql_error)?;
        let mut reader = SnapshotQueryReader::new(&read);
        let local = bindings(&read)?;
        let anchor = reader.select(q.from)?;
        let head = reader.row(anchor, 1024)?;
        let pin = component_pin(&head, reader.manifest(head.manifest)?, q.component)
            .ok_or_else(|| invalid("the anchor Snapshot does not pin that component"))?;
        let repo = bound_repository(&local, pin.component, pin.repository)?;
        let mut target = ChangeTracer::new(&repo, q.target, false, q.budget)?;
        let mut fix = q
            .fix
            .map(|fix| ChangeTracer::new(&repo, fix, false, q.budget))
            .transpose()?;
        let mut rows = Vec::new();
        let mut previews = std::collections::BTreeMap::new();
        let mut next = Some(anchor);
        let mut seen = std::collections::BTreeSet::new();
        let mut examined = 0;
        while let Some(id) = next.filter(|_| examined < q.scan) {
            if !seen.insert(id) {
                return Err(invalid(
                    "Project Snapshot page contains a first-parent cycle",
                ));
            }
            let current = reader.row(id, 1024)?;
            next = current.parents.first().copied();
            let pinned = component_pin(&current, reader.manifest(current.manifest)?, q.component)
                .filter(|p| p.component == pin.component && p.repository == pin.repository);
            let row = match pinned {
                Some(p) => {
                    if load_commit(&repo, p.commit)?.root != p.tree {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "native Commit Tree does not match the published component pin",
                        ));
                    }
                    let change = target.state(p.commit)?;
                    let fixed = fix.as_mut().map(|f| f.state(p.commit)).transpose()?;
                    let replay = if q.plan && crate::change_trace::needs_replay(&change) {
                        let preview = match previews.entry(p.commit) {
                            std::collections::btree_map::Entry::Occupied(found) => found.into_mut(),
                            std::collections::btree_map::Entry::Vacant(slot) => {
                                slot.insert(repo.preview_replay(target.target(), p.commit)?)
                            }
                        };
                        Some(preview.copy())
                    } else {
                        None
                    };
                    SnapshotChangeRow {
                        replay,
                        snapshot: id.to_string(),
                        commit: Some(p.commit.to_string()),
                        by_ancestry: change.by_ancestry(q.target),
                        exposed: carried(&change) && !fixed.as_ref().is_some_and(carried),
                        change: Some(change),
                        fix: fixed,
                    }
                }
                None => SnapshotChangeRow {
                    snapshot: id.to_string(),
                    commit: None,
                    change: None,
                    by_ancestry: false,
                    fix: None,
                    exposed: false,
                    replay: None,
                },
            };
            rows.push(row);
            examined += 1;
        }
        read.commit().map_err(sql_error)?;
        let mut stats = std::mem::take(&mut target.stats);
        let fix_carriers = match fix.as_mut() {
            Some(f) => {
                stats.signatures += f.stats.signatures;
                stats.prefiltered += f.stats.prefiltered;
                f.carriers()?
            }
            None => Vec::new(),
        };
        Ok(SnapshotChangeTrace {
            anchor: anchor.to_string(),
            component: pin.component,
            repository: pin.repository,
            target: q.target.to_string(),
            fix: q.fix.map(|f| f.to_string()),
            examined,
            next_anchor: next.map(|id| id.to_string()),
            rows,
            carriers: target.carriers()?,
            fix_carriers,
            stats,
        })
    }
}

pub const DEFAULT_SNAPSHOT_TRACE_BUDGET: usize = DEFAULT_TRACE_BUDGET;
