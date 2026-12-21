//! Read-only Git closure preflight, deliberately not a native round trip.
use super::{
    DEFAULT_STREAMED_GIT_BLOBS, DISPOSABLE_CHECK, GitId, GitKind, MAX_OBJECT_BYTES,
    git_children_profile, git_err, invalid, open_local, read_git_object, read_selected_source_refs,
};
use crate::refs::BranchName;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::Path,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitInspectionResult {
    MetadataChecksClear,
    UnsupportedGitMetadata,
    InspectionBudgetReached,
}

#[derive(Debug, Serialize)]
pub struct GitInspection {
    pub scope: &'static str,
    pub result: GitInspectionResult,
    pub native_import_verified: bool,
    pub algorithm: &'static str,
    pub head_branch: String,
    pub selected_refs: Vec<InspectedGitRef>,
    pub excluded_local_refs: usize,
    pub checked_objects: usize,
    pub checked_metadata_bytes: u64,
    pub blob_headers: usize,
    pub declared_blob_bytes: u64,
    #[serde(skip_serializing_if = "LargeBlobHeaders::is_empty")]
    pub large_blob_headers: LargeBlobHeaders,
    pub blocker: Option<GitSourceBlocker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blockers: Option<GitBlockerCensus>,
}

/// Logical sizes from headers, never a physical pack or body proof.
#[derive(Debug, Default, Serialize)]
pub struct LargeBlobHeaders {
    pub count: usize,
    pub declared_bytes: u64,
    pub packed_deltas: usize,
}

impl LargeBlobHeaders {
    fn is_empty(&self) -> bool {
        self.count == 0
    }
}

#[derive(Debug, Default, Serialize)]
pub struct GitBlockerCensus {
    pub complete: bool,
    pub categories: BTreeMap<&'static str, GitBlockerCount>,
}

#[derive(Debug, Serialize)]
pub struct GitBlockerCount {
    pub affected_objects: usize,
    pub first_object: String,
}

impl GitBlockerCensus {
    pub(super) fn observe(&mut self, category: &'static str, id: GitId) {
        self.categories
            .entry(category)
            .or_insert_with(|| GitBlockerCount {
                affected_objects: 0,
                first_object: id.to_string(),
            })
            .affected_objects += 1;
    }
}

#[derive(Debug, Serialize)]
pub struct InspectedGitRef {
    pub reference: String,
    pub tip: String,
}

#[derive(Debug, Serialize)]
pub struct GitSourceBlocker {
    pub object: String,
    pub kind: &'static str,
    pub reason: String,
}

pub fn inspect_source(source: &Path, branch: Option<&BranchName>) -> io::Result<GitInspection> {
    inspect_limited(
        source,
        branch,
        DISPOSABLE_CHECK.objects,
        512 << 20,
        false,
        false,
    )
}

/// Inspect whether the ordinary CLI migration profile can represent
/// metadata. This does not read full Blobs or verify a key's trust.
pub fn inspect_migration_metadata(
    source: &Path,
    branch: Option<&BranchName>,
) -> io::Result<GitInspection> {
    inspect_limited(
        source,
        branch,
        DISPOSABLE_CHECK.objects,
        512 << 20,
        false,
        cfg!(any(target_os = "linux", target_os = "macos", windows)),
    )
}

/// Count known translation blockers without importing, reading Blob bodies
/// or checking signatures. The report marks bounded partial observations.
pub fn inspect_source_blockers(
    source: &Path,
    branch: Option<&BranchName>,
) -> io::Result<GitInspection> {
    inspect_limited(
        source,
        branch,
        DISPOSABLE_CHECK.objects,
        512 << 20,
        true,
        false,
    )
}

fn inspect_limited(
    source: &Path,
    branch: Option<&BranchName>,
    max_objects: usize,
    max_metadata: u64,
    census: bool,
    preserve_metadata: bool,
) -> io::Result<GitInspection> {
    let mut git = open_local(source)?;
    git.object_cache_size(8 << 20);
    let (refs, excluded) = read_selected_source_refs(&git, branch)?;
    let mut pending = Vec::new();
    let mut report = GitInspection {
        scope: "git_metadata_only",
        result: GitInspectionResult::MetadataChecksClear,
        native_import_verified: false,
        algorithm: refs.algorithm.name(),
        head_branch: refs.head.as_str().to_owned(),
        selected_refs: Vec::new(),
        excluded_local_refs: excluded,
        checked_objects: 0,
        checked_metadata_bytes: 0,
        blob_headers: 0,
        declared_blob_bytes: 0,
        large_blob_headers: LargeBlobHeaders::default(),
        blocker: None,
        blockers: census.then(GitBlockerCensus::default),
    };
    for (name, &id) in &refs.branch {
        report.selected_refs.push(InspectedGitRef {
            reference: format!("refs/heads/{name}"),
            tip: id.to_string(),
        });
        pending.push((id, GitKind::Commit));
    }
    for (name, &id) in &refs.tag {
        let kind = git.find_header(id).map_err(git_err)?.kind();
        if !matches!(kind, GitKind::Commit | GitKind::Tag) {
            return Err(invalid("tag target is not a commit or annotation"));
        }
        report.selected_refs.push(InspectedGitRef {
            reference: format!("refs/tags/{name}"),
            tip: id.to_string(),
        });
        pending.push((id, kind));
    }

    pending.reverse();
    let mut seen = HashMap::<GitId, GitKind>::new();
    while let Some((id, expected)) = pending.pop() {
        if let Some(previous) = seen.get(&id) {
            if *previous != expected {
                return Err(invalid(
                    "one Git object is referenced with inconsistent kinds",
                ));
            }
            continue;
        }
        if seen.len() == max_objects {
            report.result = GitInspectionResult::InspectionBudgetReached;
            break;
        }
        seen.insert(id, expected);
        let header = git.find_header(id).map_err(git_err)?;
        if header.kind() != expected {
            return Err(invalid(
                "Git object has the wrong kind or exceeds the decoded size bound",
            ));
        }
        if header.size() > MAX_OBJECT_BYTES {
            if preserve_metadata && expected == GitKind::Blob {
                let large = &mut report.large_blob_headers;
                let Some(bytes) = large
                    .declared_bytes
                    .checked_add(header.size())
                    .filter(|&n| n <= DEFAULT_STREAMED_GIT_BLOBS)
                else {
                    report.result = GitInspectionResult::InspectionBudgetReached;
                    break;
                };
                large.count += 1;
                large.declared_bytes = bytes;
                large.packed_deltas +=
                    usize::from(header.num_deltas().is_some_and(|depth| depth > 0));
            } else {
                return Err(invalid(
                    "Git object has the wrong kind or exceeds the decoded size bound",
                ));
            }
        }
        if expected == GitKind::Blob {
            report.blob_headers += 1;
            report.declared_blob_bytes = report
                .declared_blob_bytes
                .checked_add(header.size())
                .ok_or_else(|| invalid("declared Git Blob lengths exceed inspection limit"))?;
        } else {
            let Some(bytes) = report
                .checked_metadata_bytes
                .checked_add(header.size())
                .filter(|bytes| *bytes <= max_metadata)
            else {
                report.result = GitInspectionResult::InspectionBudgetReached;
                break;
            };
            let raw = read_git_object(&git, id, expected)?;
            if raw.data.len() as u64 != header.size() {
                return Err(invalid("Git metadata length changed during inspection"));
            }
            report.checked_metadata_bytes = bytes;
            match git_children_profile(
                raw,
                report.blockers.as_mut(),
                preserve_metadata,
                preserve_metadata,
                false,
                preserve_metadata,
            ) {
                Ok(children) => {
                    if children.len() + pending.len() > max_objects {
                        report.result = GitInspectionResult::InspectionBudgetReached;
                        break;
                    }
                    pending.extend(children.into_iter().rev());
                }
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    report.result = GitInspectionResult::UnsupportedGitMetadata;
                    report.blocker = Some(GitSourceBlocker {
                        object: id.to_string(),
                        kind: match expected {
                            GitKind::Blob => "blob",
                            GitKind::Tree => "tree",
                            GitKind::Commit => "commit",
                            GitKind::Tag => "tag",
                        },
                        reason: e.to_string(),
                    });
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        report.checked_objects += 1;
    }
    if let Some(census) = &mut report.blockers {
        census.complete = report.result != GitInspectionResult::InspectionBudgetReached;
        if census.complete && !census.categories.is_empty() {
            report.result = GitInspectionResult::UnsupportedGitMetadata;
        }
    }
    if read_selected_source_refs(&git, branch)?.0 != refs {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "selected local Git refs changed during inspection",
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, repository::Repository};
    use std::fs;

    #[test]
    fn metadata_check_is_bounded_and_does_not_create_a_native_destination() {
        let t = tempfile::tempdir().unwrap();
        let native = t.path().join("native");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        fs::write(native.join("known"), b"independently counted Blob bytes").unwrap();
        repo.stage_files(vec!["known".parse().unwrap()]).unwrap();
        let main = "main".parse().unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.invalid".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"checked input".to_vec(),
        )
        .unwrap();
        let donor = t.path().join("donor.git");
        super::super::export(&repo, &donor).unwrap();
        let count = || fs::read_dir(t.path()).unwrap().count();
        let before = count();
        let clean = inspect_source(&donor, Some(&main)).unwrap();
        assert_eq!(clean.result, GitInspectionResult::MetadataChecksClear);
        assert_eq!(clean.selected_refs.len(), 1);
        assert_eq!(clean.checked_objects, 3);
        assert_eq!(clean.blob_headers, 1);
        assert_eq!(
            clean.declared_blob_bytes,
            b"independently counted Blob bytes".len() as u64
        );
        assert!(!clean.native_import_verified && clean.blocker.is_none());

        let short = inspect_limited(&donor, Some(&main), 2, u64::MAX, false, false).unwrap();
        assert_eq!(short.result, GitInspectionResult::InspectionBudgetReached);
        assert_eq!(short.checked_objects, 2);
        assert_eq!(short.blob_headers, 0);
        assert!(!short.native_import_verified);
        let partial = inspect_limited(&donor, Some(&main), 2, u64::MAX, true, false).unwrap();
        assert_eq!(partial.result, GitInspectionResult::InspectionBudgetReached);
        assert!(!partial.blockers.unwrap().complete);

        let no_bytes = inspect_limited(&donor, None, 1_000, 0, false, false).unwrap();
        assert_eq!(
            no_bytes.result,
            GitInspectionResult::InspectionBudgetReached
        );
        assert_eq!(no_bytes.checked_objects, 0);
        assert_eq!(no_bytes.checked_metadata_bytes, 0);
        assert_eq!(count(), before);

        let detached = format!("{}\n", clean.selected_refs[0].tip);
        fs::write(donor.join("HEAD"), &detached).unwrap();
        let unrestricted = inspect_source(&donor, None).unwrap_err();
        assert!(unrestricted.to_string().contains("detached Git HEAD"));
        let selected = inspect_source(&donor, Some(&main)).unwrap();
        assert_eq!(selected.result, GitInspectionResult::MetadataChecksClear);
        assert_eq!(selected.selected_refs[0].tip, clean.selected_refs[0].tip);
        let imported = t.path().join("selected");
        super::super::import_branch(&donor, &imported, &main).unwrap();
        assert_eq!(
            Repository::open(&imported)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .blobs,
            1
        );
        assert_eq!(fs::read_to_string(donor.join("HEAD")).unwrap(), detached);
    }
}
