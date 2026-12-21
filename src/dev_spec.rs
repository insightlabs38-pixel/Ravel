//! Bounded declarative local development services. The generated Compose
//! document has no user-defined host paths, privileged flags, or host network.
use crate::{
    format::Mode, object::ObjectId, path::RepoPath, pipeline::valid_image, project::Project,
    project_manifest::valid_name, repository::Repository, selector::Revision,
    snapshots::SnapshotSelector,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const LIMIT: usize = 128 << 10;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevSpec {
    pub schema: u8,
    pub services: BTreeMap<String, Service>,
}
/// Identifies the immutable definition consulted, not admission or CI authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DevSource {
    Repository {
        repository: uuid::Uuid,
        commit: String,
        config: String,
        path: String,
    },
    Project {
        project: uuid::Uuid,
        snapshot: String,
        component: uuid::Uuid,
        repository: uuid::Uuid,
        commit: String,
        config: String,
        path: String,
    },
}

/// A parsed definition paired with its verified immutable source.
pub struct PinnedDevDefinition {
    definition: DevSpec,
    source: DevSource,
    #[cfg(unix)]
    source_root: std::path::PathBuf,
}

impl PinnedDevDefinition {
    pub fn definition(&self) -> &DevSpec {
        &self.definition
    }
    pub fn source(&self) -> &DevSource {
        &self.source
    }

    #[cfg(unix)]
    pub(crate) fn source_root(&self) -> &std::path::Path {
        &self.source_root
    }
}

impl Repository {
    pub fn dev_definition(
        &self,
        revision: &Revision,
        path: &RepoPath,
    ) -> io::Result<PinnedDevDefinition> {
        let selected = self.inspect_revision(revision)?;
        let (definition, config) = tracked_definition(self, selected.commit.root, path)?;
        let source = DevSource::Repository {
            repository: self.info().id,
            commit: selected.id.to_string(),
            config: config.to_string(),
            path: path.as_str().into(),
        };
        Ok(PinnedDevDefinition {
            definition,
            source,
            #[cfg(unix)]
            source_root: self.info().root.clone(),
        })
    }
}

impl Project {
    pub fn dev_definition(
        &self,
        selector: &SnapshotSelector,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<PinnedDevDefinition> {
        let snapshot = self.resolve_snapshot(selector)?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let component = manifest
            .components
            .iter()
            .find(|entry| entry.name == component)
            .ok_or_else(|| invalid("development component is not in this Snapshot"))?;
        let pin = snapshot
            .pins
            .iter()
            .find(|pin| pin.component == component.id && pin.repository == component.repository)
            .ok_or_else(|| invalid("development component lacks its exact Snapshot pin"))?;
        let bindings = crate::project::bindings(&self.connection()?)?;
        let repo = crate::snapshots::bound_repository(&bindings, component.id, pin.repository)?;
        if crate::history::load_commit(&repo, pin.commit)?.root != pin.tree {
            return Err(invalid(
                "development component tree differs from its Snapshot pin",
            ));
        }
        let (definition, config) = tracked_definition(&repo, pin.tree, path)?;
        let source = DevSource::Project {
            project: snapshot.project,
            snapshot: snapshot.id.to_string(),
            component: component.id,
            repository: pin.repository,
            commit: pin.commit.to_string(),
            config: config.to_string(),
            path: path.as_str().into(),
        };
        Ok(PinnedDevDefinition {
            definition,
            source,
            #[cfg(unix)]
            source_root: self.info().root.clone(),
        })
    }
}

fn tracked_definition(
    repo: &Repository,
    tree: ObjectId,
    path: &RepoPath,
) -> io::Result<(DevSpec, ObjectId)> {
    let (mode, config) = crate::restore::tree_entry(repo, tree, path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "development definition is not in the selected tree",
        )
    })?;
    if !matches!(mode, Mode::File | Mode::Executable) {
        return Err(invalid(
            "development definition must be an ordinary tracked file",
        ));
    }
    let size = repo.pool().blob_length(config)?;
    if size > LIMIT as u64 {
        return Err(invalid(
            "development environment exceeds its definition limit",
        ));
    }
    let mut raw = Vec::with_capacity(size as usize);
    repo.pool().copy_blob_sized(config, size, &mut raw)?;
    let definition = DevSpec::parse(std::str::from_utf8(&raw).map_err(io::Error::other)?)?;
    Ok((definition, config))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub image: String,
    pub argv: Vec<String>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub ports: Vec<DevPort>,
    pub health: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracked_inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<DevCompute>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevPort {
    pub target: u16,
    pub host: Option<u16>,
}

/// Exact provider ceilings. CPU is expressed as thousandths of one core.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevCompute {
    pub cpu_millis: u32,
    pub memory_mib: u32,
}

impl Default for DevCompute {
    fn default() -> Self {
        Self {
            cpu_millis: 1_000,
            memory_mib: 512,
        }
    }
}

/// Explicit upper bound for all requested concurrent development services.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct DevComputeBudget {
    pub cpu_millis: u64,
    pub memory_mib: u64,
}

impl std::str::FromStr for DevComputeBudget {
    type Err = io::Error;

    fn from_str(input: &str) -> io::Result<Self> {
        let (cpu, memory) = input
            .split_once(':')
            .ok_or_else(|| invalid("development resource budget requires CPU_MILLIS:MEMORY_MIB"))?;
        let cpu_millis = cpu.parse().map_err(io::Error::other)?;
        let memory_mib = memory.parse().map_err(io::Error::other)?;
        if cpu_millis == 0 || memory_mib == 0 {
            return Err(invalid(
                "development resource budget values must be positive",
            ));
        }
        Ok(Self {
            cpu_millis,
            memory_mib,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct DevComputePlan {
    pub services: BTreeMap<String, DevCompute>,
    pub total: DevComputeBudget,
    pub explicit_budget_required: bool,
}

impl DevSpec {
    pub fn compute_plan(&self) -> io::Result<DevComputePlan> {
        let default = DevCompute::default();
        let mut total = DevComputeBudget {
            cpu_millis: 0,
            memory_mib: 0,
        };
        let mut explicit_budget_required = false;
        let mut services = BTreeMap::new();
        for (name, service) in &self.services {
            let resources = service.resources.unwrap_or_default();
            if resources.cpu_millis == 0 || resources.memory_mib == 0 {
                return Err(invalid(
                    "development service resource limits must be positive",
                ));
            }
            explicit_budget_required |= resources.cpu_millis > default.cpu_millis
                || resources.memory_mib > default.memory_mib;
            total.cpu_millis += u64::from(resources.cpu_millis);
            total.memory_mib += u64::from(resources.memory_mib);
            services.insert(name.clone(), resources);
        }
        Ok(DevComputePlan {
            services,
            total,
            explicit_budget_required,
        })
    }

    pub fn admit_compute(&self, budget: Option<DevComputeBudget>) -> io::Result<DevComputePlan> {
        let plan = self.compute_plan()?;
        match budget {
            Some(limit)
                if plan.total.cpu_millis > limit.cpu_millis
                    || plan.total.memory_mib > limit.memory_mib =>
            {
                return Err(invalid(
                    "development services exceed the aggregate resource budget",
                ));
            }
            None if plan.explicit_budget_required => {
                return Err(invalid(
                    "above-default service requests require --resource-budget CPU_MILLIS:MEMORY_MIB",
                ));
            }
            _ => {}
        }
        Ok(plan)
    }

    pub fn parse(data: &str) -> io::Result<Self> {
        if data.len() > LIMIT {
            return Err(invalid(
                "development environment exceeds its definition limit",
            ));
        }
        let mut spec: Self = toml::from_str(data).map_err(io::Error::other)?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn identity(&self) -> io::Result<ObjectId> {
        let mut model = self.clone();
        model.validate()?;
        let data = serde_json::to_vec(&model).map_err(io::Error::other)?;
        if data.len() > LIMIT {
            return Err(invalid(
                "development environment exceeds its normalized limit",
            ));
        }
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0DEV-ENVIRONMENT\0v1\0");
        h.update(&data);
        Ok(ObjectId(*h.finalize().as_bytes()))
    }

    pub fn order(&self) -> io::Result<Vec<String>> {
        let mut done = BTreeSet::new();
        let mut ordered = Vec::new();
        while ordered.len() < self.services.len() {
            let next = self.services.iter().find(|(name, svc)| {
                !done.contains(name.as_str())
                    && svc.needs.iter().all(|need| done.contains(need.as_str()))
            });
            let Some((name, _)) = next else {
                return Err(invalid("service dependency cycle or missing service"));
            };
            done.insert(name.as_str());
            ordered.push(name.clone());
        }
        Ok(ordered)
    }

    /// Whether any service requests a private view of pinned source.
    pub fn requires_tracked_inputs(&self) -> bool {
        self.services
            .values()
            .any(|service| !service.tracked_inputs.is_empty())
    }

    fn validate(&mut self) -> io::Result<()> {
        if self.schema != 1 || self.services.is_empty() || self.services.len() > 16 {
            return Err(invalid(
                "development environment requires schema 1 and 1–16 services",
            ));
        }
        let mut host_ports = BTreeSet::new();
        for (name, service) in &mut self.services {
            if !valid_name(name)
                || name.bytes().any(|b| b.is_ascii_uppercase())
                || !valid_image(&service.image)
                || !valid_argv(&service.argv)
                || service
                    .health
                    .as_ref()
                    .is_some_and(|argv| !valid_argv(argv))
                || service.ports.len() > 16
                || service.environment.len() > 64
                || service.needs.len() > 16
            {
                return Err(invalid(
                    "invalid service name, image digest, command or resource count",
                ));
            }
            service.tracked_inputs.sort_unstable();
            if service.tracked_inputs.len() > 128
                || service
                    .tracked_inputs
                    .iter()
                    .any(|path| path.parse::<RepoPath>().is_err())
                || service
                    .tracked_inputs
                    .windows(2)
                    .any(|paths| paths[0] == paths[1])
            {
                return Err(invalid(
                    "service inputs must be distinct portable tracked paths",
                ));
            }
            service.needs.sort_unstable();
            if service.needs.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(invalid("duplicate service dependency"));
            }
            let mut targets = BTreeSet::new();
            for port in &service.ports {
                if port.target == 0
                    || !targets.insert(port.target)
                    || port
                        .host
                        .is_some_and(|host| host < 1024 || !host_ports.insert(host))
                {
                    return Err(invalid("invalid or duplicate development port"));
                }
            }
            service.ports.sort_unstable();
            for (key, value) in &service.environment {
                if key.is_empty()
                    || key.len() > 128
                    || key.as_bytes()[0].is_ascii_digit()
                    || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    || value.len() > 8192
                    || value.contains('\0')
                {
                    return Err(invalid("invalid declared service environment value"));
                }
            }
        }
        self.order()?;
        self.compute_plan()?;
        Ok(())
    }

    /// Render exact explicit policy; Compose files from users are never
    /// passed through to Docker. Dollar signs are literals, not host lookups.
    pub fn compose_document(&self, uid: u32, gid: u32) -> io::Result<Vec<u8>> {
        self.compose_with_inputs(uid, gid, &BTreeMap::new())
    }

    pub(crate) fn compose_with_inputs(
        &self,
        uid: u32,
        gid: u32,
        mounts: &BTreeMap<String, std::path::PathBuf>,
    ) -> io::Result<Vec<u8>> {
        if uid == 0 {
            return Err(invalid("development services require a non-root identity"));
        }
        let mut model = self.clone();
        model.validate()?;
        if !model
            .services
            .iter()
            .filter(|(_, service)| !service.tracked_inputs.is_empty())
            .map(|(name, _)| name)
            .eq(mounts.keys())
        {
            return Err(invalid(
                "each service requires its exact private tracked input view",
            ));
        }
        let mut services = BTreeMap::new();
        for (name, service) in &model.services {
            let resources = service.resources.unwrap_or_default();
            let mut s = json!({
                "image": service.image,
                "entrypoint": [literal(&service.argv[0])],
                "command": service.argv[1..].iter().map(|s| literal(s)).collect::<Vec<_>>(),
                "environment": service.environment.iter().map(|(k,v)| (k,literal(v))).collect::<BTreeMap<_,_>>(),
                "depends_on": service.needs.iter().map(|need| {
                    let condition = if model.services[need].health.is_some() { "service_healthy" } else { "service_started" };
                    (need, json!({"condition":condition}))
                }).collect::<BTreeMap<_,_>>(),
                "user": format!("{uid}:{gid}"),
                "read_only": true,
                "cap_drop": ["ALL"],
                "security_opt": ["no-new-privileges:true"],
                "cpus": f64::from(resources.cpu_millis) / 1_000.0,
                "mem_limit": format!("{}m", resources.memory_mib),
                "memswap_limit": format!("{}m", resources.memory_mib),
                "pids_limit": 128,
                "tmpfs": ["/tmp:rw,nosuid,nodev,size=32m,mode=1777"],
                "logging": {"driver":"local","options":{"max-size":"1m","max-file":"2"}},
                "stop_grace_period": "2s"
            });
            if let Some(root) = mounts.get(name) {
                let source = root
                    .to_str()
                    .filter(|p| root.is_absolute() && !p.contains('\0'))
                    .ok_or_else(|| {
                        invalid("development input view needs an absolute owned path")
                    })?;
                s["volumes"] = json!([{
                    "type":"bind", "source":literal(source), "target":"/ravel/source",
                    "read_only":true, "bind":{"create_host_path":false}
                }]);
            }
            if let Some(health) = &service.health {
                let test_cmd = std::iter::once(String::from("CMD"))
                    .chain(health.iter().map(|s| literal(s)))
                    .collect::<Vec<_>>();
                s["healthcheck"] = json!({
                    "test": test_cmd,
                    "interval":"1s","timeout":"2s","retries":8
                });
            }
            if !service.ports.is_empty() {
                s["ports"] = Value::Array(
                    service
                        .ports
                        .iter()
                        .map(|p| {
                            let mut info =
                                json!({"target":p.target,"host_ip":"127.0.0.1","protocol":"tcp"});
                            if let Some(host) = p.host {
                                info["published"] = json!(host.to_string());
                            }
                            info
                        })
                        .collect(),
                );
            }
            services.insert(name, s);
        }
        serde_json::to_vec(&json!({"services":services})).map_err(io::Error::other)
    }
}
fn valid_argv(argv: &[String]) -> bool {
    !argv.is_empty()
        && !argv[0].trim().is_empty()
        && argv.len() <= 64
        && argv
            .iter()
            .all(|arg| arg.len() <= 8192 && !arg.contains('\0'))
}
fn literal(value: &str) -> String {
    value.replace('$', "$$")
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
