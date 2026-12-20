//! Read-only coherent Project release plans. This never promotes any deployment.
use crate::{
    project::{METADATA, Project},
    project_manifest::valid_name,
    run_store::RunStore,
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

impl ReleaseSpec {
    pub(crate) fn validate_automatic(&self) -> io::Result<()> {
        if self.migration != Migration::None {
            return invalid("automatic Project rollout follow does not handle manual migrations");
        }
        self.ordered().map(|_| ())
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
        let ordered = spec.ordered()?;
        let snapshot = self.resolve_snapshot(selector)?;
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
            migration: spec.migration,
            services,
        };
        let id = evidence.identity()?;
        Ok(ReleasePlan { id, evidence })
    }
}

impl ReleaseEvidence {
    #[cfg(feature = "signing")]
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
