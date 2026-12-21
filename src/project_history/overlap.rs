//! Pending Change Sets already landed in a Snapshot or proposed twice.
use super::{
    invalid,
    pending_exposure::{Effective, draft_pins, select_ids},
};
use crate::{
    change_sets::{self, SetPhase},
    project::{METADATA, Project, bindings},
    repository::{database_read_only, sql_error},
    snapshots::read_intent,
};
use serde::Serialize;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

/// How each pending Change Set's own Commits relate to a target Snapshot
/// and to each other, by exact patch identity.
#[derive(Debug, Serialize)]
pub struct ChangeSetOverlap {
    pub project: Uuid,
    pub against: String,
    pub scanned: usize,
    pub sets: Vec<SetOverlap>,
    /// Exact same change proposed by more than one pending Change Set.
    pub duplicates: Vec<DuplicateChange>,
}

#[derive(Debug, Serialize)]
pub struct SetOverlap {
    pub id: Uuid,
    pub name: String,
    pub phase: SetPhase,
    pub components: Vec<SetComponentOverlap>,
    /// Every Commit of this Set is already in the target by an exact copy.
    pub fully_landed: bool,
}

#[derive(Debug, Serialize)]
pub struct SetComponentOverlap {
    pub component: Uuid,
    pub repository: Uuid,
    pub proposed: String,
    pub against: String,
    pub source: &'static str,
    pub report: crate::backport_status::BackportReport,
}

#[derive(Debug, Serialize)]
pub struct DuplicateChange {
    pub identity: String,
    pub members: Vec<DuplicateMember>,
}

#[derive(Debug, Serialize)]
pub struct DuplicateMember {
    pub change_set: String,
    pub component: Uuid,
    pub commit: String,
    pub subject: String,
}

impl Project {
    /// Read-only queue hygiene: for each pending Change Set, classify the
    /// Commits its pins add relative to the `against` Snapshot (copied,
    /// contained, reverted, partial or missing there) and list exact same
    /// changes proposed by several Sets. Nothing is prepared or published.
    pub fn change_set_overlap(
        &self,
        against: &crate::snapshots::SnapshotSelector,
        scan: usize,
        budget: usize,
    ) -> io::Result<ChangeSetOverlap> {
        if !(1..=256).contains(&scan) {
            return Err(invalid(
                "Change Set overlap scans 1–256 pending Change Sets",
            ));
        }
        let mut c = database_read_only(&self.info().root.join(METADATA))?;
        let tx = c.transaction().map_err(sql_error)?;
        let project = self.info().id;
        let mut reader = crate::snapshots::SnapshotQueryReader::new(&tx);
        let target_id = reader.select(against)?;
        let target = reader.row(target_id, 65_536)?;
        let mut out = ChangeSetOverlap {
            project,
            against: target_id.to_string(),
            scanned: 0,
            sets: Vec::new(),
            duplicates: Vec::new(),
        };
        let schema: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(sql_error)?;
        if schema < 3 {
            return Ok(out);
        }
        let ids = select_ids(
            &tx,
            "SELECT id FROM change_sets WHERE phase IN (1,2) ORDER BY sequence DESC LIMIT ?1",
            [scan],
        )?;
        let local = bindings(&tx)?;
        let mut repos: BTreeMap<(Uuid, Uuid), crate::repository::Repository> = BTreeMap::new();
        let mut by_identity: BTreeMap<String, Vec<DuplicateMember>> = BTreeMap::new();
        for id in &ids {
            let set = change_sets::read(&tx, project, id)?;
            let pins = match set.operation {
                Some(operation) => read_intent(&tx, operation)?
                    .ok_or_else(|| {
                        invalid("prepared Change Set is missing its exact Snapshot intent")
                    })?
                    .snapshot
                    .pins
                    .into_iter()
                    .map(|pin| Effective {
                        pin,
                        source: "prepared",
                        stored_tree: true,
                    })
                    .collect(),
                None => draft_pins(&tx, project, &set)?,
            };
            let mut components = Vec::new();
            let mut landed = true;
            let mut any = false;
            for effective in pins {
                let pin = effective.pin;
                let Some(theirs) = target
                    .pins
                    .iter()
                    .find(|p| p.component == pin.component && p.repository == pin.repository)
                else {
                    continue;
                };
                if theirs.commit == pin.commit {
                    continue;
                }
                let key = (pin.component, pin.repository);
                if let std::collections::btree_map::Entry::Vacant(slot) = repos.entry(key) {
                    slot.insert(crate::snapshots::bound_repository(
                        &local,
                        pin.component,
                        pin.repository,
                    )?);
                }
                let repo = &repos[&key];
                if effective.stored_tree
                    && crate::history::load_commit(repo, pin.commit)?.root != pin.tree
                {
                    return Err(invalid(
                        "pending Snapshot pin differs from its verified native Commit",
                    ));
                }
                let report = repo.backport_status(pin.commit, theirs.commit, budget, false)?;
                for row in &report.rows {
                    any = true;
                    landed &= matches!(
                        row.status,
                        crate::backport_status::BackportStatus::Copied
                            | crate::backport_status::BackportStatus::Contained
                    );
                    by_identity
                        .entry(row.identity.clone())
                        .or_default()
                        .push(DuplicateMember {
                            change_set: set.name.clone(),
                            component: pin.component,
                            commit: row.commit.clone(),
                            subject: row.subject.clone(),
                        });
                }
                components.push(SetComponentOverlap {
                    component: pin.component,
                    repository: pin.repository,
                    proposed: pin.commit.to_string(),
                    against: theirs.commit.to_string(),
                    source: effective.source,
                    report,
                });
            }
            out.scanned += 1;
            out.sets.push(SetOverlap {
                id: set.id,
                name: set.name,
                phase: set.phase,
                components,
                fully_landed: any && landed,
            });
        }
        for (identity, members) in by_identity {
            let sets: std::collections::BTreeSet<_> =
                members.iter().map(|m| m.change_set.clone()).collect();
            if sets.len() > 1 {
                out.duplicates.push(DuplicateChange { identity, members });
            }
        }
        Ok(out)
    }
}
