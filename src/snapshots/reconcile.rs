//! Three-way Project pin decisions. Native repository refs and worktrees are
//! never inputs to reconciliation; only verified, explicitly selected pins are.
use super::*;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileChoice {
    Unchanged,
    Agreed,
    RetainLocal,
    TakeIncoming,
    Conflict,
}

#[derive(Debug, Serialize)]
pub struct ReconcileComponent {
    pub component: String,
    pub repository: Uuid,
    pub base: String,
    pub local: String,
    pub incoming: String,
    pub choice: ReconcileChoice,
}

#[derive(Debug, Serialize)]
pub struct TrackingReconcile {
    pub tracking: String,
    pub reference: String,
    pub local: String,
    pub incoming: String,
    pub common_ancestor: String,
    pub comparison_base: String,
    pub conflicts: usize,
    pub incoming_changes: usize,
    pub components: Vec<ReconcileComponent>,
}

pub(super) struct ReconcilePlan {
    pub(super) receipt: TrackingReconcile,
    pub(super) source: TrackingSource,
    pub(super) manifest: ObjectId,
    pub(super) revisions: BTreeMap<String, Revision>,
}

impl Project {
    pub fn plan_tracking_reconcile(
        &self,
        tracking: &BranchName,
        reference: &BranchName,
        expected_local: ObjectId,
        expected_incoming: ObjectId,
    ) -> io::Result<TrackingReconcile> {
        Ok(plan(self, tracking, reference, expected_local, expected_incoming)?.receipt)
    }
}

pub(super) fn plan(
    project: &Project,
    name: &BranchName,
    reference: &BranchName,
    expected_local: ObjectId,
    expected_incoming: ObjectId,
) -> io::Result<ReconcilePlan> {
    let mut db = project.connection()?;
    let tx = db.transaction().map_err(sql_error)?;
    if read_ref(&tx, reference)? != Some(expected_local) {
        return Err(stale(
            "published Project ref differs from its exact expectation",
        ));
    }
    let tracking = tracking::read_tracking(&tx, name)?
        .ok_or_else(|| missing("Project tracking name has no fetched Snapshot"))?;
    if tracking.head != expected_incoming {
        return Err(stale("tracked Snapshot differs from its exact expectation"));
    }
    let manifest = load_current(&tx)?;
    let mut reader = SnapshotQueryReader::new(&tx);
    let mut budget = VisitBudget::default();
    let mut incoming = BTreeMap::new();
    let mut current = Some(expected_incoming);
    while let Some(id) = current {
        if incoming.contains_key(&id) {
            return Err(invalid("tracked reconciliation ancestry contains a cycle"));
        }
        let row = budget.read(&mut reader, id)?;
        current = row.parents.first().copied();
        incoming.insert(id, (incoming.len(), row));
    }
    let upstream = &incoming.get(&expected_incoming).expect("head loaded").1;
    let local = if let Some((_, row)) = incoming.get(&expected_local) {
        row.clone()
    } else {
        budget.read(&mut reader, expected_local)?
    };
    if local.manifest != manifest.id || upstream.manifest != manifest.id {
        return Err(stale(
            "local, tracked, and active Project layouts differ; reconcile the layout explicitly first",
        ));
    }

    let mut prior = None;
    let mut path = BTreeSet::new();
    let mut row = local.clone();
    let mut receipts = if has_receipts(&tx)? {
        Some(
            tx.prepare_cached(
                "SELECT r.incoming FROM snapshot_tracking_reconciliations r
             JOIN snapshot_intents i ON i.operation=r.operation
             WHERE r.result=?1 AND r.remote=?2 AND r.branch=?3 AND i.id=r.result AND i.phase=2",
            )
            .map_err(sql_error)?,
        )
    } else {
        None
    };
    let remote = tracking.source.remote.to_string();
    let common = loop {
        if incoming.contains_key(&row.id) {
            break row.id;
        }
        if !path.insert(row.id) {
            return Err(invalid("local reconciliation ancestry contains a cycle"));
        }
        if prior.is_none() {
            if let Some(receipts) = receipts.as_mut() {
                let mut previous = receipts
                    .query(params![
                        &row.id.0[..],
                        &remote,
                        tracking.source.branch.as_str()
                    ])
                    .map_err(sql_error)?;
                while let Some(candidate) = previous.next().map_err(sql_error)? {
                    let id = oid(candidate.get(0).map_err(sql_error)?)?;
                    if let Some((position, _)) = incoming.get(&id) {
                        if prior.is_none_or(|(earlier, _)| *position < earlier) {
                            prior = Some((*position, id));
                        }
                    }
                }
            }
        }
        let parent = row.parents.first().copied().ok_or_else(|| {
            missing("local and tracked histories have no common Project Snapshot")
        })?;
        if incoming.contains_key(&parent) {
            break parent;
        }
        row = budget.read(&mut reader, parent)?;
    };
    let comparison = prior
        .filter(|(position, _)| *position < incoming[&common].0)
        .map_or(common, |(_, id)| id);
    let base = &incoming[&comparison].1;
    if base.manifest != manifest.id {
        return Err(stale(
            "reconciliation base uses a different Project layout; choose explicit local pins first",
        ));
    }
    // A verified Snapshot with the same manifest always has the same sorted
    // component/repository pin keys. Compare the full Pin, not its tree alone.
    let mut components = Vec::with_capacity(manifest.manifest.components.len());
    let mut revisions = BTreeMap::new();
    let mut conflicts = 0;
    let mut incoming_changes = 0;
    for (((component, ancestor), ours), theirs) in manifest
        .manifest
        .components
        .iter()
        .zip(&base.pins)
        .zip(&local.pins)
        .zip(&upstream.pins)
    {
        let choice = if ours == theirs {
            if ours == ancestor {
                ReconcileChoice::Unchanged
            } else {
                ReconcileChoice::Agreed
            }
        } else if theirs == ancestor {
            ReconcileChoice::RetainLocal
        } else if ours == ancestor {
            incoming_changes += 1;
            ReconcileChoice::TakeIncoming
        } else {
            conflicts += 1;
            ReconcileChoice::Conflict
        };
        if choice != ReconcileChoice::Conflict {
            let chosen = if choice == ReconcileChoice::TakeIncoming {
                theirs
            } else {
                ours
            };
            revisions.insert(component.name.clone(), Revision::Commit(chosen.commit));
        }
        components.push(ReconcileComponent {
            component: component.name.clone(),
            repository: component.repository,
            base: ancestor.commit.to_string(),
            local: ours.commit.to_string(),
            incoming: theirs.commit.to_string(),
            choice,
        });
    }
    Ok(ReconcilePlan {
        receipt: TrackingReconcile {
            tracking: name.as_str().into(),
            reference: reference.as_str().into(),
            local: local.id.to_string(),
            incoming: upstream.id.to_string(),
            common_ancestor: common.to_string(),
            comparison_base: comparison.to_string(),
            conflicts,
            incoming_changes,
            components,
        },
        source: tracking.source,
        manifest: manifest.id,
        revisions,
    })
}

#[derive(Default)]
struct VisitBudget {
    snapshots: usize,
    pins: usize,
}

impl VisitBudget {
    fn read(&mut self, reader: &mut SnapshotQueryReader<'_>, id: ObjectId) -> io::Result<Snapshot> {
        if self.snapshots == 4096 {
            return Err(invalid(
                "Project reconciliation exceeds its Snapshot budget",
            ));
        }
        let row = reader.row(id, 65_536 - self.pins)?;
        self.snapshots += 1;
        self.pins += row.pins.len();
        Ok(row)
    }
}

fn has_receipts(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
        WHERE name='snapshot_tracking_reconciliations' AND type='table')",
        [],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(super) fn record(
    db: &Connection,
    operation: Uuid,
    snapshot: ObjectId,
    source: &TrackingSource,
    incoming: ObjectId,
) -> io::Result<()> {
    if !has_receipts(db)? {
        db.execute_batch(
            "CREATE TABLE snapshot_tracking_reconciliations(
                operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
                result BLOB NOT NULL CHECK(length(result)=32),
                remote TEXT NOT NULL, branch TEXT NOT NULL,
                incoming BLOB NOT NULL REFERENCES snapshots(id)
            ) WITHOUT ROWID, STRICT;
            CREATE INDEX snapshot_tracking_reconciliations_by_result
                ON snapshot_tracking_reconciliations(result,remote,branch);",
        )
        .map_err(sql_error)?;
    }
    db.execute(
        "INSERT INTO snapshot_tracking_reconciliations(operation,result,remote,branch,incoming)
        VALUES(?1,?2,?3,?4,?5)",
        params![
            operation.to_string(),
            &snapshot.0[..],
            source.remote.to_string(),
            source.branch.as_str(),
            &incoming.0[..]
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}
