//! Differences in committed Project configuration, independent of native pins.
use crate::{project::ManifestVersion, project_manifest::Component};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ManifestDelta {
    pub before: String,
    pub after: String,
    pub project_fields: Vec<&'static str>,
    pub components: Vec<ManifestComponentDelta>,
}

#[derive(Debug, Serialize)]
pub struct ManifestComponentDelta {
    pub component: Uuid,
    pub kind: &'static str,
    pub fields: Vec<&'static str>,
    pub before_mount: Option<String>,
    pub after_mount: Option<String>,
}

pub(crate) fn describe_manifest_change(
    before: &ManifestVersion,
    after: &ManifestVersion,
) -> ManifestDelta {
    let mut project_fields = Vec::new();
    if before.manifest.name != after.manifest.name {
        project_fields.push("name");
    }
    if before.manifest.required_pipeline != after.manifest.required_pipeline {
        project_fields.push("required_pipeline");
    }
    fn by_id(input: &[Component]) -> BTreeMap<Uuid, &Component> {
        input.iter().map(|row| (row.id, row)).collect()
    }
    let old = by_id(&before.manifest.components);
    let new = by_id(&after.manifest.components);
    let keys: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
    let components = keys
        .into_iter()
        .filter_map(|component| {
            let (a, b) = (old.get(&component).copied(), new.get(&component).copied());
            let (kind, fields) = match (a, b) {
                (Some(a), Some(b)) if a == b => return None,
                (Some(a), Some(b)) => {
                    let pairs = [
                        ("repository", a.repository != b.repository),
                        ("name", a.name != b.name),
                        ("mount", a.mount != b.mount),
                        ("role", a.role != b.role),
                        ("requires", a.requires != b.requires),
                        ("pipeline", a.pipeline != b.pipeline),
                        ("deployment", a.deployment != b.deployment),
                    ];
                    (
                        "modified",
                        pairs
                            .into_iter()
                            .filter_map(|(key, diff)| diff.then_some(key))
                            .collect(),
                    )
                }
                (Some(_), None) => ("removed", Vec::new()),
                (None, Some(_)) => ("added", Vec::new()),
                (None, None) => return None,
            };
            Some(ManifestComponentDelta {
                component,
                kind,
                fields,
                before_mount: a.map(|row| row.mount.clone()),
                after_mount: b.map(|row| row.mount.clone()),
            })
        })
        .collect();
    ManifestDelta {
        before: before.id.to_string(),
        after: after.id.to_string(),
        project_fields,
        components,
    }
}
