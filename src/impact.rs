//! Read-only task impact. This selects validation work; it never creates
//! successful Run evidence or grants permission to skip publication gates.
use crate::{
    format::{Kind, MetadataObject, Mode, TreeEntry},
    history::load_commit,
    object::ObjectId,
    path::{RepoPath, portable_spelling},
    pipeline::PipelinePlan,
    project::Project,
    project_manifest::Component,
    repository::Repository,
    selector::Revision,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotPhase, SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
    io,
};
use uuid::Uuid;

#[cfg(unix)]
mod observed;

const TREE_ENTRY_BUDGET: usize = 100_000;
const REGION_BUDGET: usize = 4096;

#[derive(Debug, Serialize)]
pub struct Impact {
    pub baseline: Option<String>,
    pub target: String,
    pub pipeline: String,
    pub full: bool,
    pub fallback: Option<&'static str>,
    pub changed_regions: Vec<String>,
    pub tasks: Vec<ImpactTask>,
}
#[derive(Debug, Serialize)]
pub struct CompilerObservation {
    run: Uuid,
    task: String,
    artifact: String,
    file: String,
    inputs: usize,
}

#[derive(Debug, Serialize)]
pub struct ImpactTask {
    pub name: String,
    pub selected: bool,
    pub reason: &'static str,
    pub trigger: Option<String>,
}

/// Bind focused work to the exact pinned plan and its prerequisite closure.
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub(crate) fn validate_focused_selection(
    plan: &PipelinePlan,
    impact: &Impact,
    local_docker: bool,
) -> io::Result<()> {
    if local_docker != plan.definition.uses_oci()
        || impact.target != plan.history.to_string()
        || impact.pipeline != plan.pipeline.to_string()
        || impact.tasks.len() != plan.order.len()
        || !impact
            .tasks
            .iter()
            .zip(&plan.order)
            .all(|(task, name)| task.name == *name)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "focused Run selection does not match its pinned pipeline and provider",
        ));
    }
    let selected: std::collections::BTreeSet<_> = impact
        .tasks
        .iter()
        .filter(|t| t.selected)
        .map(|t| t.name.as_str())
        .collect();
    if (impact.full && selected.len() != plan.order.len())
        || plan
            .definition
            .tasks
            .iter()
            .filter(|t| selected.contains(t.name.as_str()))
            .any(|task| !task.needs.iter().all(|dep| selected.contains(dep.as_str())))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "focused Run selection omits required tasks",
        ));
    }
    Ok(())
}

/// Select only explicitly approved roots and their declared transitive
/// dependencies. Safe task isolation needs a fresh checkout for each task.
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub(crate) fn required_tasks<'a>(
    definition: &'a crate::pipeline::Pipeline,
    history: String,
    pipeline: String,
    roots: impl IntoIterator<Item = &'a str>,
    selected_reason: &'static str,
    skipped_reason: &'static str,
) -> io::Result<Impact> {
    if definition.isolated_jobs.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "selected task execution requires isolated Pipeline task checkouts",
        ));
    }
    let by_name: BTreeMap<_, _> = definition
        .tasks
        .iter()
        .map(|task| (task.name.as_str(), task))
        .collect();
    let mut next: Vec<_> = roots.into_iter().collect();
    let mut required = std::collections::BTreeSet::new();
    while let Some(name) = next.pop() {
        if required.insert(name) {
            let task = by_name.get(name).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("unknown selected task {name:?}"),
                )
            })?;
            next.extend(task.needs.iter().map(String::as_str));
        }
    }
    let tasks = definition
        .order()?
        .into_iter()
        .map(|name| {
            let selected = required.contains(name.as_str());
            ImpactTask {
                name,
                selected,
                reason: if selected {
                    selected_reason
                } else {
                    skipped_reason
                },
                trigger: None,
            }
        })
        .collect();
    Ok(Impact {
        baseline: None,
        target: history,
        pipeline,
        full: false,
        fallback: None,
        changed_regions: Vec::new(),
        tasks,
    })
}

#[cfg(unix)]
impl Impact {
    /// Widen an exact baseline comparison using verified positive compiler observations.
    /// Missing, stale or incompatible evidence never narrows the existing decision.
    pub fn add_compiler_observations(
        &mut self,
        plan: &PipelinePlan,
        metadata: &std::path::Path,
        run: Uuid,
        inputs: &[String],
    ) -> io::Result<Vec<CompilerObservation>> {
        let by_task: BTreeMap<_, _> = plan
            .definition
            .tasks
            .iter()
            .map(|task| (task.name.as_str(), task))
            .collect();
        if self
            .tasks
            .iter()
            .map(|task| &task.name)
            .ne(plan.order.iter())
            || self
                .tasks
                .iter()
                .any(|task| !by_task.contains_key(task.name.as_str()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "impact task identities differ from the pinned plan",
            ));
        }
        let mut selections = BTreeMap::new();
        if inputs.is_empty() || inputs.len() > 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "select 1–32 observed task outputs",
            ));
        }
        for input in inputs {
            let (task, file) = input.split_once('=').ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "depfile must be TASK=OUTPUT")
            })?;
            let file = file.parse::<RepoPath>().map_err(io::Error::other)?;
            if !by_task
                .get(task)
                .is_some_and(|defined| defined.declares_output(file.as_str()))
                || selections.insert(task, file).is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "depfile requires a distinct task and a declared output path",
                ));
            }
        }
        if self.full {
            return Ok(Vec::new());
        }
        let verify = || -> io::Result<_> {
            let baseline = self
                .baseline
                .as_deref()
                .ok_or_else(|| io::Error::other("exact baseline required"))?;
            let runtime = crate::run_store::RunStore::open_read_only(metadata)?;
            let prior = runtime.receipt(run)?;
            if prior.state != "succeeded"
                || !prior.full_coverage
                || prior.history != baseline
                || prior.pipeline != plan.pipeline.to_string()
                || prior.config != plan.config.to_string()
                || self.pipeline != prior.pipeline
                || self.target != plan.history.to_string()
            {
                return Err(io::Error::other(
                    "observations are not from a fresh exact baseline Run",
                ));
            }
            let mut observations = Vec::new();
            let mut direct = BTreeMap::new();
            let mut remaining = 32768usize;
            let mut portable = BTreeMap::new();
            for region in &self.changed_regions {
                portable.entry(portable_spelling(region)).or_insert(region);
            }
            for (task, file) in selections {
                let (artifact, bytes) =
                    runtime.observed_artifact_file(run, task, &file, observed::MAX_DEPFILE)?;
                let paths = observed::paths(&bytes)?;
                remaining = remaining
                    .checked_sub(paths.len())
                    .ok_or_else(|| io::Error::other("combined observation path budget exceeded"))?;
                if let Some(region) = paths
                    .iter()
                    .filter_map(|path| match_region(&portable, &portable_spelling(path.as_str())))
                    .min()
                {
                    direct.insert(task, region.clone());
                }
                observations.push(CompilerObservation {
                    run,
                    task: task.to_owned(),
                    artifact,
                    file: file.as_str().to_owned(),
                    inputs: paths.len(),
                });
            }
            Ok((observations, direct))
        };
        let Ok((observations, direct)) = verify() else {
            self.full = true;
            self.fallback =
                Some("retained compiler evidence could not be proven for the exact baseline");
            for task in &mut self.tasks {
                task.selected = true;
                task.reason = "full validation fallback";
                task.trigger = None;
            }
            return Ok(Vec::new());
        };

        let mut active = std::collections::BTreeSet::new();
        for task in &mut self.tasks {
            if task.selected && task.reason != "prerequisite of selected task" {
                active.insert(task.name.clone());
                continue;
            }
            if let Some(path) = direct.get(task.name.as_str()) {
                task.selected = true;
                task.reason = "observed compiler input changed";
                task.trigger = Some(path.clone());
                active.insert(task.name.clone());
            } else if let Some(need) = by_task[task.name.as_str()]
                .needs
                .iter()
                .find(|need| active.contains(*need))
            {
                task.selected = true;
                task.reason = "impacted dependency";
                task.trigger = Some(need.clone());
                active.insert(task.name.clone());
            }
        }
        let mut prerequisites = BTreeMap::<&str, String>::new();
        for task in self.tasks.iter_mut().rev() {
            if let Some(witness) = prerequisites.get(task.name.as_str()) {
                if !task.selected {
                    task.selected = true;
                    task.reason = "prerequisite of selected task";
                    task.trigger = Some(witness.clone());
                }
            }
            if task.selected {
                for name in &by_task[task.name.as_str()].needs {
                    prerequisites
                        .entry(name)
                        .or_insert_with(|| task.name.clone());
                }
            }
        }
        Ok(observations)
    }
}

impl Repository {
    pub fn pipeline_impact(
        &self,
        target: &Revision,
        baseline: &Revision,
        path: &RepoPath,
    ) -> io::Result<Impact> {
        let target = self.inspect_revision(target)?;
        let plan = self.pipeline_plan(&Revision::Commit(target.id), path)?;
        let Ok(base) = self.inspect_revision(baseline) else {
            return Ok(full(&plan, None, "baseline unavailable"));
        };
        let base_id = Some(base.id);
        if base.id != target.id
            && !self
                .commit_merge_bases(base.id, target.id)
                .is_ok_and(|bases| bases.as_slice() == [base.id])
        {
            return Ok(full(&plan, base_id, "baseline is not a provable ancestor"));
        }
        let same_config = crate::restore::tree_entry(self, base.commit.root, path)
            .ok()
            .flatten()
            .is_some_and(|(mode, id)| {
                matches!(mode, Mode::File | Mode::Executable) && id == plan.config
            });
        if !same_config {
            return Ok(full(
                &plan,
                base_id,
                "pipeline definition changed or is unavailable at baseline",
            ));
        }
        let mut changes = Changes::default();
        if changes
            .between(self, "", base.commit.root, target.commit.root, 0)
            .is_err()
        {
            return Ok(full(
                &plan,
                base_id,
                "complete path impact could not be proven",
            ));
        }
        Ok(select(&plan, base.id, changes.regions, &BTreeMap::new()))
    }
}

impl Project {
    pub fn pipeline_impact(
        &self,
        target: &SnapshotSelector,
        baseline: &SnapshotSelector,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<Impact> {
        let target = self.resolve_snapshot(target)?;
        let plan = self.pipeline_from_snapshot(&target, component, path)?;
        let Ok(base) = self.resolve_snapshot(baseline) else {
            return Ok(full(&plan, None, "baseline Snapshot unavailable"));
        };
        let base_id = Some(base.id);
        if base.manifest != target.manifest {
            return Ok(full(&plan, base_id, "Project composition changed"));
        }
        if !self
            .prove_snapshot_ancestor(&target, base.id, 4096)
            .unwrap_or(false)
        {
            return Ok(full(
                &plan,
                base_id,
                "baseline Snapshot is not a provable ancestor",
            ));
        }
        Ok(self.pinned_project_impact(&target, &base, &plan, component, path))
    }

    /// Explain the exact prepared proposal against its recorded parent.
    /// This never marks a Run successful or changes proposal state.
    pub fn proposal_pipeline_impact(
        &self,
        operation: Uuid,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<Impact> {
        let intent = self
            .snapshot_intent(operation)?
            .filter(|intent| intent.phase == SnapshotPhase::Prepared)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Snapshot proposal must be prepared",
                )
            })?;
        let plan = self.pipeline_from_snapshot(&intent.snapshot, component, path)?;
        let Some(old) = intent.expected else {
            return Ok(full(
                &plan,
                None,
                "initial proposal has no baseline Snapshot",
            ));
        };
        let Ok(Some(base)) = self.snapshot(old) else {
            return Ok(full(
                &plan,
                Some(old),
                "proposal baseline Snapshot unavailable",
            ));
        };
        if base.manifest != intent.snapshot.manifest {
            return Ok(full(&plan, Some(old), "Project composition changed"));
        }
        Ok(self.pinned_project_impact(&intent.snapshot, &base, &plan, component, path))
    }

    pub(crate) fn pinned_project_impact(
        &self,
        target: &Snapshot,
        base: &Snapshot,
        plan: &PipelinePlan,
        component: &str,
        path: &RepoPath,
    ) -> Impact {
        let base_id = Some(base.id);
        if !self
            .pipeline_from_snapshot(base, component, path)
            .is_ok_and(|earlier| earlier.config == plan.config)
        {
            return full(
                plan,
                base_id,
                "pipeline definition changed or is unavailable at baseline",
            );
        }
        let Ok(manifest) = self.snapshot_manifest(target.manifest) else {
            return full(plan, base_id, "Project manifest could not be reread");
        };
        let Ok(local) = self.connection().and_then(|c| crate::project::bindings(&c)) else {
            return full(plan, base_id, "Project bindings could not be read");
        };
        let mut changes = Changes::default();
        let mut changed_mounts = BTreeMap::new();
        for ((component, older), newer) in manifest
            .manifest
            .components
            .iter()
            .zip(&base.pins)
            .zip(&target.pins)
        {
            if older.tree == newer.tree {
                continue;
            }
            changed_mounts.insert(component.id, &component.mount);
            let result = (|| {
                let repo = bound_repository(&local, component.id, component.repository)?;
                if load_commit(&repo, older.commit)?.root != older.tree
                    || load_commit(&repo, newer.commit)?.root != newer.tree
                {
                    return Err(io::Error::other("Project pin does not match its tree"));
                }
                changes.between(&repo, &component.mount, older.tree, newer.tree, 0)
            })();
            if result.is_err() {
                return full(
                    plan,
                    base_id,
                    "complete Project path impact could not be proven",
                );
            }
        }
        let Some(dependent_mounts) =
            dependency_mounts(&manifest.manifest.components, &changed_mounts)
        else {
            return full(
                plan,
                base_id,
                "complete Project dependency impact could not be proven",
            );
        };
        select(plan, base.id, changes.regions, &dependent_mounts)
    }
}

// A manifest dependency can add work but cannot remove a declared path match.
// Topological propagation visits each edge once, keeping one reproducible origin.
fn dependency_mounts<'a>(
    components: &'a [Component],
    changed: &BTreeMap<Uuid, &'a String>,
) -> Option<BTreeMap<String, &'a String>> {
    if changed.is_empty() || components.iter().all(|c| c.requires.is_empty()) {
        return Some(BTreeMap::new());
    }
    let mut upstream = BTreeMap::<Uuid, &String>::new();
    let mut pending = BTreeMap::new();
    let mut edges = BTreeMap::<Uuid, Vec<Uuid>>::new();
    let mut ready = VecDeque::new();
    for component in components {
        pending.insert(component.id, component.requires.len());
        if component.requires.is_empty() {
            ready.push_back(component.id);
        }
        for &required in &component.requires {
            edges.entry(required).or_default().push(component.id);
        }
    }
    let mut visited = 0;
    while let Some(id) = ready.pop_front() {
        visited += 1;
        let origin = upstream
            .get(&id)
            .copied()
            .into_iter()
            .chain(changed.get(&id).copied())
            .min();
        if let Some(targets) = edges.get(&id) {
            for target in targets {
                if let Some(origin) = origin {
                    upstream
                        .entry(*target)
                        .and_modify(|old| *old = (*old).min(origin))
                        .or_insert(origin);
                }
                let count = pending.get_mut(target)?;
                *count = count.checked_sub(1)?;
                if *count == 0 {
                    ready.push_back(*target);
                }
            }
        }
    }
    if visited != components.len() {
        return None;
    }
    Some(
        components
            .iter()
            .filter_map(|c| {
                upstream
                    .get(&c.id)
                    .map(|origin| (portable_spelling(&c.mount), *origin))
            })
            .collect(),
    )
}

#[derive(Default)]
struct Changes {
    entries: usize,
    regions: Vec<String>,
}
impl Changes {
    fn between(
        &mut self,
        repo: &Repository,
        prefix: &str,
        before: ObjectId,
        after: ObjectId,
        depth: u16,
    ) -> io::Result<()> {
        if before == after {
            return Ok(());
        }
        if depth >= 256 {
            return Err(io::Error::other("impact depth exceeds bound"));
        }
        let left = load_tree(repo, before)?;
        let right = load_tree(repo, after)?;
        self.entries += left.len() + right.len();
        if self.entries > TREE_ENTRY_BUDGET {
            return Err(io::Error::other("impact scan exceeds bound"));
        }
        let mut left = left.iter().peekable();
        let mut right = right.iter().peekable();
        loop {
            let (old, new) = match (left.peek(), right.peek()) {
                (Some(a), Some(b)) => match a.name.cmp(&b.name) {
                    Ordering::Less => (left.next(), None),
                    Ordering::Greater => (None, right.next()),
                    Ordering::Equal => (left.next(), right.next()),
                },
                (Some(_), None) => (left.next(), None),
                (None, Some(_)) => (None, right.next()),
                (None, None) => break,
            };
            if old == new {
                continue;
            }
            let entry = old
                .or(new)
                .ok_or_else(|| io::Error::other("missing changed entry"))?;
            let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let _: RepoPath = path.parse().map_err(io::Error::other)?;
            match (old, new) {
                (Some(a), Some(b)) if a.mode == Mode::Directory && b.mode == Mode::Directory => {
                    self.between(repo, &path, a.child, b.child, depth + 1)?;
                }
                _ => {
                    if self.regions.len() == REGION_BUDGET {
                        return Err(io::Error::other("impact region count exceeds bound"));
                    }
                    self.regions.push(path);
                }
            }
        }
        Ok(())
    }
}
fn load_tree(repo: &Repository, id: ObjectId) -> io::Result<Vec<TreeEntry>> {
    match repo.pool().get_metadata(id, Kind::Tree)? {
        MetadataObject::Tree(entries) => Ok(entries),
        _ => Err(io::Error::other("impact graph expected a Tree")),
    }
}
fn match_region<'a>(regions: &BTreeMap<String, &'a String>, path: &str) -> Option<&'a String> {
    if let Some(exact) = regions.get(path) {
        return Some(*exact);
    }
    for (i, _) in path.match_indices('/') {
        if let Some(ancestor) = regions.get(&path[..i]) {
            return Some(*ancestor);
        }
    }
    let prefix = format!("{path}/");
    let (candidate, original) = regions.range(prefix.clone()..).next()?;
    candidate.starts_with(&prefix).then_some(*original)
}
fn full(plan: &PipelinePlan, baseline: Option<ObjectId>, reason: &'static str) -> Impact {
    Impact {
        baseline: baseline.map(|id| id.to_string()),
        target: plan.history.to_string(),
        pipeline: plan.pipeline.to_string(),
        full: true,
        fallback: Some(reason),
        changed_regions: Vec::new(),
        tasks: plan
            .order
            .iter()
            .map(|name| ImpactTask {
                name: name.clone(),
                selected: true,
                reason: "full validation fallback",
                trigger: None,
            })
            .collect(),
    }
}
fn select(
    plan: &PipelinePlan,
    baseline: ObjectId,
    mut regions: Vec<String>,
    dependent_mounts: &BTreeMap<String, &String>,
) -> Impact {
    let tasks: BTreeMap<_, _> = plan
        .definition
        .tasks
        .iter()
        .map(|task| (&task.name, task))
        .collect();
    let mut include = BTreeMap::new();
    regions.sort_unstable();
    regions.dedup();
    let mut portable = BTreeMap::new();
    for region in &regions {
        portable.entry(portable_spelling(region)).or_insert(region);
    }
    // Forward propagation uses impacted deps only. A prerequisite added in
    // the reverse pass must not inadvertently pull in unrelated siblings.
    for name in &plan.order {
        let task = tasks[name];
        let mut direct = None;
        let mut via_component = None;
        for input in &task.inputs {
            let input = portable_spelling(input);
            direct = direct
                .into_iter()
                .chain(match_region(&portable, &input))
                .min();
            if !dependent_mounts.is_empty() {
                via_component = via_component
                    .into_iter()
                    .chain(match_region(dependent_mounts, &input))
                    .min();
            }
        }
        if task.inputs.is_empty() {
            include.insert(name, ("undeclared inputs", None));
        } else if let Some(path) = direct {
            include.insert(name, ("declared input changed", Some(path.clone())));
        } else if let Some(mount) = via_component {
            include.insert(
                name,
                ("required Project component changed", Some(mount.clone())),
            );
        } else if let Some(dependency) = task.needs.iter().find(|dep| include.contains_key(dep)) {
            include.insert(name, ("impacted dependency", Some(dependency.clone())));
        }
    }
    for name in plan.order.iter().rev() {
        if include.contains_key(name) {
            for need in &tasks[name].needs {
                include
                    .entry(need)
                    .or_insert_with(|| ("prerequisite of selected task", Some(name.clone())));
            }
        }
    }
    Impact {
        baseline: Some(baseline.to_string()),
        target: plan.history.to_string(),
        pipeline: plan.pipeline.to_string(),
        full: false,
        fallback: None,
        changed_regions: regions,
        tasks: plan
            .order
            .iter()
            .map(|name| {
                let reason = include.get(name);
                ImpactTask {
                    name: name.clone(),
                    selected: reason.is_some(),
                    reason: reason.map_or("no matched input or dependency", |(reason, _)| *reason),
                    trigger: reason.and_then(|(_, trigger)| trigger.clone()),
                }
            })
            .collect(),
    }
}
