//! An exact historical static preview without any Project, Runtime, or
//! source-archive dependency. Only selected verified bodies reach the server.
use super::*;
use crate::preview::SpooledStaticSite;
use std::net::TcpListener;

#[derive(Debug, Serialize)]
pub struct ArchivePreviewProof {
    pub archive: String,
    pub services: Vec<String>,
    pub logical_bytes: u64,
    pub distinct_spool_bytes: u64,
    pub source_verified: bool,
}

pub struct ArchivePreview {
    pub proof: ArchivePreviewProof,
    site: SpooledStaticSite,
}

impl ArchivePreview {
    pub fn serve(&mut self, listener: TcpListener, requests: Option<usize>) -> io::Result<()> {
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "archive previews require a loopback listener",
            ));
        }
        self.site.serve(listener, requests)
    }
}

pub fn preview_static_generation_archive(
    archive: &Path,
    expected: ObjectId,
    chosen: &[String],
    budget: Option<u64>,
) -> io::Result<ArchivePreview> {
    let cap = Dir::open_ambient_dir(archive, ambient_authority())?;
    let (manifest, receipt) = read_archive_manifest(&cap, Some(expected), Some(u64::MAX))?;
    let wanted: BTreeSet<_> = chosen.iter().map(String::as_str).collect();
    if wanted.len() != chosen.len() {
        return invalid("archive preview repeats a selected service");
    }
    let mut selected = BTreeMap::<String, ObjectId>::new();
    for service in manifest
        .evidence
        .services
        .iter()
        .filter(|service| wanted.is_empty() || wanted.contains(service.name.as_str()))
    {
        let id = service.artifact.parse().map_err(io::Error::other)?;
        if selected.insert(service.name.clone(), id).is_some() {
            return invalid("archive preview repeats a selected service in its manifest");
        }
    }
    if selected.is_empty() || (!wanted.is_empty() && selected.len() != wanted.len()) {
        return invalid("archive preview does not contain every selected service");
    }
    let arts = manifest
        .artifacts
        .iter()
        .map(|artifact| {
            artifact
                .id
                .parse::<ObjectId>()
                .map(|id| (id, artifact))
                .map_err(io::Error::other)
        })
        .collect::<io::Result<BTreeMap<_, _>>>()?;
    let mut bank = None;
    let (site, logical_bytes, distinct_spool_bytes) = SpooledStaticSite::compose_archived(
        selected.iter().map(|(name, &id)| (name.clone(), id)),
        budget.unwrap_or(crate::preview::MAX_SITE),
        |id| {
            arts.get(&id)
                .map(|&a| a.clone())
                .ok_or_else(|| io::Error::other("verified archive service lost its artifact"))
        },
        |visible, entry, output| {
            let body = entry.blob.parse().map_err(io::Error::other)?;
            if manifest.body_bank {
                if bank.is_none() {
                    bank = Some(crate::restore::open_parent(cap.try_clone()?, BODY_BANK)?);
                }
                let bank = bank
                    .as_ref()
                    .ok_or_else(|| io::Error::other("archive body bank is unavailable"))?;
                return bank::copy(bank, body, entry.bytes, output);
            }
            let (route, _) = visible
                .split_once('/')
                .ok_or_else(|| io::Error::other("invalid archive preview route"))?;
            let artifact = selected
                .get(route)
                .ok_or_else(|| io::Error::other("verified route could not be resolved"))?;
            let path = format!("{OUTPUT_TREES}/{artifact}/{}", entry.path);
            let (parent, leaf) = path
                .rsplit_once('/')
                .ok_or_else(|| io::Error::other("invalid archived output path"))?;
            let parent = crate::restore::open_parent(cap.try_clone()?, parent)?;
            let file = ordinary_file(&parent, leaf)?;
            bank::copy_verified_body(file, body, entry.bytes, output)
        },
    )?;
    Ok(ArchivePreview {
        proof: ArchivePreviewProof {
            archive: receipt.id,
            services: selected.into_keys().collect(),
            logical_bytes,
            distinct_spool_bytes,
            source_verified: false,
        },
        site,
    })
}
