//! Read-only coherent Project release plans. This never promotes any deployment.
use crate::{
    project::{METADATA, ManifestVersion, Project},
    project_manifest::valid_name,
    run_store::RunStore,
    snapshot_identity::{Pin, Snapshot},
    snapshots::SnapshotSelector,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Migration {
    None,
    Manual,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSpec {
    schema: u8,
    migration: Migration,
    services: Vec<ServiceSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceSpec {
    name: String,
    task: String,
    #[serde(default)]
    requires: Vec<String>,
    #[cfg(feature = "backend")]
    backend: Option<crate::backend_config::BackendSpec>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ReleasePlan {
    pub id: String,
    pub evidence: ReleaseEvidence,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ReleaseEvidence {
    pub schema: u8,
    pub project: Uuid,
    pub snapshot: String,
    pub content: String,
    pub run: Uuid,
    pub pipeline: String,
    pub config: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_programs: Option<crate::run_store::NativeProgramProof>,
    pub migration: Migration,
    pub services: Vec<ReleaseService>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseService {
    pub name: String,
    pub task: String,
    pub attempt: u32,
    pub artifact: String,
    pub requires: Vec<String>,
    #[cfg(feature = "backend")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::backend_config::BackendSpec>,
}

/// One exact published Snapshot and its recorded deployment-shaped inputs.
pub struct ReleaseSelection<'a> {
    pub snapshot: &'a SnapshotSelector,
    pub run: Uuid,
    pub spec: &'a ReleaseSpec,
}

#[derive(Debug, Serialize)]
pub struct ReleaseComparison {
    pub before: ReleaseAnchor,
    pub after: ReleaseAnchor,
    pub source_changed: bool,
    pub manifest_changed: bool,
    pub components: Vec<ReleaseComponentChange>,
    pub pipeline_changed: bool,
    pub pipeline_config_changed: bool,
    pub migration_before: Migration,
    pub migration_after: Migration,
    pub services: Vec<ReleaseServiceChange>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseAnchor {
    pub plan: String,
    pub snapshot: String,
    pub run: Uuid,
}

#[derive(Debug, Serialize)]
pub struct ReleaseServiceChange {
    pub name: String,
    pub status: &'static str,
    pub before_artifact: Option<String>,
    pub after_artifact: Option<String>,
    pub changed: Vec<&'static str>,
    pub affected_by: Vec<String>,
    pub affected_before: Vec<String>,
    pub affected_after: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseComponentChange {
    pub component: Uuid,
    pub before: Option<ReleaseComponentAnchor>,
    pub after: Option<ReleaseComponentAnchor>,
    pub changed: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseComponentAnchor {
    pub repository: Uuid,
    pub name: String,
    pub mount: String,
    pub commit: String,
    pub tree: String,
}

fn compare_components(
    before: &Snapshot,
    after: &Snapshot,
    old_manifest: &ManifestVersion,
    new_manifest: &ManifestVersion,
) -> Vec<ReleaseComponentChange> {
    let old: BTreeMap<_, _> = old_manifest
        .manifest
        .components
        .iter()
        .zip(&before.pins)
        .map(|(c, p)| (c.id, (c, p)))
        .collect();
    let new: BTreeMap<_, _> = new_manifest
        .manifest
        .components
        .iter()
        .zip(&after.pins)
        .map(|(c, p)| (c.id, (c, p)))
        .collect();
    let ids: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
    let anchor =
        |(component, pin): &(&crate::project_manifest::Component, &Pin)| ReleaseComponentAnchor {
            repository: pin.repository,
            name: component.name.clone(),
            mount: component.mount.clone(),
            commit: pin.commit.to_string(),
            tree: pin.tree.to_string(),
        };
    ids.into_iter()
        .filter_map(|component| {
            let (a, b) = (old.get(&component), new.get(&component));
            let mut changed = Vec::new();
            match (a, b) {
                (Some((a, ap)), Some((b, bp))) => {
                    if ap.commit != bp.commit {
                        changed.push("commit");
                    }
                    if ap.tree != bp.tree {
                        changed.push("tree");
                    }
                    if a != b {
                        changed.push("manifest_component");
                    }
                }
                (None, Some(_)) => changed.push("added"),
                (Some(_), None) => changed.push("removed"),
                (None, None) => unreachable!("id comes from one exact manifest"),
            }
            (!changed.is_empty()).then(|| ReleaseComponentChange {
                component,
                before: a.map(anchor),
                after: b.map(anchor),
                changed,
            })
        })
        .collect()
}

pub(crate) fn compare_plans(before: &ReleasePlan, after: &ReleasePlan) -> ReleaseComparison {
    let old: BTreeMap<_, _> = before
        .evidence
        .services
        .iter()
        .map(|s| (s.name.as_str(), s))
        .collect();
    let new: BTreeMap<_, _> = after
        .evidence
        .services
        .iter()
        .map(|s| (s.name.as_str(), s))
        .collect();
    let names: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
    let mut services = Vec::with_capacity(names.len());
    let mut directly_affected = Vec::new();
    for name in names {
        let (a, b) = (old.get(name), new.get(name));
        let mut changes = Vec::new();
        let status = match (a, b) {
            (None, Some(_)) => {
                directly_affected.push(name);
                "added"
            }
            (Some(_), None) => {
                directly_affected.push(name);
                "removed"
            }
            (Some(a), Some(b)) => {
                if a.artifact != b.artifact {
                    changes.push("artifact");
                }
                if a.requires != b.requires {
                    changes.push("dependencies");
                }
                #[cfg(feature = "backend")]
                if a.backend != b.backend {
                    changes.push("backend");
                }
                // A different producing task is evidence, not by itself a
                // different runtime input if the actual artifact is identical.
                if !changes.is_empty() {
                    directly_affected.push(name);
                }
                if a.task != b.task {
                    changes.push("producing_task");
                }
                if changes.is_empty() {
                    "unchanged"
                } else {
                    "changed"
                }
            }
            (None, None) => unreachable!("name comes from one checked release"),
        };
        services.push(ReleaseServiceChange {
            name: name.into(),
            status,
            before_artifact: a.map(|s| s.artifact.clone()),
            after_artifact: b.map(|s| s.artifact.clone()),
            changed: changes,
            affected_by: Vec::new(),
            affected_before: Vec::new(),
            affected_after: Vec::new(),
        });
    }
    // Evaluate reachability inside each verified endpoint. Taking the union
    // of edges first can invent paths no running deployment ever had.
    for (plan, previous) in [(before, true), (after, false)] {
        let mut inverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for service in &plan.evidence.services {
            for dependency in &service.requires {
                inverse.entry(dependency).or_default().push(&service.name);
            }
        }
        for &direct in &directly_affected {
            let mut visited = BTreeSet::from([direct]);
            let mut pending = vec![direct];
            while let Some(name) = pending.pop() {
                if let Some(dependents) = inverse.get(name) {
                    pending.extend(dependents.iter().copied().filter(|n| visited.insert(*n)));
                }
            }
            for other in visited.into_iter().filter(|&name| name != direct) {
                let i = services
                    .binary_search_by(|s| s.name.as_str().cmp(other))
                    .expect("an endpoint path contains only checked services");
                let affected = if previous {
                    &mut services[i].affected_before
                } else {
                    &mut services[i].affected_after
                };
                affected.push(direct.into());
            }
        }
    }
    for service in &mut services {
        service.affected_by = service
            .affected_before
            .iter()
            .chain(&service.affected_after)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
    }
    let anchor = |plan: &ReleasePlan| ReleaseAnchor {
        plan: plan.id.clone(),
        snapshot: plan.evidence.snapshot.clone(),
        run: plan.evidence.run,
    };
    ReleaseComparison {
        before: anchor(before),
        after: anchor(after),
        source_changed: before.evidence.content != after.evidence.content,
        manifest_changed: false,
        components: Vec::new(),
        pipeline_changed: before.evidence.pipeline != after.evidence.pipeline,
        pipeline_config_changed: before.evidence.config != after.evidence.config,
        migration_before: before.evidence.migration,
        migration_after: after.evidence.migration,
        services,
    }
}

impl ReleaseSpec {
    pub(crate) fn validate_automatic(&self) -> io::Result<()> {
        if self.migration != Migration::None {
            return invalid("automatic Project rollout follow does not handle manual migrations");
        }
        self.ordered().map(|_| ())
    }

    pub fn read_file(path: &std::path::Path) -> io::Result<Self> {
        let bytes = crate::io::read_bounded(crate::io::open_regular_nofollow(path)?, 64 << 10)?;
        Self::parse(std::str::from_utf8(&bytes).map_err(io::Error::other)?)
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > 64 << 10 {
            return invalid("Project release specification exceeds 64 KiB");
        }
        let spec: Self = toml::from_str(text).map_err(io::Error::other)?;
        if spec.schema != 1 || !(1..=64).contains(&spec.services.len()) {
            return invalid("Project release needs schema 1 and 1–64 services");
        }
        #[cfg(feature = "backend")]
        for service in &spec.services {
            if let Some(backend) = &service.backend {
                backend.check()?;
            }
        }
        Ok(spec)
    }

    fn ordered(&self) -> io::Result<Vec<&ServiceSpec>> {
        let mut nodes = BTreeMap::new();
        for service in &self.services {
            if !valid_name(&service.name)
                || !valid_name(&service.task)
                || nodes.insert(service.name.as_str(), service).is_some()
            {
                return invalid("invalid or repeated Project release service");
            }
        }
        for service in nodes.values() {
            let mut unique = BTreeSet::new();
            for target in &service.requires {
                if target == &service.name
                    || !nodes.contains_key(target.as_str())
                    || !unique.insert(target)
                {
                    return invalid("invalid, repeated or missing Project release dependency");
                }
            }
        }
        // Descending load is bounded by 64 services. Pick the first available service
        // lexically so equivalent declarations yield one portable startup order.
        let mut ordered = Vec::with_capacity(nodes.len());
        let mut ready = BTreeSet::new();
        while ordered.len() < nodes.len() {
            let next = nodes.values().copied().find(|service| {
                !ready.contains(service.name.as_str())
                    && service
                        .requires
                        .iter()
                        .all(|name| ready.contains(name.as_str()))
            });
            let Some(next) = next else {
                return invalid("Project release service dependencies contain a cycle");
            };
            ready.insert(next.name.as_str());
            ordered.push(next);
        }
        Ok(ordered)
    }
}

impl Project {
    /// Read exact recorded Project Run and artifact identities, and explain the
    /// impact of differences. Does not read output bodies or grant authority.
    pub fn compare_recorded_releases(
        &self,
        before: ReleaseSelection<'_>,
        after: ReleaseSelection<'_>,
    ) -> io::Result<ReleaseComparison> {
        let store = RunStore::open_read_only(&self.info().root.join(METADATA))?;
        let (old_snapshot, new_snapshot) = self.snapshot_pair(before.snapshot, after.snapshot)?;
        let old = self.plan_recorded_snapshot(&store, &old_snapshot, before.run, before.spec)?;
        let new = self.plan_recorded_snapshot(&store, &new_snapshot, after.run, after.spec)?;
        let mut result = compare_plans(&old, &new);
        result.manifest_changed = old_snapshot.manifest != new_snapshot.manifest;
        let old_manifest = self.snapshot_manifest(old_snapshot.manifest)?;
        let new_manifest = result
            .manifest_changed
            .then(|| self.snapshot_manifest(new_snapshot.manifest))
            .transpose()?;
        result.components = compare_components(
            &old_snapshot,
            &new_snapshot,
            &old_manifest,
            new_manifest.as_ref().unwrap_or(&old_manifest),
        );
        Ok(result)
    }

    pub fn release_plan(
        &self,
        selector: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<ReleasePlan> {
        self.release_plan_with_payload_budget(selector, run, spec, None)
    }

    /// Verify a plan's exact recorded outputs. An explicit receiver budget is
    /// charged once per logical service, before any payload verification.
    pub fn release_plan_with_payload_budget(
        &self,
        selector: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
        budget: Option<u64>,
    ) -> io::Result<ReleasePlan> {
        let store = RunStore::open(&self.info().root.join(METADATA), false)?
            .with_artifact_byte_budget(budget);
        let plan = self.plan_recorded_with(&store, selector, run, spec)?;
        let mut checked = BTreeSet::new();
        if let Some(mut remaining) = budget {
            for service in &plan.evidence.services {
                let id = service.artifact.parse().map_err(io::Error::other)?;
                let artifact = store.artifact(id)?;
                crate::preview::charge(
                    &mut remaining,
                    &artifact,
                    "Project release plan exceeds its aggregate artifact byte budget",
                )?;
            }
        }
        for service in &plan.evidence.services {
            let id = service.artifact.parse().map_err(io::Error::other)?;
            if checked.insert(id) {
                store.verify_artifact(id)?;
            }
        }
        Ok(plan)
    }

    /// Resolve only the immutable recorded identities. Callers must carry
    /// out their own provider admission and complete payload verification.
    pub(crate) fn plan_recorded_release(
        &self,
        selector: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<ReleasePlan> {
        let store = RunStore::open(&self.info().root.join(METADATA), false)?;
        self.plan_recorded_with(&store, selector, run, spec)
    }

    fn plan_recorded_with(
        &self,
        store: &RunStore,
        selector: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<ReleasePlan> {
        self.plan_recorded_snapshot(store, &self.resolve_snapshot(selector)?, run, spec)
    }

    fn plan_recorded_snapshot(
        &self,
        store: &RunStore,
        snapshot: &Snapshot,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<ReleasePlan> {
        let ordered = spec.ordered()?;
        let receipt = store.receipt(run)?;
        let id = snapshot.id.to_string();
        let content = snapshot.content.to_string();
        if receipt.state != "succeeded"
            || !receipt.full_coverage
            || receipt.history != id
            || receipt.content != content
        {
            return invalid(
                "Project release requires a successful full Run of this exact published Snapshot",
            );
        }
        let artifacts = store.run_artifacts(run)?;
        let mut services = Vec::with_capacity(ordered.len());
        for service in ordered {
            let mut matches = artifacts.iter().filter(|(task, _)| task == &service.task);
            let mut attempts = receipt
                .attempts
                .iter()
                .filter(|attempt| attempt.task == service.task && attempt.state == "succeeded");
            let (Some((_, artifact)), Some(attempt)) = (matches.next(), attempts.next()) else {
                return invalid("Project release service lacks a successful attempt or output");
            };
            if matches.next().is_some() || attempts.next().is_some() {
                return invalid("Project release service has ambiguous output provenance");
            }
            let mut requires = service.requires.clone();
            requires.sort_unstable();
            services.push(ReleaseService {
                name: service.name.clone(),
                task: service.task.clone(),
                attempt: attempt.attempt,
                artifact: artifact.id.clone(),
                requires,
                #[cfg(feature = "backend")]
                backend: service.backend.clone(),
            });
        }
        let evidence = ReleaseEvidence {
            schema: 1,
            project: snapshot.project,
            snapshot: id,
            content,
            run,
            pipeline: receipt.pipeline,
            config: receipt.config,
            native_programs: receipt.native_programs,
            migration: spec.migration,
            services,
        };
        let id = evidence.identity()?;
        Ok(ReleasePlan { id, evidence })
    }
}

impl ReleaseEvidence {
    pub(crate) fn reconstruct_spec(&self) -> io::Result<ReleaseSpec> {
        if self.schema != 1 || !(1..=64).contains(&self.services.len()) {
            return invalid("invalid retained release specification");
        }
        let mut services = Vec::with_capacity(self.services.len());
        for row in &self.services {
            #[cfg(feature = "backend")]
            if let Some(backend) = &row.backend {
                backend.check()?;
            }
            services.push(ServiceSpec {
                name: row.name.clone(),
                task: row.task.clone(),
                requires: row.requires.clone(),
                #[cfg(feature = "backend")]
                backend: row.backend.clone(),
            });
        }
        Ok(ReleaseSpec {
            schema: self.schema,
            migration: self.migration,
            services,
        })
    }

    pub(crate) fn verify_service_order(&self) -> io::Result<()> {
        let spec = self.reconstruct_spec()?;
        let canonical = spec.ordered()?.into_iter().map(|row| row.name.as_str());
        if !canonical.eq(self.services.iter().map(|row| row.name.as_str()))
            || self.services.iter().any(|row| {
                row.attempt == 0 || !row.requires.windows(2).all(|pair| pair[0] < pair[1])
            })
        {
            return invalid(
                "recorded release services differ from their canonical startup order or attempt",
            );
        }
        Ok(())
    }

    pub(crate) fn identity(&self) -> io::Result<String> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let mut hash = blake3::Hasher::new();
        hash.update(b"RAVEL\0PROJECT-RELEASE-PLAN\0v1\0");
        hash.update(&bytes);
        Ok(hash.finalize().to_hex().to_string())
    }
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}

#[cfg(test)]
mod comparison_tests {
    use super::*;

    fn service(name: &str, artifact: &str, task: &str, dependencies: &[&str]) -> ReleaseService {
        ReleaseService {
            name: name.into(),
            task: task.into(),
            attempt: 1,
            artifact: artifact.into(),
            requires: dependencies.iter().map(|s| (*s).into()).collect(),
            #[cfg(feature = "backend")]
            backend: None,
        }
    }
    fn plan(
        project: Uuid,
        version: &str,
        migration: Migration,
        services: Vec<ReleaseService>,
    ) -> ReleasePlan {
        ReleasePlan {
            id: version.into(),
            evidence: ReleaseEvidence {
                schema: 1,
                project,
                snapshot: version.into(),
                content: version.into(),
                run: Uuid::new_v4(),
                pipeline: "same pipeline".into(),
                config: "same config".into(),
                native_programs: None,
                migration,
                services,
            },
        }
    }

    #[test]
    fn comparison_distinguishes_provenance_from_runtime_changes_and_follows_dependencies() {
        let project = Uuid::new_v4();
        let before = plan(
            project,
            "before",
            Migration::None,
            vec![
                service("app", "old", "app", &[]),
                service("gateway", "same gateway", "gateway", &["app"]),
                service("frontend", "same front", "frontend", &["gateway"]),
                service("docs", "same docs", "old task", &[]),
                service("retired", "old service", "retired", &[]),
            ],
        );
        let after = plan(
            project,
            "after",
            Migration::Manual,
            vec![
                service("app", "new", "app", &[]),
                service("gateway", "same gateway", "gateway", &["app"]),
                service("frontend", "same front", "frontend", &["gateway"]),
                service("docs", "same docs", "new task", &[]),
                service("new", "added service", "new", &[]),
            ],
        );
        let compared = compare_plans(&before, &after);
        assert!(
            compared.source_changed
                && !compared.pipeline_changed
                && !compared.pipeline_config_changed
        );
        assert_eq!(compared.migration_after, Migration::Manual);
        let row = |name| {
            compared
                .services
                .iter()
                .find(|row| row.name == name)
                .unwrap()
        };
        assert_eq!(row("app").changed, ["artifact"]);
        assert_eq!(row("gateway").affected_by, ["app"]);
        assert_eq!(row("frontend").status, "unchanged");
        assert_eq!(row("frontend").affected_by, ["app"]);
        assert_eq!(row("docs").changed, ["producing_task"]);
        assert!(row("docs").affected_by.is_empty());
        assert_eq!(row("retired").status, "removed");
        assert_eq!(row("new").status, "added");
    }

    #[test]
    fn comparison_of_endpoint_dags_handles_reversed_dependencies_without_cycles_or_self_impact() {
        let project = Uuid::new_v4();
        let before = plan(
            project,
            "before",
            Migration::None,
            vec![
                service("a", "same", "a", &[]),
                service("b", "same", "b", &["a"]),
            ],
        );
        let after = plan(
            project,
            "after",
            Migration::None,
            vec![
                service("b", "same", "b", &[]),
                service("a", "same", "a", &["b"]),
            ],
        );
        let compared = compare_plans(&before, &after);
        assert_eq!(compared.services[0].changed, ["dependencies"]);
        assert_eq!(compared.services[0].affected_by, ["b"]);
        assert_eq!(compared.services[1].affected_by, ["a"]);
    }
    #[test]
    fn comparison_never_stitches_a_dependency_path_across_generations() {
        let project = Uuid::new_v4();
        let before = plan(
            project,
            "before",
            Migration::None,
            vec![
                service("app", "first", "app", &[]),
                service("middle", "same", "middle", &["app"]),
                service("edge", "same", "edge", &[]),
            ],
        );
        let after = plan(
            project,
            "after",
            Migration::None,
            vec![
                service("app", "second", "app", &[]),
                service("middle", "same", "middle", &[]),
                service("edge", "same", "edge", &["middle"]),
            ],
        );
        let result = compare_plans(&before, &after);
        let edge = &result.services[1];
        let middle = &result.services[2];
        assert_eq!(edge.name, "edge");
        assert_eq!(edge.affected_by, ["middle"]);
        assert_eq!(edge.affected_after, ["middle"]);
        assert!(edge.affected_before.is_empty());
        assert_eq!(middle.affected_before, ["app"]);
        assert!(middle.affected_after.is_empty());
    }
}
