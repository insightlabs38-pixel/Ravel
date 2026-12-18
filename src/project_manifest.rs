//! Human Project TOML is strict; portable identity is the fixed typed payload,
//! not a serialization of TOML tables or machine-local bindings.
use crate::{
    object::ObjectId,
    path::{RepoPath, portable_spelling},
    refs::BranchName,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

const MANIFEST_LIMIT: usize = 1 << 20;
const COMPONENT_LIMIT: usize = 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u16,
    pub id: Uuid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_pipeline: Option<String>,
    #[serde(default)]
    pub components: Vec<Component>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub id: Uuid,
    pub repository: Uuid,
    pub name: String,
    pub mount: String,
    pub role: String,
    #[serde(default)]
    pub requires: Vec<Uuid>,
    pub pipeline: Option<String>,
    pub deployment: Option<String>,
}

impl Manifest {
    pub fn parse(input: &str) -> io::Result<Self> {
        if input.len() > MANIFEST_LIMIT {
            return Err(invalid("Project manifest exceeds its size limit"));
        }
        let mut value: Self =
            toml::from_str(input).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        value.normalize()?;
        Ok(value)
    }

    pub fn canonical_toml(&self) -> io::Result<String> {
        let mut value = self.clone();
        value.normalize()?;
        let text = toml::to_string_pretty(&value).map_err(io::Error::other)?;
        if text.len() > MANIFEST_LIMIT {
            return Err(invalid("Project manifest exceeds its size limit"));
        }
        Ok(text)
    }

    pub fn identity(&self) -> io::Result<ObjectId> {
        let mut value = self.clone();
        value.normalize()?;
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0PROJECT-MANIFEST\0");
        h.update(&value.schema.to_le_bytes());
        h.update(value.id.as_bytes());
        field(&mut h, &value.name);
        h.update(&(value.components.len() as u32).to_le_bytes());
        for c in value.components {
            h.update(c.id.as_bytes());
            h.update(c.repository.as_bytes());
            field(&mut h, &c.name);
            field(&mut h, &c.mount);
            field(&mut h, &c.role);
            h.update(&(c.requires.len() as u32).to_le_bytes());
            for requires in c.requires {
                h.update(requires.as_bytes());
            }
            optional(&mut h, c.pipeline.as_deref());
            optional(&mut h, c.deployment.as_deref());
        }
        if let Some(required) = value.required_pipeline {
            h.update(b"\x01required-pipeline\x00");
            field(&mut h, &required);
        }
        Ok(ObjectId(*h.finalize().as_bytes()))
    }

    pub fn normalize(&mut self) -> io::Result<()> {
        if self.schema != 1 {
            return Err(invalid("unsupported Project manifest schema"));
        }
        if self.id.is_nil() || !valid_name(&self.name) {
            return Err(invalid("Project identity or name is invalid"));
        }
        if let Some(expected) = &self.required_pipeline {
            expected
                .parse::<ObjectId>()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        }
        if self.components.len() > COMPONENT_LIMIT {
            return Err(invalid("manifest exceeds component limit"));
        }
        let mut ids = BTreeSet::new();
        let mut repos = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut mounts = BTreeMap::new();
        let mut prefix_spellings = BTreeMap::new();
        let mut dependency_edges = 0;
        for c in &mut self.components {
            if c.id.is_nil()
                || c.repository.is_nil()
                || !ids.insert(c.id)
                || !repos.insert(c.repository)
            {
                return Err(invalid(
                    "components must have unique non-nil identities and repositories",
                ));
            }
            if !valid_name(&c.name)
                || !names.insert(c.name.to_ascii_lowercase())
                || !valid_name(&c.role)
            {
                return Err(invalid("invalid or duplicate component name or role"));
            }
            let mount: RepoPath = c
                .mount
                .parse()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let folded = portable_spelling(mount.as_str());
            if mounts.insert(folded, c.mount.as_str()).is_some() {
                return Err(invalid("duplicate or aliased component mount"));
            }
            for end in c
                .mount
                .match_indices('/')
                .map(|(index, _)| index)
                .chain(std::iter::once(c.mount.len()))
            {
                let raw = &c.mount[..end];
                let folded = portable_spelling(raw);
                if let Some(before) = prefix_spellings.insert(folded, raw) {
                    if raw != before {
                        return Err(invalid("aliased component mount ancestors"));
                    }
                }
            }
            for value in [&c.pipeline, &c.deployment].into_iter().flatten() {
                value
                    .parse::<RepoPath>()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            }
            dependency_edges += c.requires.len();
            if dependency_edges > 16_384 {
                return Err(invalid("manifest exceeds dependency-edge limit"));
            }
            c.requires.sort_unstable();
            if c.requires.windows(2).any(|v| v[0] == v[1]) || c.requires.contains(&c.id) {
                return Err(invalid("duplicate or self Project dependency"));
            }
        }
        for mount in mounts.keys() {
            for (cut, _) in mount.match_indices('/') {
                if mounts.contains_key(&mount[..cut]) {
                    return Err(invalid("component mounts cannot overlap"));
                }
            }
        }
        let ids: BTreeSet<_> = self.components.iter().map(|c| c.id).collect();
        let mut unresolved = BTreeMap::new();
        let mut dependents: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for c in &self.components {
            unresolved.insert(c.id, c.requires.len());
            for &required in &c.requires {
                if !ids.contains(&required) {
                    return Err(invalid("Project dependency names a missing component"));
                }
                dependents.entry(required).or_default().push(c.id);
            }
        }
        let mut ready: Vec<_> = unresolved
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(&id, _)| id)
            .collect();
        let mut visited = 0;
        while let Some(id) = ready.pop() {
            visited += 1;
            if let Some(next) = dependents.get(&id) {
                for dependent in next {
                    let n = unresolved
                        .get_mut(dependent)
                        .ok_or_else(|| invalid("dependency graph is inconsistent"))?;
                    *n -= 1;
                    if *n == 0 {
                        ready.push(*dependent);
                    }
                }
            }
        }
        if visited != self.components.len() {
            return Err(invalid("Project dependency cycle"));
        }
        self.components.sort_by_key(|c| c.id);
        Ok(())
    }
}

pub(crate) fn valid_name(s: &str) -> bool {
    !s.contains('/') && s.len() <= 64 && s.parse::<BranchName>().is_ok()
}

fn optional(h: &mut blake3::Hasher, s: Option<&str>) {
    h.update(&[u8::from(s.is_some())]);
    if let Some(s) = s {
        field(h, s);
    }
}
fn field(h: &mut blake3::Hasher, s: &str) {
    h.update(&(s.len() as u32).to_le_bytes());
    h.update(s.as_bytes());
}
fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}
