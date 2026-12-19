//! Portable exchange of one published Project Snapshot and its ancestor spine.
//! No workstation paths, runtime runs, or uncommitted bytes enter the archive.
use crate::{
    bundle::{self, HashReader, HashWriter},
    history::load_commit,
    object::ObjectId,
    project::{METADATA, ManifestVersion, Project},
    project_manifest::Manifest,
    refs::BranchName,
    repository::Repository,
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, bound_repository},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-PROJECT-BUNDLE\x01";
const MAX_HEADER: usize = 16 << 20;
const MAX_OBJECTS: usize = 1_000_000;
const MAX_REPOSITORIES: usize = 1024;

#[derive(Debug, Serialize)]
pub struct ProjectExchangeReceipt {
    pub project: Uuid,
    pub snapshot: String,
    pub snapshots: usize,
    pub repositories: usize,
    pub objects: usize,
    pub object_bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    project: Uuid,
    manifests: BTreeMap<String, String>,
    snapshots: Vec<SnapshotRow>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotRow {
    id: String,
    content: String,
    manifest: String,
    pins: Vec<PinRow>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinRow {
    component: Uuid,
    repository: Uuid,
    commit: String,
    tree: String,
}

struct NativeGroup {
    component: Uuid,
    trees: BTreeMap<ObjectId, ObjectId>,
}
impl NativeGroup {
    fn verify(&self, repo: &Repository) -> io::Result<()> {
        for (&commit, &tree) in &self.trees {
            if load_commit(repo, commit)?.root != tree {
                return Err(invalid("Project bundle pin/tree disagreement"));
            }
        }
        Ok(())
    }
    fn closure(&self, repo: &Repository) -> io::Result<BTreeMap<ObjectId, crate::format::Kind>> {
        bundle::closure_many(repo, &self.trees.keys().copied().collect::<Vec<_>>())
    }
}

struct Selection {
    project: Uuid,
    manifests: BTreeMap<ObjectId, ManifestVersion>,
    snapshots: Vec<Snapshot>,
}

impl Project {
    pub fn write_snapshot_bundle(
        &self,
        snapshot: &SnapshotSelector,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        let (snapshots, manifests, bindings) = self.exchange_selection(snapshot)?;
        let input = Selection {
            project: self.info().id,
            manifests,
            snapshots,
        };
        let repos = input.roots()?;
        let encoded = serde_json::to_vec(&input.header()?).map_err(io::Error::other)?;
        if encoded.len() > MAX_HEADER {
            return Err(invalid("Project exchange manifest exceeds its byte limit"));
        }
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staging = tempfile::NamedTempFile::new_in(parent)?;
        let mut out = HashWriter::new(staging.as_file_mut());
        out.write_all(MAGIC)?;
        out.write_all(&(encoded.len() as u32).to_le_bytes())?;
        out.write_all(&encoded)?;
        let mut bytes = 0;
        let mut objects = 0;
        for (repository, group) in &repos {
            let repo = bound_repository(&bindings, group.component, *repository)?;
            group.verify(&repo)?;
            let members = group.closure(&repo)?;
            objects = budget(objects, members.len())?;
            out.write_all(repository.as_bytes())?;
            out.write_all(&(members.len() as u32).to_le_bytes())?;
            bundle::write_records(&repo, &members, &mut out, &mut bytes)?;
        }
        let digest = out.hash.finalize();
        staging.as_file_mut().write_all(digest.as_bytes())?;
        staging.as_file().sync_all()?;
        staging.persist_noclobber(into).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        input.receipt(repos.len(), objects, bytes)
    }
}

pub fn restore_snapshot_bundle(
    input: &Path,
    into: &Path,
    reference: &BranchName,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with(input, into, reference, None, || {})
}

#[cfg(feature = "s3")]
pub(crate) fn restore_bound_snapshot(
    input: &Path,
    into: &Path,
    reference: &BranchName,
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<ProjectExchangeReceipt> {
    restore_with(input, into, reference, Some((project, snapshot)), || {})
}

fn restore_with(
    input: &Path,
    into: &Path,
    reference: &BranchName,
    expected_identity: Option<(Uuid, ObjectId)>,
    before_ready: impl FnOnce(),
) -> io::Result<ProjectExchangeReceipt> {
    if !fs::symlink_metadata(input)?.is_file() {
        return Err(invalid("Project exchange input is not an ordinary file"));
    }
    let mut reader = HashReader::new(File::open(input)?);
    let mut magic = vec![0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(invalid("not a supported Project exchange bundle"));
    }
    let length = u32::from_le_bytes(read(&mut reader)?) as usize;
    if length == 0 || length > MAX_HEADER {
        return Err(invalid("invalid Project bundle header length"));
    }
    let mut data = vec![0; length];
    reader.read_exact(&mut data)?;
    let wire: Header = serde_json::from_slice(&data).map_err(io::Error::other)?;
    let input = Selection::parse(wire)?;
    if serde_json::to_vec(&input.header()?).map_err(io::Error::other)? != data {
        return Err(invalid("Project bundle header is not canonical"));
    }
    let expected = input.roots()?;
    let head = input
        .snapshots
        .last()
        .ok_or_else(|| invalid("missing Snapshot"))?;
    if expected_identity.is_some_and(|identity| identity != (input.project, head.id)) {
        return Err(invalid(
            "Project bundle does not match the selected remote identity",
        ));
    }
    let current = input
        .manifests
        .get(&head.manifest)
        .ok_or_else(|| invalid("missing current manifest"))?;
    fs::create_dir(into)?;
    let project = Project::initialize_as(into, &current.manifest.name, Some(input.project))?;
    let area = project.info().root.join(METADATA).join("repositories");
    fs::create_dir(&area)?;
    let mut repositories = BTreeMap::new();
    let mut bytes = 0;
    let mut objects = 0;
    for (repository, group) in expected {
        let checkpoint = Uuid::from_bytes(read(&mut reader)?);
        if checkpoint != repository {
            return Err(invalid(
                "Project bundle repository records are missing or unordered",
            ));
        }
        let count = u32::from_le_bytes(read(&mut reader)?) as usize;
        objects = budget(objects, count)?;
        let location = area.join(repository.to_string());
        fs::create_dir(&location)?;
        let repo = Repository::initialize_as(&location, Some(repository))?;
        let actual = bundle::read_records(&repo, count, &mut reader, &mut bytes)?;
        if actual != group.closure(&repo)? {
            return Err(invalid(
                "Project bundle members differ from the exact repository closure",
            ));
        }
        group.verify(&repo)?;
        repositories.insert(repository, repo);
    }
    let digest = reader.hash.finalize();
    let footer = read::<32>(&mut reader.source)?;
    let mut trailing = [0];
    if digest.as_bytes() != &footer || reader.source.read(&mut trailing)? != 0 {
        return Err(invalid(
            "Project bundle checksum mismatch or trailing bytes",
        ));
    }
    project.install_exchange(reference, &input.snapshots, &input.manifests, &repositories)?;
    #[cfg(unix)]
    {
        File::open(&area)?.sync_all()?;
        File::open(project.info().root.join(METADATA))?.sync_all()?;
    }
    before_ready();
    project.mark_ready()?;
    #[cfg(unix)]
    {
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()?;
    }
    input.receipt(repositories.len(), objects, bytes)
}

impl Selection {
    fn header(&self) -> io::Result<Header> {
        Ok(Header {
            project: self.project,
            manifests: self
                .manifests
                .iter()
                .map(|(id, v)| Ok((id.to_string(), v.manifest.canonical_toml()?)))
                .collect::<io::Result<_>>()?,
            snapshots: self
                .snapshots
                .iter()
                .map(|snap| SnapshotRow {
                    id: snap.id.to_string(),
                    content: snap.content.to_string(),
                    manifest: snap.manifest.to_string(),
                    pins: snap
                        .pins
                        .iter()
                        .map(|p| PinRow {
                            component: p.component,
                            repository: p.repository,
                            commit: p.commit.to_string(),
                            tree: p.tree.to_string(),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    fn parse(header: Header) -> io::Result<Self> {
        if header.project.is_nil()
            || header.snapshots.is_empty()
            || header.snapshots.len() > 4096
            || header.manifests.len() > header.snapshots.len()
        {
            return Err(invalid("invalid Project bundle identity or Snapshot count"));
        }
        let mut manifests = BTreeMap::new();
        for (id, text) in header.manifests {
            let id = object(&id)?;
            let manifest = Manifest::parse(&text)?;
            if manifest.identity()? != id || manifest.id != header.project {
                return Err(invalid(
                    "Project bundle manifest does not match its identity",
                ));
            }
            manifests.insert(id, ManifestVersion { id, manifest });
        }
        let mut snapshots = Vec::new();
        let mut previous = None;
        let mut used = BTreeSet::new();
        let mut pin_count = 0usize;
        for row in header.snapshots {
            let id = object(&row.manifest)?;
            let manifest = manifests
                .get(&id)
                .ok_or_else(|| invalid("missing Project bundle manifest"))?;
            used.insert(id);
            pin_count += row.pins.len();
            if pin_count > 65_536 {
                return Err(invalid("Project bundle exceeds 65536 pins"));
            }
            let pins = row
                .pins
                .into_iter()
                .map(|p| {
                    Ok(Pin {
                        component: p.component,
                        repository: p.repository,
                        commit: object(&p.commit)?,
                        tree: object(&p.tree)?,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            let snapshot = Snapshot::assemble(manifest, previous.into_iter().collect(), pins)?;
            if snapshot.id != object(&row.id)? || snapshot.content != object(&row.content)? {
                return Err(invalid("Project bundle Snapshot identity does not match"));
            }
            previous = Some(snapshot.id);
            snapshots.push(snapshot);
        }
        if used.len() != manifests.len() {
            return Err(invalid("Project bundle contains unused manifests"));
        }
        Ok(Self {
            project: header.project,
            manifests,
            snapshots,
        })
    }

    fn roots(&self) -> io::Result<BTreeMap<Uuid, NativeGroup>> {
        let mut repos = BTreeMap::new();
        // Prefer the current component binding where a repository was
        // removed and later re-added with a new component UUID.
        for pin in self.snapshots.iter().rev().flat_map(|s| &s.pins) {
            let group = repos.entry(pin.repository).or_insert_with(|| NativeGroup {
                component: pin.component,
                trees: BTreeMap::new(),
            });
            match group.trees.entry(pin.commit) {
                Entry::Vacant(entry) => {
                    entry.insert(pin.tree);
                }
                Entry::Occupied(entry) if *entry.get() != pin.tree => {
                    return Err(invalid(
                        "one Project commit claims different tree identities",
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        if repos.len() > MAX_REPOSITORIES {
            return Err(invalid("Project bundle exceeds repository budget"));
        }
        Ok(repos)
    }

    fn receipt(
        &self,
        repositories: usize,
        objects: usize,
        object_bytes: u64,
    ) -> io::Result<ProjectExchangeReceipt> {
        let head = self
            .snapshots
            .last()
            .ok_or_else(|| invalid("missing Snapshot"))?;
        Ok(ProjectExchangeReceipt {
            project: self.project,
            snapshot: head.id.to_string(),
            snapshots: self.snapshots.len(),
            repositories,
            objects,
            object_bytes,
        })
    }
}

fn read<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn budget(current: usize, added: usize) -> io::Result<usize> {
    current
        .checked_add(added)
        .filter(|n| *n <= MAX_OBJECTS)
        .ok_or_else(|| invalid("Project exchange exceeds object budget"))
}
fn object(text: &str) -> io::Result<ObjectId> {
    text.parse().map_err(io::Error::other)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn project_restore_cut_child() {
        let Some(bundle) = std::env::var_os("RAVEL_RESTORE_CUT_BUNDLE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_RESTORE_CUT_INTO").unwrap();
        restore_with(
            Path::new(&bundle),
            Path::new(&into),
            &"main".parse().unwrap(),
            None,
            || {
                std::process::exit(71);
            },
        )
        .unwrap();
        panic!("restore did not reach the cut point");
    }

    #[test]
    fn killed_after_database_commit_cannot_expose_an_unpublished_project() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let p = Project::initialize(&root, "cut").unwrap();
        let branch = "main".parse().unwrap();
        let intent = p.prepare_snapshot(&branch, None, &BTreeMap::new()).unwrap();
        let published = p.resume_snapshot(intent.operation).unwrap();
        let bundle = t.path().join("cut.ravel");
        p.write_snapshot_bundle(&SnapshotSelector::Id(published.id), &bundle)
            .unwrap();
        let cut = t.path().join("interrupted");
        let exit = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::tests::project_restore_cut_child",
            ])
            .env("RAVEL_RESTORE_CUT_BUNDLE", &bundle)
            .env("RAVEL_RESTORE_CUT_INTO", &cut)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(71));
        assert!(!cut.join(METADATA).join("READY").exists());
        assert!(Project::open(&cut).is_err());
        assert!(Project::initialize(&cut, "cut").is_err());
        let clean = t.path().join("clean");
        restore_snapshot_bundle(&bundle, &clean, &branch).unwrap();
        assert_eq!(
            Project::open(&clean)
                .unwrap()
                .snapshot_ref(&branch)
                .unwrap(),
            Some(published.id)
        );
    }
}
