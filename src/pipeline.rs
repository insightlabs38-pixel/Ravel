//! Strict declarative pipeline definitions, separate from execution authority.
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub(crate) mod capacity;
pub mod merge;

use crate::{object::ObjectId, path::RepoPath, project_manifest::valid_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
const MAX_TEXT: usize = 256 << 10;
const MAX_TASKS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pipeline {
    pub schema: u16,
    pub name: String,
    /// Explicit trusted-host parallel DAG with an independent checkout per task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_jobs: Option<u8>,
    /// Admission for an isolated task's source copy and dependency overlays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_checkout: Option<CheckoutBudget>,
    /// Optional shared weighted capacity, in operator-chosen reservation units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_capacity: Option<u16>,
    pub tasks: Vec<Task>,
}
/// The exact source subset made available during a declared-input capture.
#[derive(Debug, Serialize)]
pub struct SourceProjection {
    pub input_view: String,
    pub declared_paths: Vec<String>,
    pub source_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckoutBudget {
    pub entries: u32,
    pub bytes: u64,
}
impl Default for CheckoutBudget {
    fn default() -> Self {
        Self {
            entries: 100_000,
            bytes: 2 << 30,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub name: String,
    pub argv: Vec<String>,
    /// Explicit replacements for this trusted host's native program arguments.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub argv_by_platform: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub needs: Vec<String>,
    pub directory: Option<String>,
    #[serde(default = "timeout")]
    pub timeout_seconds: u32,
    /// Scheduler reservation units, not an OS-enforced resource limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_weight: Option<u16>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Project only the declared ordinary inputs into a fresh trusted task checkout.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inputs_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deterministic_cache: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deterministic_host_cache: bool,
}
impl Task {
    pub(crate) fn native_argv(&self, os: &str) -> &[String] {
        self.argv_by_platform.get(os).unwrap_or(&self.argv)
    }

    #[cfg(unix)]
    pub(crate) fn declares_output(&self, path: &str) -> bool {
        self.outputs.iter().any(|output| {
            if output.ends_with('/') {
                path.starts_with(output)
            } else {
                output == path
            }
        })
    }
}

fn valid_argv(argv: &[String]) -> bool {
    argv.first()
        .is_some_and(|program| !program.trim().is_empty())
        && argv.len() <= 128
        && argv
            .iter()
            .all(|word| word.len() <= 16384 && !word.contains('\0'))
}

fn validate_output_declarations(outputs: &[String]) -> io::Result<()> {
    let has_tree = outputs.iter().any(|path| path.ends_with('/'));
    let mut roots = BTreeMap::new();
    for path in outputs {
        let root = path.strip_suffix('/').unwrap_or(path);
        root.parse::<RepoPath>().map_err(io::Error::other)?;
        if has_tree
            && roots
                .insert(crate::path::portable_spelling(root), root)
                .is_some()
        {
            return Err(invalid("task declares aliased output roots"));
        }
    }
    let mut previous: Option<(&str, &str)> = None;
    for (key, &raw) in &roots {
        if key
            .match_indices('/')
            .any(|(i, _)| roots.contains_key(&key[..i]))
        {
            return Err(invalid("task declares overlapping output roots"));
        }
        if let Some((previous_key, previous_raw)) = previous {
            let parts = previous_key
                .split('/')
                .zip(key.split('/'))
                .zip(previous_raw.split('/').zip(raw.split('/')));
            for ((left, right), (left_raw, right_raw)) in parts {
                if left != right {
                    break;
                }
                if left_raw != right_raw {
                    return Err(invalid("task spells a shared output directory in two ways"));
                }
            }
        }
        previous = Some((key, raw));
    }
    Ok(())
}

fn is_false(value: &bool) -> bool {
    !*value
}
fn timeout() -> u32 {
    300
}
impl Pipeline {
    pub fn parse(input: &str) -> io::Result<Self> {
        if input.len() > MAX_TEXT {
            return Err(invalid("Pipeline definition exceeds its size limit"));
        }
        let mut pipeline: Self = toml::from_str(input)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
        pipeline.normalize()?;
        Ok(pipeline)
    }
    pub fn canonical(&self) -> io::Result<String> {
        let mut model = self.clone();
        model.normalize()?;
        let text = toml::to_string_pretty(&model).map_err(io::Error::other)?;
        if text.len() > MAX_TEXT {
            return Err(invalid("normalized pipeline exceeds size limit"));
        }
        Ok(text)
    }
    pub fn identity(&self) -> io::Result<ObjectId> {
        let mut model = self.clone();
        model.normalize()?;
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0PIPELINE\0");
        h.update(&model.schema.to_le_bytes());
        field(&mut h, &model.name);
        count(&mut h, model.tasks.len());
        for task in &model.tasks {
            field(&mut h, &task.name);
            strings(&mut h, &task.argv);
            strings(&mut h, &task.needs);
            h.update(&[u8::from(task.directory.is_some())]);
            if let Some(dir) = &task.directory {
                field(&mut h, dir);
            }
            h.update(&task.timeout_seconds.to_le_bytes());
            count(&mut h, task.environment.len());
            for (key, value) in &task.environment {
                field(&mut h, key);
                field(&mut h, value);
            }
            strings(&mut h, &task.outputs);
        }
        if model
            .tasks
            .iter()
            .any(|task| !task.argv_by_platform.is_empty())
        {
            h.update(b"RAVEL\0PLATFORM-TASK-PROGRAMS\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                count(&mut h, task.argv_by_platform.len());
                for (os, argv) in &task.argv_by_platform {
                    field(&mut h, os);
                    strings(&mut h, argv);
                }
            }
        }
        if model.uses_oci() {
            h.update(b"RAVEL\0OCI-IMAGES\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                field(&mut h, task.image.as_deref().unwrap_or(""));
            }
        }
        if model.tasks.iter().any(|task| !task.inputs.is_empty()) {
            h.update(b"RAVEL\0PATH-INPUTS\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                strings(&mut h, &task.inputs);
            }
        }
        if model.tasks.iter().any(|task| task.inputs_only) {
            h.update(b"RAVEL\0FRESH-DECLARED-TASK-INPUTS\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                h.update(&[u8::from(task.inputs_only)]);
            }
        }
        if model.tasks.iter().any(|task| task.deterministic_cache) {
            h.update(b"RAVEL\0DECLARED-OCI-CACHE\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                h.update(&[u8::from(task.deterministic_cache)]);
            }
        }
        if model.tasks.iter().any(|task| task.deterministic_host_cache) {
            h.update(b"RAVEL\0DECLARED-HOST-CACHE\0v1\0");
            for task in &model.tasks {
                field(&mut h, &task.name);
                h.update(&[u8::from(task.deterministic_host_cache)]);
            }
        }
        if let Some(jobs) = model.isolated_jobs {
            h.update(b"RAVEL\0ISOLATED-HOST-DAG\0v1\0");
            h.update(&[jobs]);
        }
        if let Some(checkout) = model.isolated_checkout {
            h.update(b"RAVEL\0ISOLATED-CHECKOUT-BUDGET\0v1\0");
            h.update(&checkout.entries.to_le_bytes());
            h.update(&checkout.bytes.to_le_bytes());
        }
        if let Some(capacity) = model.resource_capacity {
            h.update(b"RAVEL\0DAG-RESOURCE-CAPACITY\0v1\0");
            h.update(&capacity.to_le_bytes());
            for task in &model.tasks {
                field(&mut h, &task.name);
                h.update(&[u8::from(task.resource_weight.is_some())]);
                h.update(&task.resource_weight.unwrap_or(1).to_le_bytes());
            }
        }
        Ok(ObjectId(*h.finalize().as_bytes()))
    }
    pub fn order(&self) -> io::Result<Vec<String>> {
        let mut model = self.clone();
        model.normalize()?;
        topo(&model.tasks)
    }
    pub(crate) fn host_program_set(&self, os: &str, arch: &str) -> Option<ObjectId> {
        if self
            .tasks
            .iter()
            .all(|task| task.argv_by_platform.is_empty())
        {
            return None;
        }
        let mut hash = blake3::Hasher::new();
        hash.update(b"RAVEL\0EXECUTED-NATIVE-PROGRAMS\0v1\0");
        field(&mut hash, os);
        field(&mut hash, arch);
        count(&mut hash, self.tasks.len());
        for task in &self.tasks {
            field(&mut hash, &task.name);
            strings(&mut hash, task.native_argv(os));
        }
        Some(ObjectId(*hash.finalize().as_bytes()))
    }

    pub fn uses_oci(&self) -> bool {
        self.tasks.iter().any(|task| task.image.is_some())
    }
    fn normalize(&mut self) -> io::Result<()> {
        if self.schema != 1 {
            return Err(invalid("unsupported Pipeline schema"));
        }
        if !valid_name(&self.name) || self.tasks.is_empty() || self.tasks.len() > MAX_TASKS {
            return Err(invalid("invalid pipeline name or task count"));
        }
        if let Some(jobs) = self.isolated_jobs {
            if !(2..=8).contains(&jobs) || self.tasks.iter().any(|task| task.deterministic_cache) {
                return Err(invalid(
                    "isolated_jobs requires 2–8 workers and cannot use the single-task OCI cache",
                ));
            }
        }
        if self.isolated_checkout.is_some_and(|budget| {
            self.isolated_jobs.is_none() || budget.entries == 0 || budget.bytes == 0
        }) {
            return Err(invalid(
                "isolated_checkout requires isolated_jobs and positive entries and bytes",
            ));
        }
        if let Some(capacity) = self.resource_capacity {
            if self.isolated_jobs.is_none()
                || capacity == 0
                || self.tasks.iter().any(|task| {
                    let weight = task.resource_weight.unwrap_or(1);
                    weight == 0 || weight > capacity
                })
            {
                return Err(invalid(
                    "resource capacity requires isolated_jobs and positive task weights within capacity",
                ));
            }
        } else if self.tasks.iter().any(|task| task.resource_weight.is_some()) {
            return Err(invalid(
                "task resource_weight requires pipeline resource_capacity",
            ));
        }
        // An OCI DAG can never dispatch a task on the host, even if the
        // author omitted an image on only one task.
        if self.uses_oci() && self.tasks.iter().any(|task| task.image.is_none()) {
            return Err(invalid("every OCI task must declare a pinned image"));
        }
        if self.tasks.iter().any(|task| task.deterministic_cache)
            && (self.tasks.len() != 1 || !self.uses_oci() || self.tasks[0].outputs.is_empty())
        {
            return Err(invalid(
                "deterministic cache requires a single OCI task with declared outputs",
            ));
        }
        if self.tasks.iter().any(|task| {
            task.inputs_only
                && (self.isolated_jobs.is_none()
                    || self.uses_oci()
                    || (task.directory.is_some() && task.inputs.is_empty())
                    || task.deterministic_host_cache)
        }) {
            return Err(invalid(
                "inputs_only requires a fresh isolated native task without cache reuse; a task directory needs a declared input",
            ));
        }
        for task in self
            .tasks
            .iter()
            .filter(|task| task.deterministic_host_cache)
        {
            if self.uses_oci()
                || (self.isolated_jobs.is_none() && self.tasks.len() != 1)
                || task.inputs.is_empty()
                || task.outputs.is_empty()
                || !task.argv.first().is_some_and(|exe| exe.starts_with('/'))
            {
                return Err(invalid(
                    "trusted-host cache requires an absolute executable and declared inputs/outputs on one task or on eligible isolated DAG tasks",
                ));
            }
        }
        let mut names = BTreeSet::new();
        for task in &mut self.tasks {
            if !valid_name(&task.name) || !names.insert(task.name.to_ascii_lowercase()) {
                return Err(invalid("invalid or duplicate task name"));
            }
            if !valid_argv(&task.argv)
                || task.argv_by_platform.iter().any(|(os, argv)| {
                    !matches!(os.as_str(), "linux" | "macos" | "windows") || !valid_argv(argv)
                })
            {
                return Err(invalid(
                    "task requires bounded direct argv and recognized native platform overrides",
                ));
            }
            if !task.argv_by_platform.is_empty()
                && (task.image.is_some()
                    || task.deterministic_cache
                    || task.deterministic_host_cache)
            {
                return Err(invalid(
                    "platform argv overrides require trusted native tasks without cache reuse",
                ));
            }
            if task
                .image
                .as_deref()
                .is_some_and(|image| !valid_image(image))
            {
                return Err(invalid(
                    "OCI image must be a repository pinned by a sha256 digest",
                ));
            }
            if !(1..=3600).contains(&task.timeout_seconds) {
                return Err(invalid("task timeout must be 1–3600 seconds"));
            }
            for path in task.directory.iter().chain(&task.inputs) {
                path.parse::<RepoPath>()
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
            }
            if task.outputs.len() > 128
                || task.inputs.len() > 128
                || task.needs.len() > MAX_TASKS
                || task.environment.len() > 128
            {
                return Err(invalid(
                    "task exceeds dependency, output or environment limits",
                ));
            }
            validate_output_declarations(&task.outputs)?;
            for (key, value) in &task.environment {
                if key.is_empty()
                    || key.len() > 128
                    || key.as_bytes()[0].is_ascii_digit()
                    || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    || value.len() > 16384
                    || value.contains('\0')
                {
                    return Err(invalid("invalid declared task environment"));
                }
            }
            task.needs.sort_unstable();
            task.outputs.sort_unstable();
            task.inputs.sort_unstable();
            if task.needs.windows(2).any(|pair| pair[0] == pair[1])
                || task.outputs.windows(2).any(|pair| pair[0] == pair[1])
                || task.inputs.windows(2).any(|pair| pair[0] == pair[1])
            {
                return Err(invalid("duplicate task dependency, input or output"));
            }
        }
        self.tasks.sort_by(|a, b| a.name.cmp(&b.name));
        topo(&self.tasks)?;
        Ok(())
    }
}
pub(crate) fn valid_image(image: &str) -> bool {
    let Some((name, digest)) = image.split_once("@sha256:") else {
        return false;
    };
    !name.is_empty()
        && name.len() <= 255
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-:/".contains(&b))
        && digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn topo(tasks: &[Task]) -> io::Result<Vec<String>> {
    let mut counts: BTreeMap<&str, usize> = tasks
        .iter()
        .map(|t| (t.name.as_str(), t.needs.len()))
        .collect();
    let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for t in tasks {
        for dep in &t.needs {
            if !counts.contains_key(dep.as_str()) {
                return Err(invalid("unknown pipeline dependency"));
            }
            edges.entry(dep).or_default().push(&t.name);
        }
    }
    let mut ready: BTreeSet<_> = counts
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut order = Vec::new();
    while let Some(id) = ready.pop_first() {
        order.push(id.to_owned());
        if let Some(next) = edges.get(id) {
            for name in next {
                let left = counts
                    .get_mut(name)
                    .ok_or_else(|| invalid("inconsistent task graph"))?;
                *left -= 1;
                if *left == 0 {
                    ready.insert(name);
                }
            }
        }
    }
    if order.len() != tasks.len() {
        return Err(invalid("pipeline dependency cycle"));
    }
    Ok(order)
}
fn count(h: &mut blake3::Hasher, n: usize) {
    h.update(&(n as u32).to_le_bytes());
}
fn field(h: &mut blake3::Hasher, s: &str) {
    count(h, s.len());
    h.update(s.as_bytes());
}
fn strings(h: &mut blake3::Hasher, values: &[String]) {
    count(h, values.len());
    for word in values {
        field(h, word);
    }
}
fn invalid(text: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

#[derive(Debug)]
pub struct PipelinePlan {
    pub definition: Pipeline,
    pub pipeline: ObjectId,
    pub config: ObjectId,
    pub history: ObjectId,
    pub content: ObjectId,
    pub order: Vec<String>,
}
impl crate::repository::Repository {
    pub fn pipeline_plan(
        &self,
        revision: &crate::selector::Revision,
        path: &RepoPath,
    ) -> io::Result<PipelinePlan> {
        let selected = self.inspect_revision(revision)?;

        from_tree(
            self,
            selected.commit.root,
            path,
            selected.id,
            repo_source_content(selected.commit.root),
        )
    }
}
pub(crate) fn repo_source_content(root: ObjectId) -> ObjectId {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0REPO-SOURCE-CONTENT\0\x01");
    h.update(&root.0);
    ObjectId(*h.finalize().as_bytes())
}

impl crate::project::Project {
    pub fn pipeline_plan(
        &self,
        source: &crate::snapshots::SnapshotSelector,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<PipelinePlan> {
        let snapshot = self.resolve_snapshot(source)?;
        self.pipeline_from_snapshot(&snapshot, component, path)
    }
    pub fn proposal_pipeline_plan(
        &self,
        operation: uuid::Uuid,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<PipelinePlan> {
        let intent = self
            .snapshot_intent(operation)?
            .ok_or_else(|| invalid("Snapshot proposal not found"))?;
        if intent.phase != crate::snapshots::SnapshotPhase::Prepared {
            return Err(invalid("Snapshot proposal must be prepared"));
        }
        self.pipeline_from_snapshot(&intent.snapshot, component, path)
    }
    pub(crate) fn pipeline_from_snapshot(
        &self,
        snapshot: &crate::snapshot_identity::Snapshot,
        component: &str,
        path: &RepoPath,
    ) -> io::Result<PipelinePlan> {
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let component = manifest
            .components
            .iter()
            .find(|c| c.name == component)
            .ok_or_else(|| invalid("pipeline component is not in this Snapshot"))?;
        let pin = snapshot
            .pins
            .iter()
            .find(|p| p.component == component.id)
            .ok_or_else(|| invalid("pipeline component lacks a Snapshot pin"))?;
        let bindings = crate::project::bindings(&self.connection()?)?;
        let repo =
            crate::snapshots::bound_repository(&bindings, component.id, component.repository)?;
        if crate::history::load_commit(&repo, pin.commit)?.root != pin.tree {
            return Err(invalid("pipeline component tree differs from its pin"));
        }
        from_tree(&repo, pin.tree, path, snapshot.id, snapshot.content)
    }
}
fn from_tree(
    repo: &crate::repository::Repository,
    root: ObjectId,
    path: &RepoPath,
    history: ObjectId,
    content: ObjectId,
) -> io::Result<PipelinePlan> {
    use crate::format::Mode;
    let (mode, config) = crate::restore::tree_entry(repo, root, path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "pipeline is not in the selected immutable tree",
        )
    })?;
    if mode != Mode::File && mode != Mode::Executable {
        return Err(invalid("pipeline must be an ordinary tracked file"));
    }
    let bytes = repo
        .content(config)?
        .ok_or_else(|| invalid("pipeline definition exceeds its size limit"))?;
    let definition = Pipeline::parse(std::str::from_utf8(&bytes).map_err(io::Error::other)?)?;
    let pipeline = definition.identity()?;
    let order = definition.order()?;
    Ok(PipelinePlan {
        definition,
        pipeline,
        config,
        history,
        content,
        order,
    })
}
