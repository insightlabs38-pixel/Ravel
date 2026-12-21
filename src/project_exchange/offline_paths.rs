//! Recover exactly selected files from a raw or compact Project bundle.
//! Framing is an index hint, never object or Snapshot authority.
use super::*;

mod compact;

use crate::{
    format::MetadataObject,
    object::{blob_hasher, object_hasher},
};
use std::{
    cell::RefCell,
    io::{Seek, SeekFrom},
};

const RECORD_HEADER: u64 = 41;
const FOOTER_SIZE: u64 = 32;

pub struct ArchivePathSelection<'a> {
    pub project: Uuid,
    pub snapshot: ObjectId,
    pub component: &'a str,
    pub paths: &'a [RepoPath],
    /// Admit the selected wire bodies actually read and verified.
    pub byte_budget: Option<u64>,
    /// Bound scanned record headers, including those of earlier repositories.
    pub object_budget: Option<usize>,
    /// Compact only: independent upper bound on decoded bytes per pass.
    pub decode_byte_budget: Option<u64>,
    /// Compact only: limit retained canonical metadata for planning.
    pub metadata_budget: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ProjectArchivePathExport {
    pub selection: ComponentPathExport,
    pub scanned_records: usize,
    pub skipped_earlier_repository_bytes: u64,
    pub verified_payload_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoded_compact_bytes: Option<u64>,
    pub full_archive_verified: bool,
}

#[derive(Clone, Copy)]
struct Span {
    kind: Kind,
    at: u64,
    len: u64,
}

struct IndexedArchive {
    file: File,
    spans: BTreeMap<ObjectId, Span>,
    scanned_records: usize,
    skipped_earlier_repository_bytes: u64,
    verified_payload_bytes: u64,
    byte_budget: u64,
}

impl IndexedArchive {
    fn selected(
        mut file: File,
        repositories: impl IntoIterator<Item = Uuid>,
        selected: Uuid,
        count_budget: usize,
        byte_budget: u64,
    ) -> io::Result<Self> {
        let end = file
            .metadata()?
            .len()
            .checked_sub(FOOTER_SIZE)
            .ok_or_else(|| invalid("raw Project archive has no footer space"))?;
        let mut at = file.stream_position()?;
        let mut scanned = 0;
        let mut skipped = 0u64;
        let mut spans = BTreeMap::new();
        for repository in repositories {
            at = advance(at, 20, end)?;
            let header: [u8; 20] = read(&mut file)?;
            let id = Uuid::from_bytes(header[..16].try_into().map_err(io::Error::other)?);
            if id != repository {
                return Err(invalid(
                    "Project bundle repository records are missing or unordered",
                ));
            }
            let count =
                u32::from_le_bytes(header[16..].try_into().map_err(io::Error::other)?) as usize;
            scanned = admit_objects(scanned, count, count_budget)?;
            if (count as u64) > (end - at) / RECORD_HEADER {
                return Err(invalid("raw Project archive has incomplete record headers"));
            }
            let is_selected = repository == selected;
            let mut last = None;
            for _ in 0..count {
                at = advance(at, RECORD_HEADER, end)?;
                let row: [u8; RECORD_HEADER as usize] = read(&mut file)?;
                let id = ObjectId(row[..32].try_into().map_err(io::Error::other)?);
                let kind = Kind::try_from(row[32]).map_err(io::Error::other)?;
                let len = u64::from_le_bytes(row[33..].try_into().map_err(io::Error::other)?);
                if last.is_some_and(|previous| id <= previous) {
                    return Err(invalid("bundle object order is not strictly canonical"));
                }
                last = Some(id);
                let span = Span { kind, at, len };
                at = advance(at, len, end)?;
                if is_selected {
                    spans.insert(id, span);
                } else {
                    // The spans are disjoint within the checked file length.
                    skipped += len;
                }
                file.seek(SeekFrom::Start(at))?;
            }
            if is_selected {
                return Ok(Self {
                    file,
                    spans,
                    scanned_records: scanned,
                    skipped_earlier_repository_bytes: skipped,
                    verified_payload_bytes: 0,
                    byte_budget,
                });
            }
        }
        Err(invalid(
            "Project archive lacks the selected repository section",
        ))
    }

    fn body(&mut self, id: ObjectId, kind: Kind) -> io::Result<(impl Read + '_, u64)> {
        let span = self
            .spans
            .get(&id)
            .filter(|span| span.kind == kind)
            .ok_or_else(|| invalid("Project archive lacks an exact selected typed object"))?;
        if kind != Kind::Blob && span.len > bundle::MAX_METADATA {
            return Err(invalid("selected archive metadata exceeds decoded limit"));
        }
        self.verified_payload_bytes = self
            .verified_payload_bytes
            .checked_add(span.len)
            .filter(|&bytes| bytes <= self.byte_budget)
            .ok_or_else(|| invalid("selected archive bodies exceed the approved byte budget"))?;
        self.file.seek(SeekFrom::Start(span.at))?;
        Ok(((&mut self.file).take(span.len), span.len))
    }

    fn metadata(&mut self, id: ObjectId, kind: Kind) -> io::Result<MetadataObject> {
        let (mut body, len) = self.body(id, kind)?;
        let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
        body.read_exact(&mut bytes)?;
        decode_exact_metadata(id, kind, &bytes)
    }

    fn copy_blob(&mut self, id: ObjectId, out: &mut File) -> io::Result<()> {
        let (mut body, len) = self.body(id, Kind::Blob)?;
        copy_exact_blob(&mut body, out, id, len)
    }
}

fn decode_exact_metadata(id: ObjectId, kind: Kind, bytes: &[u8]) -> io::Result<MetadataObject> {
    let mut digest = object_hasher(kind as u8, bytes.len() as u64);
    digest.update(bytes);
    if digest.finalize().as_bytes() != &id.0 {
        return Err(invalid(
            "selected archive metadata differs from its identity",
        ));
    }
    let value = MetadataObject::decode(kind, bytes).map_err(io::Error::other)?;
    if value.canonical().map_err(io::Error::other)? != bytes {
        return Err(invalid("selected archive metadata is not canonical"));
    }
    Ok(value)
}

fn copy_exact_blob(
    body: &mut impl Read,
    out: &mut impl Write,
    id: ObjectId,
    len: u64,
) -> io::Result<()> {
    let mut digest = blob_hasher(len);
    let mut remaining = len;
    let mut buffer = vec![0u8; 64 << 10];
    while remaining != 0 {
        let size = remaining.min(buffer.len() as u64) as usize;
        body.read_exact(&mut buffer[..size])?;
        out.write_all(&buffer[..size])?;
        digest.update(&buffer[..size]);
        remaining -= size as u64;
    }
    if digest.finalize().as_bytes() != &id.0 {
        return Err(invalid("selected archive Blob differs from its identity"));
    }
    Ok(())
}

fn advance(at: u64, count: u64, end: u64) -> io::Result<u64> {
    at.checked_add(count)
        .filter(|&next| next <= end)
        .ok_or_else(|| invalid("raw Project archive record exceeds file bounds"))
}

/// Materialize exact paths at an independently supplied Snapshot. Owner,
/// Commit, Tree and selected bytes are verified; other history and the
/// whole-archive footer are intentionally not checked.
pub fn export_archive_paths(
    input: &Path,
    into: &Path,
    request: ArchivePathSelection<'_>,
) -> io::Result<ProjectArchivePathExport> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "archive path recovery requires atomic directory publication",
        ));
    }
    if request.paths.is_empty() {
        return Err(invalid("select at least one exact archive path"));
    }
    let file = crate::io::open_regular_nofollow(input)?;
    let count_budget = ProjectArchiveBudget {
        payload_bytes: None,
        objects: request.object_budget,
    }
    .objects()?;
    let limits =
        bundle::compact::Limits::with_wire_budget(request.decode_byte_budget.unwrap_or(MAX_WIRE))?;
    let mut file = match bundle::compact::Input::open(file.try_clone()?, limits)? {
        bundle::compact::Input::Raw(file) => file,
        bundle::compact::Input::Compact(_) => {
            return compact::recover(file, into, request, count_budget, limits);
        }
    };
    if request.decode_byte_budget.is_some() || request.metadata_budget.is_some() {
        return Err(invalid(
            "archive decode and metadata budgets are for compact input",
        ));
    }
    let (component, repositories) = path_scope(&mut file, &request)?;
    let data = RefCell::new(IndexedArchive::selected(
        file,
        repositories,
        component.repository,
        count_budget,
        request.byte_budget.unwrap_or(bundle::MAX_BYTES),
    )?);
    let exported = export_banked_component_paths(
        component,
        request.paths,
        into,
        |id, kind| data.borrow_mut().metadata(id, kind),
        |id, out| data.borrow_mut().copy_blob(id, out),
    )?;
    let indexed = data.into_inner();
    Ok(ProjectArchivePathExport {
        selection: exported,
        scanned_records: indexed.scanned_records,
        skipped_earlier_repository_bytes: indexed.skipped_earlier_repository_bytes,
        verified_payload_bytes: indexed.verified_payload_bytes,
        decoded_compact_bytes: None,
        full_archive_verified: false,
    })
}

fn path_scope(
    input: &mut impl Read,
    request: &ArchivePathSelection<'_>,
) -> io::Result<(SelectedComponent, Vec<Uuid>)> {
    let (selection, _) = parse_archive_prefix(input, None)?;
    if selection.project != request.project {
        return Err(invalid(
            "Project archive differs from the expected Project identity",
        ));
    }
    let head = selection
        .snapshots
        .iter()
        .find(|snapshot| snapshot.id == request.snapshot)
        .ok_or_else(|| invalid("expected exact Snapshot is not present in the Project archive"))?;
    let component = select_archive_component(&selection, head, request.component)?;
    let repositories = selection.roots()?.into_keys().collect();
    Ok((component, repositories))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, selector::Revision};
    use std::process::Command;

    fn commit(repo: &Repository, path: &Path, contents: &[u8]) -> ObjectId {
        fs::write(path.join("sample"), contents).unwrap();
        repo.stage_files(vec!["sample".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"sample".to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn archived_path_recovery_child() {
        let Some(root) = std::env::var_os("RAVEL_ARCHIVED_PATH_CUT_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let archive = root.join("named");
        let observed = inspect_project_archive(&archive).unwrap();
        export_archive_paths(
            &archive,
            &root.join("cut-result"),
            ArchivePathSelection {
                project: observed.project,
                snapshot: observed.snapshot.parse().unwrap(),
                component: "app",
                paths: &["sample".parse().unwrap()],
                byte_budget: None,
                object_budget: None,
                decode_byte_budget: None,
                metadata_budget: None,
            },
        )
        .unwrap();
        panic!("cut did not run");
    }

    #[test]
    fn archived_path_recovery_checks_exact_old_pins_without_siblings_or_publication_on_failure() {
        let fixture = tempfile::tempdir().unwrap();
        let at = fixture.path();
        let project_root = at.join("project");
        fs::create_dir(&project_root).unwrap();
        let project = Project::initialize(&project_root, "archive-paths").unwrap();
        let mut owners = Vec::new();
        let body = b"exact historical content";
        for name in ["app", "other"] {
            let root = at.join(name);
            fs::create_dir(&root).unwrap();
            let repo = Repository::initialize(&root).unwrap();
            let sample: &[u8] = if name == "app" {
                body
            } else {
                b"independent sibling content"
            };
            fs::write(root.join("copy"), sample).unwrap();
            repo.stage_files(vec!["copy".parse().unwrap()]).unwrap();
            let head = commit(&repo, &root, sample);
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
            owners.push((root, repo, head));
        }
        let main = "main".parse().unwrap();
        let first = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(first.operation).unwrap();
        let (root, repo, app_head) = &owners[0];
        let new = commit(repo, root, b"later content");
        assert_ne!(new, *app_head);
        let next = project
            .prepare_snapshot(
                &main,
                Some(first.id),
                &BTreeMap::from([("app".to_owned(), Revision::Commit(new))]),
            )
            .unwrap();
        let next = project.resume_snapshot(next.operation).unwrap();
        let named = at.join("named");
        let raw = at.join("snapshot");
        let compact = at.join("compact");
        project.write_ref_bundle(&main, &named).unwrap();
        project
            .write_snapshot_bundle(&SnapshotSelector::Id(first.id), &raw)
            .unwrap();
        project
            .write_ref_bundle_with_budget(&main, &compact, true, None)
            .unwrap();
        drop(project);
        drop(owners);
        for name in ["project", "app", "other"] {
            fs::rename(at.join(name), at.join(format!("{name}-offline"))).unwrap();
        }

        let request = |component, snapshot, byte_budget, object_budget| ArchivePathSelection {
            project: first.project,
            snapshot,
            component,
            paths: &PATH[..],
            byte_budget,
            object_budget,
            decode_byte_budget: None,
            metadata_budget: None,
        };
        let out = at.join("out");
        let proof =
            export_archive_paths(&named, &out, request("app", first.id, None, None)).unwrap();
        assert_eq!(proof.selection.snapshot, first.id.to_string());
        assert!(!proof.full_archive_verified);
        assert_eq!(fs::read(out.join("sample")).unwrap(), body);
        assert!(!out.join(".ravel").exists());
        let exact = Some(proof.verified_payload_bytes);
        let scans = Some(proof.scanned_records);
        let raw_out = at.join("raw-out");
        export_archive_paths(&raw, &raw_out, request("app", first.id, exact, scans)).unwrap();
        assert_eq!(fs::read(raw_out.join("sample")).unwrap(), body);
        let compact_output = at.join("compact-output");
        let compact_proof = export_archive_paths(
            &compact,
            &compact_output,
            request("app", first.id, exact, scans),
        )
        .unwrap();
        assert_eq!(fs::read(compact_output.join("sample")).unwrap(), body);
        assert!(compact_proof.verified_payload_bytes <= proof.verified_payload_bytes);
        assert!(
            compact_proof.decoded_compact_bytes.unwrap() > compact_proof.verified_payload_bytes
        );
        let refusal = at.join("refusal");
        let short_decode = ArchivePathSelection {
            decode_byte_budget: Some(128),
            ..request("app", first.id, exact, scans)
        };
        assert!(export_archive_paths(&compact, &refusal, short_decode).is_err());
        let short_metadata = ArchivePathSelection {
            metadata_budget: Some(1),
            ..request("app", first.id, exact, scans)
        };
        assert!(export_archive_paths(&compact, &refusal, short_metadata).is_err());
        let two_copies = ["sample".parse().unwrap(), "copy".parse().unwrap()];
        assert!(
            export_archive_paths(
                &compact,
                &refusal,
                ArchivePathSelection {
                    paths: &two_copies,
                    ..request("app", first.id, exact, scans)
                }
            )
            .is_err()
        );
        assert!(!refusal.exists());
        let two = export_archive_paths(
            &compact,
            &refusal,
            ArchivePathSelection {
                paths: &two_copies,
                ..request("app", first.id, None, scans)
            },
        )
        .unwrap();
        assert_eq!(
            two.verified_payload_bytes,
            compact_proof.verified_payload_bytes
        );
        assert_eq!(fs::read(refusal.join("copy")).unwrap(), body);
        assert_eq!(fs::read(refusal.join("sample")).unwrap(), body);
        fs::remove_dir_all(&refusal).unwrap();

        for (input, snapshot, bytes, records) in [
            (&named, ObjectId([1; 32]), exact, scans),
            (
                &named,
                first.id,
                Some(proof.verified_payload_bytes - 1),
                scans,
            ),
            (&named, first.id, exact, Some(proof.scanned_records - 1)),
            (&raw, next.id, exact, scans),
        ] {
            assert!(
                export_archive_paths(input, &refusal, request("app", snapshot, bytes, records))
                    .is_err()
            );
            assert!(!refusal.exists());
        }
        assert!(export_archive_paths(&named, &out, request("app", next.id, None, None)).is_err());
        assert_eq!(fs::read(out.join("sample")).unwrap(), body);

        let mutable = |needle: &[u8], label: &str| {
            let path = at.join(label);
            let mut bytes = fs::read(&named).unwrap();
            let start = bytes
                .windows(needle.len())
                .position(|span| span == needle)
                .unwrap();
            bytes[start] ^= 1;
            fs::write(&path, bytes).unwrap();
            path
        };
        let unrelated = mutable(b"independent sibling content", "unrelated");
        export_archive_paths(&unrelated, &refusal, request("app", first.id, exact, scans)).unwrap();
        assert_eq!(fs::read(refusal.join("sample")).unwrap(), body);
        assert!(
            check_project_archive_streamed(&unrelated, ProjectArchiveBudget::default(), None)
                .is_err()
        );
        fs::remove_dir_all(&refusal).unwrap();

        let chosen = mutable(body, "changed-selected");
        assert!(
            export_archive_paths(&chosen, &refusal, request("app", first.id, exact, scans))
                .is_err()
        );
        assert!(!refusal.exists());

        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::offline_paths::tests::archived_path_recovery_child",
            ])
            .env("RAVEL_ARCHIVED_PATH_CUT_ROOT", at)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-directory")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        let result = at.join("cut-result");
        assert!(!result.exists());
        export_archive_paths(&named, &result, request("app", next.id, None, None)).unwrap();
        assert_eq!(fs::read(result.join("sample")).unwrap(), b"later content");
    }

    static PATH: std::sync::LazyLock<[RepoPath; 1]> =
        std::sync::LazyLock::new(|| ["sample".parse().unwrap()]);
}
