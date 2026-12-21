//! Connect one exact independent Commit to published Project refs, recorded
//! Run evidence, unpublished Change Sets and locally observed rollouts.
use super::{
    ChangeSetExposurePage, ChangeSetExposureQuery, RolloutPinMatch, RolloutPinPage,
    RolloutPinQuery, SnapshotEvidence, invalid,
    native_pins::{PinAncestry, component_pin},
};
use crate::{
    change_trace::{ChangeTracer, DEFAULT_TRACE_BUDGET, State},
    deployment::SupervisorPresence,
    object::ObjectId,
    project::{Project, bindings},
    refs::BranchName,
    repository::sql_error,
    snapshots::{SnapshotQueryReader, SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

pub struct DeliveryQuery<'a> {
    pub component: &'a str,
    pub commit: ObjectId,
    /// Stable component identity is resolved from this exact published Snapshot.
    pub anchor: &'a SnapshotSelector,
    pub references: &'a [BranchName],
    pub carries: bool,
    pub retained: bool,
    pub pending_before: Option<Uuid>,
    pub rollout_after: Option<Uuid>,
    pub scan: usize,
    pub limit: usize,
}

#[derive(Debug, Serialize)]
pub struct DeliveryReport {
    pub project: Uuid,
    pub anchor: String,
    pub component: Uuid,
    pub repository: Uuid,
    pub commit: String,
    pub considers_exact_copies_and_reverts: bool,
    pub published_refs: Vec<DeliveryRef>,
    pub exact_snapshot_evidence: Vec<SnapshotEvidence>,
    pub pending: ChangeSetExposurePage,
    pub rollouts: RolloutPinPage,
    pub observed_rollouts: Vec<DeliveryObservation>,
    pub http_health_checked: bool,
}

#[derive(Debug, Serialize)]
pub struct DeliveryRef {
    pub reference: String,
    pub snapshot: String,
    pub pinned_commit: Option<String>,
    pub relation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<State>,
}

#[derive(Debug, Serialize)]
pub struct DeliveryObservation {
    pub rollout: String,
    pub desired: Option<Uuid>,
    pub recorded_serving: Option<Uuid>,
    pub presence: SupervisorPresence,
    pub matching_recorded_serving: bool,
}

struct PublishedEvidence {
    anchor: ObjectId,
    owner: crate::snapshot_identity::Pin,
    rows: Vec<DeliveryRef>,
    evidence: Vec<SnapshotEvidence>,
}

impl Project {
    pub fn delivery_evidence(&self, q: &DeliveryQuery<'_>) -> io::Result<DeliveryReport> {
        if !(1..=4096).contains(&q.scan)
            || !(1..=256).contains(&q.limit)
            || q.limit > q.scan
            || q.references.is_empty()
            || q.references.len() > q.limit
        {
            return Err(invalid(
                "delivery needs references and 1 <= ref count <= limit <= scan; limit is at most 256 and scan at most 4096",
            ));
        }
        if matches!(q.anchor, SnapshotSelector::Tracking(_)) {
            return Err(invalid(
                "delivery anchor must be an exact published Snapshot",
            ));
        }
        let PublishedEvidence {
            anchor,
            owner,
            rows: published_refs,
            evidence,
        } = self.delivery_refs(q)?;
        let mut pending = self.change_set_exposure(ChangeSetExposureQuery {
            repository: owner.repository,
            target: q.commit,
            fix: None,
            before: q.pending_before,
            scan: q.scan,
            limit: q.limit,
            equivalent: q.carries,
        })?;
        pending.matches.retain_mut(|row| {
            row.pins.retain(|pin| pin.component == owner.component);
            !row.pins.is_empty()
        });
        let rollout_query = RolloutPinQuery {
            repository: owner.repository,
            commit: q.commit,
            after: q.rollout_after,
            scan: q.scan,
            limit: q.limit,
            retained: q.retained,
        };
        let mut rollouts = if q.carries {
            self.rollout_carries_change_evidence(&rollout_query)?
        } else {
            self.rollout_contains_commit_evidence(&rollout_query)?
        };
        rollouts.matches.retain_mut(|row| {
            row.components
                .retain(|component| *component == owner.component);
            !row.components.is_empty()
        });
        let observed_rollouts = self.delivery_observations(&rollouts.matches)?;
        Ok(DeliveryReport {
            project: self.info().id,
            anchor: anchor.to_string(),
            component: owner.component,
            repository: owner.repository,
            commit: q.commit.to_string(),
            considers_exact_copies_and_reverts: q.carries,
            published_refs,
            exact_snapshot_evidence: evidence,
            pending,
            rollouts,
            observed_rollouts,
            http_health_checked: false,
        })
    }

    fn delivery_refs(&self, q: &DeliveryQuery<'_>) -> io::Result<PublishedEvidence> {
        let (anchor, owner, rows, selected) = {
            let mut db = self.connection_read_only()?;
            let read = db.transaction().map_err(sql_error)?;
            let mut catalog = SnapshotQueryReader::new(&read);
            let local = bindings(&read)?;
            let anchor = catalog.select(q.anchor)?;
            let head = catalog.row(anchor, 1024)?;
            let owner = component_pin(&head, catalog.manifest(head.manifest)?, q.component)
                .ok_or_else(|| invalid("delivery anchor does not pin the requested component"))?;
            let mut graph = PinAncestry::new(&local);
            graph.verify_bound_targets(owner.repository, q.commit, None)?;
            let native = q
                .carries
                .then(|| bound_repository(&local, owner.component, owner.repository))
                .transpose()?;
            let mut tracer = native
                .as_ref()
                .map(|repo| ChangeTracer::new(repo, q.commit, false, DEFAULT_TRACE_BUDGET))
                .transpose()?;
            let mut graph_budget = crate::verify::graph_budget(None)?;
            let mut rows = Vec::new();
            let mut selected = BTreeSet::new();
            let distinct: BTreeMap<_, _> = q
                .references
                .iter()
                .map(|reference| (reference.as_str(), reference))
                .collect();
            for (name, reference) in distinct {
                let id = catalog.select(&SnapshotSelector::Ref(reference.clone()))?;
                let snap = catalog.row(id, 1024)?;
                let pin = snap
                    .pins
                    .iter()
                    .find(|candidate| candidate.component == owner.component);
                let (relation, change) = match pin {
                    None => ("component_not_pinned", None),
                    Some(pin) if pin.repository != owner.repository => ("owner_changed", None),
                    Some(pin) => {
                        let (included, used) = graph.contains(*pin, q.commit, graph_budget)?;
                        graph_budget -= used;
                        let state = tracer
                            .as_mut()
                            .map(|trace| trace.state(pin.commit))
                            .transpose()?;
                        let relevant = state.as_ref().map_or(included, |value| {
                            matches!(
                                value.presence,
                                crate::change_trace::Presence::Carried
                                    | crate::change_trace::Presence::PartiallyReverted
                                    | crate::change_trace::Presence::Ambiguous
                            )
                        });
                        if relevant {
                            selected.insert(id);
                        }
                        (
                            if included {
                                "contains_commit"
                            } else {
                                "does_not_contain_commit"
                            },
                            state,
                        )
                    }
                };
                rows.push(DeliveryRef {
                    reference: name.to_owned(),
                    snapshot: id.to_string(),
                    pinned_commit: pin.map(|pin| pin.commit.to_string()),
                    relation,
                    change,
                });
            }
            (anchor, owner, rows, selected)
        };
        // Bound aggregate output even when many refs share short histories.
        let per_snapshot = q.limit / selected.len().max(1);
        let evidence = selected
            .into_iter()
            .map(|id| self.snapshot_evidence(&SnapshotSelector::Id(id), per_snapshot, q.retained))
            .collect::<io::Result<_>>()?;
        Ok(PublishedEvidence {
            anchor,
            owner,
            rows,
            evidence,
        })
    }

    fn delivery_observations(
        &self,
        generations: &[RolloutPinMatch],
    ) -> io::Result<Vec<DeliveryObservation>> {
        let mut by_rollout = BTreeMap::<String, Vec<Uuid>>::new();
        for row in generations
            .iter()
            .filter(|row| row.generation.recorded_serving || row.generation.desired)
        {
            by_rollout
                .entry(row.generation.rollout.clone())
                .or_default()
                .push(row.generation.id);
        }
        by_rollout
            .into_iter()
            .map(|(rollout, matches)| {
                let (current, presence) = self.observe_rollout(&rollout)?;
                Ok(DeliveryObservation {
                    rollout,
                    desired: current.desired,
                    recorded_serving: current.serving,
                    presence,
                    matching_recorded_serving: current
                        .serving
                        .is_some_and(|id| matches.contains(&id)),
                })
            })
            .collect()
    }
}
