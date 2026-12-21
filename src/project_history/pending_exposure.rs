//! Exact ancestry in draft selections and prepared Project Change Sets.
use super::{
    invalid,
    native_pins::{PinAncestry, bound_component},
};
use crate::{
    change_sets::{self, ChangeSet, SetPhase},
    change_trace::{ChangeTracer, DEFAULT_TRACE_BUDGET, Presence, State},
    object::ObjectId,
    project::{METADATA, Project, bindings},
    repository::{database_read_only, sql_error},
    snapshot_identity::Pin,
    snapshots::{SnapshotPhase, read_intent, read_snapshot},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct ChangeSetExposureQuery {
    pub repository: Uuid,
    pub target: ObjectId,
    pub fix: Option<ObjectId>,
    pub before: Option<Uuid>,
    pub scan: usize,
    pub limit: usize,
    /// Also count exact copies (cherry-picks, squashes) of the target and fix
    /// under other Commit IDs, and report reverts, via patch identity.
    pub equivalent: bool,
}

#[derive(Debug, Serialize)]
pub struct ChangeSetExposurePage {
    pub project: Uuid,
    pub repository: Uuid,
    pub target: String,
    pub fix: Option<String>,
    pub scanned: usize,
    pub next_before: Option<Uuid>,
    pub matches: Vec<ExposedChangeSet>,
}

#[derive(Debug, Serialize)]
pub struct ExposedChangeSet {
    pub id: Uuid,
    pub name: String,
    pub phase: SetPhase,
    pub base: String,
    pub prepared_snapshot: Option<String>,
    pub pins: Vec<ExposedPin>,
}

#[derive(Debug, Serialize)]
pub struct ExposedPin {
    pub component: Uuid,
    pub commit: String,
    pub tree: String,
    pub source: &'static str,
    pub contains_named_fix: Option<bool>,
    /// Patch-identity presence of the target (only with `equivalent`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_presence: Option<State>,
}

impl Project {
    /// No Change Set, reference or runtime writes. An exact prepared
    /// Snapshot supersedes draft selections; inherited pins are considered.
    pub fn change_set_exposure(
        &self,
        q: ChangeSetExposureQuery,
    ) -> io::Result<ChangeSetExposurePage> {
        self.change_set_exposure_for_component(q, None)
    }

    pub(super) fn change_set_exposure_for_component(
        &self,
        q: ChangeSetExposureQuery,
        component: Option<Uuid>,
    ) -> io::Result<ChangeSetExposurePage> {
        if q.repository.is_nil()
            || !(1..=4096).contains(&q.scan)
            || !(1..=q.scan).contains(&q.limit)
        {
            return Err(invalid(
                "exposure requires a repository and 1 <= limit <= scan <= 4096",
            ));
        }
        let mut c = database_read_only(&self.info().root.join(METADATA))?;
        let tx = c.transaction().map_err(sql_error)?;
        let project = self.info().id;
        let mut page = ChangeSetExposurePage {
            project,
            repository: q.repository,
            target: q.target.to_string(),
            fix: q.fix.map(|id| id.to_string()),
            scanned: 0,
            next_before: None,
            matches: Vec::new(),
        };
        let schema: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(sql_error)?;
        if schema < 3 {
            if q.before.is_some() {
                return Err(invalid("Change Set exposure cursor is not in this Project"));
            }
            return Ok(page);
        }
        let cursor = q
            .before
            .map(|before| -> io::Result<i64> {
                tx.query_row(
                    "SELECT sequence FROM change_sets WHERE id=?1",
                    [before.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| invalid("Change Set exposure cursor is not in this Project"))
            })
            .transpose()?;
        let ids: Vec<String> = match cursor {
            Some(cursor) => select_ids(
                &tx,
                "SELECT id FROM change_sets WHERE phase IN (1,2) AND sequence < ?1 ORDER BY sequence DESC LIMIT ?2",
                params![cursor, q.scan + 1],
            )?,
            None => select_ids(
                &tx,
                "SELECT id FROM change_sets WHERE phase IN (1,2) ORDER BY sequence DESC LIMIT ?1",
                [q.scan + 1],
            )?,
        };
        let local = bindings(&tx)?;
        let mut graph = PinAncestry::new(&local);
        graph.verify_bound_targets(component, q.repository, q.target, q.fix)?;
        let mut budget = 1_000_000usize;
        let traced = if q.equivalent {
            let component = bound_component(&local, component, q.repository)?;
            Some(crate::snapshots::bound_repository(
                &local,
                component,
                q.repository,
            )?)
        } else {
            None
        };
        let mut tracers = traced
            .as_ref()
            .map(|repo| -> io::Result<_> {
                Ok((
                    ChangeTracer::new(repo, q.target, false, DEFAULT_TRACE_BUDGET)?,
                    q.fix
                        .map(|fix| ChangeTracer::new(repo, fix, false, DEFAULT_TRACE_BUDGET))
                        .transpose()?,
                ))
            })
            .transpose()?;
        for id in ids.iter().take(q.scan) {
            let set = change_sets::read(&tx, project, id)?;
            let (prepared_snapshot, pins) = if let Some(operation) = set.operation {
                let intent = read_intent(&tx, operation)?.ok_or_else(|| {
                    invalid("prepared Change Set is missing its exact Snapshot intent")
                })?;
                if !matches!(set.phase, SetPhase::Prepared)
                    || intent.phase != SnapshotPhase::Prepared
                    || intent.snapshot.project != project
                {
                    return Err(invalid("prepared Change Set and Snapshot intent disagree"));
                }
                (
                    Some(intent.snapshot.id.to_string()),
                    intent
                        .snapshot
                        .pins
                        .into_iter()
                        .map(|pin| Effective {
                            pin,
                            source: "prepared",
                            stored_tree: true,
                        })
                        .collect(),
                )
            } else {
                if set.phase != SetPhase::Draft {
                    return Err(invalid("pending Change Set has invalid phase"));
                }
                (None, draft_pins(&tx, project, &set)?)
            };
            let mut exposed = Vec::new();
            for effective in pins.into_iter().filter(|candidate| {
                candidate.pin.repository == q.repository
                    && component.is_none_or(|c| c == candidate.pin.component)
            }) {
                let pin = effective.pin;
                let (verified, relevant, work) = graph.contains_commit(
                    pin.component,
                    pin.repository,
                    pin.commit,
                    q.target,
                    budget,
                )?;
                if effective.stored_tree && verified.tree != pin.tree {
                    return Err(invalid(
                        "pending Snapshot pin differs from its verified native Commit",
                    ));
                }
                budget -= work;
                let (presence, fix_presence) = match tracers.as_mut() {
                    Some((target, fix)) => (
                        Some(target.state(pin.commit)?),
                        fix.as_mut().map(|fix| fix.state(pin.commit)).transpose()?,
                    ),
                    None => (None, None),
                };
                let carried = |state: &Option<State>| {
                    state.is_some_and(|s| {
                        matches!(
                            s.presence,
                            Presence::Carried | Presence::PartiallyReverted | Presence::Ambiguous
                        )
                    })
                };
                if !relevant && !carried(&presence) {
                    continue;
                }
                let contains_named_fix = q
                    .fix
                    .map(|fix| {
                        let (answer, work) = graph.contains(verified, fix, budget)?;
                        budget -= work;
                        Ok::<_, io::Error>(answer || carried(&fix_presence))
                    })
                    .transpose()?;
                exposed.push(ExposedPin {
                    component: pin.component,
                    commit: pin.commit.to_string(),
                    tree: verified.tree.to_string(),
                    source: effective.source,
                    contains_named_fix,
                    presence,
                    fix_presence,
                });
            }
            page.scanned += 1;
            if !exposed.is_empty() {
                page.matches.push(ExposedChangeSet {
                    id: set.id,
                    name: set.name,
                    phase: set.phase,
                    base: set.base.to_string(),
                    prepared_snapshot,
                    pins: exposed,
                });
            }
            if page.scanned < ids.len() {
                page.next_before = Some(set.id);
            } else {
                page.next_before = None;
            }
            if page.matches.len() == q.limit {
                break;
            }
        }
        Ok(page)
    }
}

pub(super) fn select_ids(
    tx: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> io::Result<Vec<String>> {
    let mut query = tx.prepare(sql).map_err(sql_error)?;
    query
        .query_map(args, |row| row.get(0))
        .map_err(sql_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql_error)
}

pub(super) struct Effective {
    pub(super) pin: Pin,
    pub(super) source: &'static str,
    pub(super) stored_tree: bool,
}

pub(super) fn draft_pins(
    tx: &Connection,
    project: Uuid,
    set: &ChangeSet,
) -> io::Result<Vec<Effective>> {
    let base =
        read_snapshot(tx, set.base)?.ok_or_else(|| invalid("draft Change Set base is absent"))?;
    if base.project != project {
        return Err(invalid("draft Change Set base has another owner"));
    }
    let mut selections: BTreeMap<_, _> = set
        .members
        .iter()
        .map(|member| (member.component, member))
        .collect();
    let mut pins = Vec::with_capacity(base.pins.len());
    for mut pin in base.pins {
        let source = if let Some(change) = selections.remove(&pin.component) {
            if pin.repository != change.repository || pin.commit != change.old_commit {
                return Err(invalid(
                    "draft Change Set selection differs from its base binding",
                ));
            }
            pin.commit = change.proposed_commit;
            "draft_selection"
        } else {
            "draft_inherited"
        };
        pins.push(Effective {
            pin,
            source,
            stored_tree: source == "draft_inherited",
        });
    }
    if !selections.is_empty() {
        return Err(invalid("draft Change Set has a selection outside its base"));
    }
    Ok(pins)
}
