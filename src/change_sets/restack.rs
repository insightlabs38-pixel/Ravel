//! Coordinate exact detached replays without advancing member or Project refs.
use super::{ChangeSet, Member, SetPhase, invalid, missing, read, stale};
use crate::{
    format::Identity,
    history::load_commit,
    merge::{CherryPickPlan, ConflictKind, MergePlan},
    object::ObjectId,
    project::Project,
    refs::BranchName,
    replay::{Choice, ReplayChoices},
    repository::{Repository, sql_error},
    selector::Revision,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotIntent, SnapshotSelector, bound_repository},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};
use uuid::Uuid;

const MAX_MEMBERS: usize = 64;
const MAX_PATHS: usize = 250_000;
const MAX_SYNTHESIS: usize = 32 << 20;
const MAX_PATH_BYTES: usize = 32 << 20;
const MAX_RECEIPT: usize = 1 << 20;

#[derive(Debug, Serialize)]
pub struct RestackPlan {
    pub source_set: Uuid,
    pub source_selection: String,
    pub from: String,
    pub onto: String,
    pub manifest: String,
    pub members: Vec<RestackPlanMember>,
    /// Selected members whose transitive `requires` compose differently in
    /// the restacked candidate than in the original one. A textually clean
    /// or reused member still needs revalidation against these.
    pub dependency_drift: Vec<RestackDependencyDrift>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyDriftKind {
    Added,
    Removed,
    Changed,
    Replayed,
}

#[derive(Debug, Serialize)]
pub struct RestackDependencyDrift {
    pub component: String,
    pub requires: String,
    pub kind: DependencyDriftKind,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RestackPlanMember {
    pub component: String,
    pub mount: String,
    pub revision: String,
    pub original_base: String,
    pub target_base: String,
    pub unchanged_base: bool,
    pub no_unapplied_changes: bool,
    pub changed_paths: usize,
    pub conflicts: Vec<RestackConflict>,
}

#[derive(Debug, Serialize)]
pub struct RestackConflict {
    pub path: String,
    pub composed_path: String,
    pub kind: ConflictKind,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RestackReceipt {
    pub project: Uuid,
    pub source_set: Uuid,
    pub source_selection: String,
    pub from: String,
    pub onto: String,
    pub manifest: String,
    pub members: Vec<RestackAppliedMember>,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RestackAppliedMember {
    pub component: Uuid,
    pub repository: Uuid,
    pub revision: String,
    pub target_base: String,
    pub candidate: String,
    pub choices: Vec<(String, String)>,
}

pub struct PreparedRestack {
    pub intent: SnapshotIntent,
    pub receipt: RestackReceipt,
}

struct PreparedInputs {
    from: ChangeSet,
    onto: Snapshot,
    members: Vec<ReplayMember>,
    plan: RestackPlan,
}
struct ReplayMember {
    member: Member,
    name: String,
    repo: Repository,
    target: ObjectId,
    input: Option<CherryPickPlan>,
}
struct ResolvedMember {
    member: Member,
    name: String,
    repo: Repository,
    target: ObjectId,
    plan: Option<MergePlan>,
    choices: Vec<(String, String)>,
}
type Choices = BTreeMap<String, ReplayChoices>;

impl Project {
    pub fn plan_change_set_restack(
        &self,
        source: &str,
        onto: &SnapshotSelector,
    ) -> io::Result<RestackPlan> {
        Ok(self.collect_restack(source, onto)?.plan)
    }

    pub fn prepare_change_set_restack(
        &self,
        source: &str,
        reference: &BranchName,
        expected: ObjectId,
        mut choices: Choices,
        committer: Identity,
    ) -> io::Result<PreparedRestack> {
        if committer.name.is_empty() || committer.email.is_empty() {
            return Err(invalid(
                "Change Set restack requires a committer name and email",
            ));
        }
        if self.snapshot_ref(reference)? != Some(expected) {
            return Err(stale("Project ref changed before restack"));
        }
        let PreparedInputs {
            from,
            onto,
            members,
            ..
        } = self.collect_restack(source, &SnapshotSelector::Id(expected))?;
        let mut validated = Vec::with_capacity(members.len());
        for ReplayMember {
            member,
            name,
            repo,
            target,
            input,
        } in members
        {
            let picks = choices.remove(&name).unwrap_or_default();
            let resolution = match input {
                Some(input) => {
                    let (plan, empty) =
                        repo.resolve_replay_choices(input, &picks)
                            .map_err(|error| {
                                io::Error::new(error.kind(), format!("component {name}: {error}"))
                            })?;
                    if empty {
                        return Err(invalid("restacked member contributes no unapplied change"));
                    }
                    Some(plan)
                }
                None => {
                    if !picks.is_empty() {
                        return Err(invalid(
                            "unchanged-base members cannot take conflict choices",
                        ));
                    }
                    None
                }
            };
            let picks = picks
                .into_iter()
                .map(|(path, side)| {
                    let side = match side {
                        Choice::Ours => "ours",
                        Choice::Theirs => "theirs",
                        Choice::Base => "base",
                    };
                    (path.as_str().to_owned(), side.to_owned())
                })
                .collect();
            validated.push(ResolvedMember {
                member,
                name,
                repo,
                target,
                plan: resolution,
                choices: picks,
            });
        }
        if !choices.is_empty() {
            return Err(invalid("choice names a component outside the Change Set"));
        }
        // No named local Change or ref is published here. If a later input
        // vanishes, these verified detached candidates are harmless.
        let mut overrides = BTreeMap::new();
        let mut receipts = Vec::with_capacity(validated.len());
        for ResolvedMember {
            member,
            name,
            repo,
            target,
            plan,
            choices,
        } in validated
        {
            let candidate = if let Some(plan) = plan {
                let mut original = load_commit(&repo, member.proposed_commit)?;
                original.message = format!(
                    "Restack Project Change revision {} onto {}",
                    member.revision, target
                )
                .into_bytes();
                let candidate = repo.build_replayed_commit(&plan, original, committer.clone())?;
                repo.verify_commit_closure(candidate)?;
                candidate
            } else {
                member.proposed_commit
            };
            overrides.insert(name, Revision::Commit(candidate));
            receipts.push(RestackAppliedMember {
                component: member.component,
                repository: member.repository,
                revision: member.revision.to_string(),
                target_base: target.to_string(),
                candidate: candidate.to_string(),
                choices,
            });
            #[cfg(test)]
            if receipts.len() == 1 && std::env::var_os("RAVEL_TEST_RESTACK_PROJECT").is_some() {
                std::process::exit(98);
            }
        }
        let receipt = RestackReceipt {
            project: self.info().id,
            source_set: from.id,
            source_selection: from.selection.to_string(),
            from: from.base.to_string(),
            onto: onto.id.to_string(),
            manifest: onto.manifest.to_string(),
            members: receipts,
        };
        let intent = self.prepare_restacked_snapshot(reference, expected, &overrides, &receipt)?;
        Ok(PreparedRestack { intent, receipt })
    }

    pub fn change_set_restack_receipt(&self, operation: Uuid) -> io::Result<RestackReceipt> {
        let c = self.connection()?;
        let present = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='snapshot_restack_sources')",
            [],
            |r| r.get::<_, bool>(0),
        ).map_err(sql_error)?;
        if !present {
            return Err(missing("Snapshot intent has no recorded restack"));
        }
        let (data, digest): (String, Vec<u8>) = c
            .query_row(
                "SELECT proof,digest FROM snapshot_restack_sources
                    WHERE operation=?1 AND length(CAST(proof AS BLOB)) <= ?2",
                params![operation.to_string(), MAX_RECEIPT],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| missing("Snapshot intent has no recorded restack"))?;
        if data.len() > MAX_RECEIPT || blake3::hash(data.as_bytes()).as_bytes() != digest.as_slice()
        {
            return Err(invalid("stored restack receipt differs from its digest"));
        }
        let receipt: RestackReceipt = serde_json::from_str(&data).map_err(io::Error::other)?;
        if receipt.project != self.info().id {
            return Err(invalid("restack receipt belongs to a different Project"));
        }
        let intent = self
            .snapshot_intent(operation)?
            .ok_or_else(|| missing("restack Snapshot intent disappeared"))?;
        verify_receipt_candidate(&receipt, &intent.snapshot)?;
        Ok(receipt)
    }

    fn collect_restack(
        &self,
        selector: &str,
        onto: &SnapshotSelector,
    ) -> io::Result<PreparedInputs> {
        let set = self.change_set(selector)?;
        if set.phase == SetPhase::Aborted {
            return Err(stale("cannot restack an aborted Change Set"));
        }
        if set.members.len() > MAX_MEMBERS {
            return Err(invalid("Change Set restack exceeds 64 selected components"));
        }
        let comparison = self.snapshot_comparison(&SnapshotSelector::Id(set.base), onto)?;
        if comparison.before.project != self.info().id || comparison.after.project != self.info().id
        {
            return Err(invalid("restack crossed a Project identity"));
        }
        if comparison.after.id == set.base {
            return Err(invalid(
                "Change Set already uses the selected target Snapshot",
            ));
        }
        if !self.prove_snapshot_ancestor(&comparison.after, set.base, 4096)? {
            return Err(invalid(
                "restack target must descend from the exact source Snapshot within 4096 edges",
            ));
        }
        let mut plans = Vec::with_capacity(set.members.len());
        let mut members = Vec::with_capacity(set.members.len());
        let mut paths = 0;
        let mut path_bytes = 0;
        let mut bytes = 0;
        let mut json_bytes = 0;
        for member in &set.members {
            let component = comparison
                .new_manifest
                .manifest
                .components
                .iter()
                .find(|c| c.id == member.component && c.repository == member.repository)
                .ok_or_else(|| invalid("restack target lacks an exact source component"))?;
            let pin = comparison
                .after
                .pins
                .iter()
                .find(|pin| {
                    pin.component == member.component && pin.repository == member.repository
                })
                .ok_or_else(|| invalid("restack target lacks an exact component pin"))?;
            let repo = bound_repository(&comparison.bindings, member.component, member.repository)?;
            // Verify exact historical Change revision and its retained base binding.
            super::validate_member_identity(&comparison.before, member, &repo)?;
            let input = if pin.commit == member.old_commit {
                repo.verify_commit_closure(member.proposed_commit)?;
                None
            } else {
                repo.verify_commit_pair(member.proposed_commit, pin.commit)?;
                if repo
                    .commit_merge_bases(member.old_commit, pin.commit)?
                    .as_slice()
                    != [member.old_commit]
                {
                    return Err(invalid(
                        "restack target component must descend from its exact source pin",
                    ));
                }
                let label = "detached-restack".parse().map_err(io::Error::other)?;
                let input = repo.plan_replay_exact(
                    label,
                    Some(pin.commit),
                    member.proposed_commit,
                    Some(member.old_commit),
                )?;
                paths += input.plan.files.len() + input.plan.conflicts.len();
                if paths > MAX_PATHS {
                    return Err(invalid(
                        "whole Change Set replay exceeds its aggregate file budget",
                    ));
                }
                path_bytes += input
                    .plan
                    .files
                    .keys()
                    .map(|p| p.as_str().len())
                    .sum::<usize>()
                    + input
                        .plan
                        .conflicts
                        .iter()
                        .map(|c| c.path.as_str().len())
                        .sum::<usize>();
                bytes += input.plan.synthesized.values().map(Vec::len).sum::<usize>();
                if path_bytes > MAX_PATH_BYTES || bytes > MAX_SYNTHESIS {
                    return Err(invalid(
                        "whole Change Set replay exceeds its aggregate file budget",
                    ));
                }
                Some(input)
            };
            let mut conflicts = Vec::new();
            if let Some(input) = &input {
                for item in &input.plan.conflicts {
                    let path = item.path.as_str().to_owned();
                    let composed_path = super::review_path(&component.mount, &path)?;
                    json_bytes += 2 * (path.len() + composed_path.len()) + 128;
                    if json_bytes > MAX_RECEIPT {
                        return Err(invalid(
                            "whole Change Set conflict report exceeds its budget",
                        ));
                    }
                    conflicts.push(RestackConflict {
                        path,
                        composed_path,
                        kind: item.kind,
                    });
                }
            }
            plans.push(RestackPlanMember {
                component: component.name.clone(),
                mount: component.mount.clone(),
                revision: member.revision.to_string(),
                original_base: member.old_commit.to_string(),
                target_base: pin.commit.to_string(),
                unchanged_base: input.is_none(),
                no_unapplied_changes: input
                    .as_ref()
                    .is_some_and(|p| p.changed.is_empty() && p.plan.conflicts.is_empty()),
                changed_paths: input.as_ref().map_or(0, |p| p.changed.len()),
                conflicts,
            });
            members.push(ReplayMember {
                member: *member,
                name: component.name.clone(),
                repo,
                target: pin.commit,
                input,
            });
        }
        let dependency_drift = dependency_drift(&set, &comparison, &members)?;
        let plan = RestackPlan {
            source_set: set.id,
            source_selection: set.selection.to_string(),
            from: set.base.to_string(),
            onto: comparison.after.id.to_string(),
            manifest: comparison.after.manifest.to_string(),
            members: plans,
            dependency_drift,
        };
        Ok(PreparedInputs {
            from: set,
            onto: comparison.after,
            members,
            plan,
        })
    }
}

/// Compare each selected member's transitive requirements between the
/// original candidate (base pins plus selected revisions) and the restacked
/// candidate (target pins plus reused or replayed revisions).
fn dependency_drift(
    set: &ChangeSet,
    comparison: &crate::project_diff::Comparison,
    members: &[ReplayMember],
) -> io::Result<Vec<RestackDependencyDrift>> {
    use std::collections::BTreeSet;
    let map = |manifest: &crate::project::ManifestVersion| {
        manifest
            .manifest
            .components
            .iter()
            .map(|c| (c.id, (c.name.clone(), c.requires.clone())))
            .collect::<BTreeMap<_, _>>()
    };
    let old = map(&comparison.old_manifest);
    let new = map(&comparison.new_manifest);
    let source = comparison
        .before
        .pins
        .iter()
        .map(|p| (p.component, p.commit))
        .collect::<BTreeMap<_, _>>();
    let target = comparison
        .after
        .pins
        .iter()
        .map(|p| (p.component, p.commit))
        .collect::<BTreeMap<_, _>>();
    let selected: BTreeMap<Uuid, &ReplayMember> =
        members.iter().map(|m| (m.member.component, m)).collect();
    let dependencies =
        |root, layout: &BTreeMap<Uuid, (String, Vec<Uuid>)>| -> io::Result<BTreeSet<Uuid>> {
            let (_, edges) = layout
                .get(&root)
                .ok_or_else(|| invalid("restack member is missing from its exact manifest"))?;
            let mut seen = BTreeSet::new();
            let mut pending = edges.clone();
            while let Some(id) = pending.pop() {
                if seen.insert(id) {
                    let (_, edges) = layout
                        .get(&id)
                        .ok_or_else(|| invalid("required restack component is missing"))?;
                    pending.extend(edges);
                }
            }
            Ok(seen)
        };
    let mut drift = Vec::new();
    for member in &set.members {
        let earlier = dependencies(member.component, &old)?;
        let later = dependencies(member.component, &new)?;
        let (name, _) = &new[&member.component];
        for &id in earlier.union(&later) {
            let (requires, _) = new
                .get(&id)
                .or_else(|| old.get(&id))
                .ok_or_else(|| invalid("restack dependency is absent from both manifests"))?;
            let before = earlier
                .contains(&id)
                .then(|| {
                    selected
                        .get(&id)
                        .map(|row| row.member.proposed_commit)
                        .or_else(|| source.get(&id).copied())
                        .ok_or_else(|| invalid("original dependency pin is missing"))
                })
                .transpose()?;
            let replay = selected.get(&id).is_some_and(|row| row.input.is_some());
            let after = if later.contains(&id) && !replay {
                Some(
                    selected
                        .get(&id)
                        .map(|row| row.member.proposed_commit)
                        .or_else(|| target.get(&id).copied())
                        .ok_or_else(|| invalid("restacked dependency pin is missing"))?,
                )
            } else {
                None
            };
            let kind = if !earlier.contains(&id) {
                DependencyDriftKind::Added
            } else if !later.contains(&id) {
                DependencyDriftKind::Removed
            } else if replay {
                DependencyDriftKind::Replayed
            } else if before != after {
                DependencyDriftKind::Changed
            } else {
                continue;
            };
            drift.push(RestackDependencyDrift {
                component: name.clone(),
                requires: requires.clone(),
                kind,
                before: before.map(|id| id.to_string()),
                after: after.map(|id| id.to_string()),
            });
        }
    }
    Ok(drift)
}

fn verify_receipt_candidate(receipt: &RestackReceipt, candidate: &Snapshot) -> io::Result<()> {
    if candidate.project != receipt.project
        || candidate.manifest.to_string() != receipt.manifest
        || candidate.parents.len() != 1
        || candidate.parents[0].to_string() != receipt.onto
        || receipt.members.is_empty()
        || receipt.members.len() > MAX_MEMBERS
        || receipt
            .members
            .windows(2)
            .any(|pair| pair[0].component >= pair[1].component)
    {
        return Err(invalid(
            "restack receipt does not match its exact proposed Snapshot",
        ));
    }
    for m in &receipt.members {
        let selected = candidate
            .pins
            .iter()
            .find(|pin| pin.component == m.component && pin.repository == m.repository);
        if selected.is_none_or(|p| p.commit.to_string() != m.candidate) {
            return Err(invalid(
                "restack receipt candidate does not match its exact component pin",
            ));
        }
    }
    Ok(())
}

pub(crate) fn record(
    tx: &Transaction<'_>,
    operation: Uuid,
    base: &Snapshot,
    candidate: &Snapshot,
    receipt: &RestackReceipt,
) -> io::Result<()> {
    verify_receipt_candidate(receipt, candidate)?;
    if base.id.to_string() != receipt.onto
        || base.pins.len() != candidate.pins.len()
        || base.pins.iter().zip(&candidate.pins).any(|(prior, new)| {
            prior.component != new.component
                || prior.repository != new.repository
                || match receipt
                    .members
                    .binary_search_by_key(&prior.component, |m| m.component)
                {
                    Ok(i) => receipt.members[i].target_base != prior.commit.to_string(),
                    Err(_) => prior != new,
                }
        })
    {
        return Err(invalid(
            "restack proposal changed an unselected component or a target base",
        ));
    }
    let source = read(tx, receipt.project, &receipt.source_set.to_string())?;
    if source.phase == SetPhase::Aborted
        || source.selection.to_string() != receipt.source_selection
        || source.base.to_string() != receipt.from
        || source.members.len() != receipt.members.len()
        || source.members.iter().zip(&receipt.members).any(|(a, b)| {
            a.component != b.component
                || a.repository != b.repository
                || a.revision.to_string() != b.revision
        })
    {
        return Err(stale(
            "source Change Set changed before restack preparation",
        ));
    }
    let text = serde_json::to_string(receipt).map_err(io::Error::other)?;
    if text.len() > MAX_RECEIPT {
        return Err(invalid("Change Set restack receipt exceeds one MiB"));
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS snapshot_restack_sources(
            operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
            proof TEXT NOT NULL CHECK(length(CAST(proof AS BLOB)) <= 1048576),
            digest BLOB NOT NULL CHECK(length(digest)=32)
        ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    tx.execute(
        "INSERT INTO snapshot_restack_sources VALUES(?1,?2,?3)",
        params![
            operation.to_string(),
            &text,
            blake3::hash(text.as_bytes()).as_bytes().as_slice()
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

#[cfg(test)]
mod cut_tests {
    use super::*;
    use crate::{change_sets::ChangeSelection, changes::RevisionCapture, project::ComponentSpec};
    use std::{fs, path::Path, process::Command};

    fn writer() -> Identity {
        Identity {
            name: b"Recovery".to_vec(),
            email: b"recovery@example.test".to_vec(),
            seconds: 19,
            offset_minutes: 0,
        }
    }

    #[test]
    fn restack_candidate_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_RESTACK_PROJECT") else {
            return;
        };
        let project = Project::open(Path::new(&root)).unwrap();
        let main = "main".parse().unwrap();
        let expected = project.snapshot_ref(&main).unwrap().unwrap();
        project
            .prepare_change_set_restack("selected", &main, expected, BTreeMap::new(), writer())
            .unwrap();
        panic!("the candidate cut did not fire");
    }

    #[test]
    fn process_cut_between_detached_candidates_publishes_neither_component() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let main = "main".parse().unwrap();
        let project_dir = root.join("project");
        fs::create_dir(&project_dir).unwrap();
        let project = Project::initialize(&project_dir, "cut").unwrap();
        let mut repos = Vec::new();
        for name in ["app", "lib"] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            let repo = Repository::initialize(&dir).unwrap();
            fs::write(dir.join("base"), name).unwrap();
            repo.stage_files(vec!["base".parse().unwrap()]).unwrap();
            repo.commit_staged(&main, writer(), b"base".to_vec())
                .unwrap();
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
            repos.push((name, repo));
        }
        let initial = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let initial = project.resume_snapshot(initial.operation).unwrap();
        let mut selection = BTreeMap::new();
        let mut pins = BTreeMap::new();
        for (name, repo) in &repos {
            let change = repo
                .create_change("feature", "detached", &Revision::Current)
                .unwrap();
            fs::write(
                repo.info().root.join("proposal"),
                format!("{name} proposal"),
            )
            .unwrap();
            let rev = repo
                .revise_change(
                    "feature",
                    RevisionCapture {
                        include: vec!["proposal".parse().unwrap()],
                        remove: vec![],
                        author: writer(),
                        expected: change.current.id,
                        message: "detached".into(),
                    },
                )
                .unwrap();
            selection.insert(
                name.to_string(),
                ChangeSelection {
                    change: "feature".into(),
                    revision: Some(rev.id),
                },
            );
            fs::write(
                repo.info().root.join("upstream"),
                format!("{name} upstream"),
            )
            .unwrap();
            repo.stage_files(vec!["upstream".parse().unwrap()]).unwrap();
            let pin = repo
                .commit_staged(&main, writer(), b"upstream".to_vec())
                .unwrap();
            pins.insert(name.to_string(), Revision::Commit(pin));
        }
        let source = project
            .create_change_set(
                "selected",
                "original two-repo feature",
                &SnapshotSelector::Id(initial.id),
                &selection,
            )
            .unwrap();
        let base = project
            .prepare_snapshot(&main, Some(initial.id), &pins)
            .unwrap();
        let base = project.resume_snapshot(base.operation).unwrap();
        let intents = project.snapshot_intents(10).unwrap().len();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "change_sets::restack::cut_tests::restack_candidate_cut_child",
            ])
            .env("RAVEL_TEST_RESTACK_PROJECT", &project_dir)
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(98));
        let project = Project::open(&project_dir).unwrap();
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base.id));
        assert_eq!(project.snapshot_intents(10).unwrap().len(), intents);
        for (name, repo) in &repos {
            let Revision::Commit(expected) = pins[*name] else {
                panic!("fixture pin invalid");
            };
            assert_eq!(repo.read_branch(&main).unwrap(), Some(expected));
            assert_eq!(repo.changes(10).unwrap().len(), 1);
        }
        let retry = project
            .prepare_change_set_restack("selected", &main, base.id, BTreeMap::new(), writer())
            .unwrap();
        assert_eq!(retry.receipt.source_selection, source.selection.to_string());
        assert_eq!(
            project
                .change_set_restack_receipt(retry.intent.operation)
                .unwrap(),
            retry.receipt
        );
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base.id));
        project.resume_snapshot(retry.intent.operation).unwrap();
        let output = root.join("output");
        project
            .materialize_snapshot(&"main".parse().unwrap(), &output)
            .unwrap();
        for (name, _) in repos {
            assert_eq!(
                fs::read_to_string(output.join(name).join("proposal")).unwrap(),
                format!("{name} proposal")
            );
            assert_eq!(
                fs::read_to_string(output.join(name).join("upstream")).unwrap(),
                format!("{name} upstream")
            );
        }
    }
}
