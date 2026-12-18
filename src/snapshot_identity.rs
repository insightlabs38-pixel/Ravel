//! Snapshot history and effective source are distinct domains. The portable
//! Project identity and exact component commit pins belong only to history.
use crate::{object::ObjectId, project::ManifestVersion};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pin {
    pub component: Uuid,
    pub repository: Uuid,
    pub commit: ObjectId,
    pub tree: ObjectId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub id: ObjectId,
    pub content: ObjectId,
    pub project: Uuid,
    pub manifest: ObjectId,
    pub parents: Vec<ObjectId>,
    pub pins: Vec<Pin>,
}

impl Snapshot {
    pub fn assemble(
        manifest: &ManifestVersion,
        parents: Vec<ObjectId>,
        mut pins: Vec<Pin>,
    ) -> io::Result<Self> {
        let mut model = manifest.manifest.clone();
        model.normalize()?;
        if model.identity()? != manifest.id
            || model.components.len() != pins.len()
            || parents.len() > 64
        {
            return Err(invalid("Snapshot inputs do not match their manifest"));
        }
        if parents.iter().collect::<BTreeSet<_>>().len() != parents.len() {
            return Err(invalid("duplicate Snapshot parent"));
        }
        pins.sort_by_key(|pin| pin.component);
        for (component, pin) in model.components.iter().zip(&pins) {
            if component.id != pin.component || component.repository != pin.repository {
                return Err(invalid(
                    "Snapshot pin does not match its component/repository identity",
                ));
            }
        }
        let mut history = blake3::Hasher::new();
        history.update(b"RAVEL\0PROJECT-SNAPSHOT\0");
        history.update(&1u16.to_le_bytes());
        history.update(model.id.as_bytes());
        history.update(&manifest.id.0);
        history.update(&(parents.len() as u32).to_le_bytes());
        for parent in &parents {
            history.update(&parent.0);
        }
        let mut content = blake3::Hasher::new();
        content.update(b"RAVEL\0PROJECT-SOURCE-CONTENT\0");
        content.update(&1u16.to_le_bytes());
        history.update(&(pins.len() as u32).to_le_bytes());
        content.update(&(pins.len() as u32).to_le_bytes());
        for pin in &pins {
            history.update(pin.component.as_bytes());
            history.update(pin.repository.as_bytes());
            history.update(&pin.commit.0);
        }
        let mounts: BTreeMap<_, _> = model
            .components
            .iter()
            .map(|c| (c.id, c.mount.as_str()))
            .collect();
        let mut logical: Vec<_> = model.components.iter().zip(&pins).collect();
        logical.sort_by(|(a, _), (b, _)| a.mount.cmp(&b.mount));
        for (component, pin) in logical {
            field(&mut content, &component.mount);
            field(&mut content, &component.role);
            content.update(&pin.tree.0);
            let mut requires: Vec<_> = component.requires.iter().map(|id| mounts[id]).collect();
            requires.sort_unstable();
            content.update(&(requires.len() as u32).to_le_bytes());
            for mount in requires {
                field(&mut content, mount);
            }
            optional(&mut content, component.pipeline.as_deref());
            optional(&mut content, component.deployment.as_deref());
        }
        Ok(Self {
            id: ObjectId(*history.finalize().as_bytes()),
            content: ObjectId(*content.finalize().as_bytes()),
            project: model.id,
            manifest: manifest.id,
            parents,
            pins,
        })
    }
}

fn field(hash: &mut blake3::Hasher, value: &str) {
    hash.update(&(value.len() as u32).to_le_bytes());
    hash.update(value.as_bytes());
}
fn optional(hash: &mut blake3::Hasher, value: Option<&str>) {
    hash.update(&[u8::from(value.is_some())]);
    if let Some(value) = value {
        field(hash, value);
    }
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
