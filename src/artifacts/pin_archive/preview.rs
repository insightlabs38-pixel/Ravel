//! Serve only selected checked service outputs from an exact portable backup.
//! A preview is deliberately not a replay of the original runtime or release.
use super::*;
use crate::preview::{MAX_SITE, SpooledStaticSite};
use std::net::TcpListener;

#[derive(Debug, Serialize)]
pub struct RolloutArtifactPreviewProof {
    pub backup: String,
    pub rollout: RolloutArtifactOrigin,
    pub services: Vec<String>,
    pub logical_bytes: u64,
    pub distinct_spool_bytes: u64,
    pub source_verified: bool,
}

pub struct RolloutArtifactPreview {
    pub proof: RolloutArtifactPreviewProof,
    site: SpooledStaticSite,
}

impl RolloutArtifactPreview {
    pub fn serve(&mut self, listener: TcpListener, limit: Option<usize>) -> io::Result<()> {
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "rollout backup previews require a loopback listener",
            ));
        }
        self.site.serve(listener, limit)
    }
}

/// Materialize just the named routes into a private verified spool before
/// any listener is opened. Unselected output bodies are never decoded.
pub fn preview_rollout_artifact_backup(
    path: &Path,
    expected: ObjectId,
    services: &[String],
    budget: Option<u64>,
) -> io::Result<RolloutArtifactPreview> {
    let (manifest, wire, directory) = open_archive(path)?;
    require_backup_id(&wire, Some(expected))?;
    let ids = manifest.inventory(u64::MAX)?;
    let origin = manifest
        .rollout
        .ok_or_else(|| invalid("artifact backup does not record a Project rollout"))?;
    if services.is_empty() {
        return Err(invalid("select at least one exact backed-up service"));
    }
    let mut routes = BTreeMap::<String, ObjectId>::new();
    for name in services {
        let raw = manifest
            .pins
            .get(name)
            .ok_or_else(|| invalid("selected service is absent from the rollout backup"))?;
        let artifact = raw.parse().map_err(io::Error::other)?;
        if routes.insert(name.clone(), artifact).is_some() {
            return Err(invalid("rollout backup preview repeats a service"));
        }
    }

    let mut pack = None;
    let (site, logical_bytes, distinct_spool_bytes) = SpooledStaticSite::compose_archived(
        routes
            .iter()
            .map(|(name, &artifact)| (name.clone(), artifact)),
        budget.unwrap_or(MAX_SITE),
        |id| {
            manifest
                .artifacts
                .get(&id.to_string())
                .cloned()
                .ok_or_else(|| {
                    invalid("selected rollout service has no matching artifact manifest")
                })
        },
        |_, entry, target| {
            if pack.is_none() {
                let mut opened = BlobPack::open_inventory(open_record(&directory, PAYLOAD)?)?;
                check_index(&mut opened, &ids)?;
                pack = Some(opened);
            }
            pack.as_mut()
                .ok_or_else(|| invalid("verified artifact pack is unavailable"))?
                .feed_record(
                    entry.blob.parse().map_err(io::Error::other)?,
                    |bytes, body| {
                        if bytes != entry.bytes || io::copy(body, target)? != bytes {
                            return Err(invalid(
                                "archived preview body differed from its manifest",
                            ));
                        }
                        Ok(())
                    },
                )
        },
    )?;
    Ok(RolloutArtifactPreview {
        proof: RolloutArtifactPreviewProof {
            backup: expected.to_string(),
            rollout: origin,
            services: routes.into_keys().collect(),
            logical_bytes,
            distinct_spool_bytes,
            source_verified: false,
        },
        site,
    })
}
