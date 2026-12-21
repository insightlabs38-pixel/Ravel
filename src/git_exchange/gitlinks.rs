//! Exact Git submodule commit pointers. Reading a pin never opens, fetches,
//! checks out, or executes the independent repository.
use super::*;

#[derive(Debug, Serialize)]
pub struct GitlinkPin {
    pub path: String,
    pub algorithm: &'static str,
    pub commit: String,
}

pub fn import_preserving_gitlinks(
    source: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    preserve_signed: bool,
    large_blob_budget: Option<u64>,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let limits = ImportLimits {
        preserve_gitlinks: true,
        preserve_signed,
        large_blob_budget,
        ..NORMAL_IMPORT
    };
    let source = open_local(source)?;
    crate::bundle::restore_new(
        into,
        |target| {
            Ok(import_preopened(
                source,
                target,
                branch,
                ImportSettings {
                    limits,
                    checkout: false,
                    precreated: true,
                    partial_bodies: None,
                },
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}

pub(crate) fn read_gitlink(repo: &Repository, id: ObjectId) -> io::Result<GitId> {
    read_pool_gitlink(repo.pool(), id)
}

pub(crate) fn verify_gitlink_blob(pool: &crate::pool::LoosePool, id: ObjectId) -> io::Result<()> {
    read_pool_gitlink(pool, id).map(|_| ())
}

pub(crate) fn read_pool_gitlink(pool: &crate::pool::LoosePool, id: ObjectId) -> io::Result<GitId> {
    let mut bytes = Vec::new();
    pool.copy_framed_blob(id, &mut bytes, |length, _| {
        if !matches!(length, 20 | 32) {
            return Err(invalid(
                "Git submodule pin is not a native 20- or 32-byte pointer",
            ));
        }
        Ok(())
    })?;
    decode_gitlink_bytes(&bytes)
}

pub(crate) fn decode_gitlink_bytes(bytes: &[u8]) -> io::Result<GitId> {
    let pin = GitId::try_from(bytes).map_err(git_err)?;
    if pin.is_null() {
        return Err(invalid("Git submodule pointer is null"));
    }
    Ok(pin)
}

pub fn gitlink_pins(
    repo: &Repository,
    revision: &Revision,
) -> io::Result<(String, Vec<GitlinkPin>)> {
    let id = repo.inspect_revision(revision)?.id;
    let mut pins = Vec::new();
    for (path, (mode, child)) in repo.tree_files(Some(id))? {
        if mode == Mode::Gitlink {
            let pin = read_gitlink(repo, child)?;
            pins.push(GitlinkPin {
                path: path.as_str().to_owned(),
                algorithm: GitAlgorithm::from_hash(pin.kind())?.name(),
                commit: pin.to_string(),
            });
        }
    }
    Ok((id.to_string(), pins))
}

/// Decode only the exact donor snapshot. Neither the parent's history nor a
/// source branch is needed when no ref is being created.
pub(crate) fn translate_bound_tree(
    source: &Path,
    id: GitId,
    pool: &crate::pool::LoosePool,
    remaining: &mut u64,
    remaining_large: &mut Option<u64>,
    selected: Option<&BTreeSet<String>>,
) -> io::Result<ObjectId> {
    let mut git = open_local(source)?;
    if id.kind() != git.object_hash() || id.is_null() {
        return Err(invalid(
            "Gitlink and approved donor use different object formats",
        ));
    }
    git.object_cache_size(8 << 20);
    let commit_header = git.find_header(id).map_err(git_err)?;
    if commit_header.size() > *remaining {
        return Err(invalid("bound Git Commit exceeds decoded input budget"));
    }
    let commit = read_git_object_with_header(&git, id, GitKind::Commit, commit_header)?
        .try_into_commit()
        .map_err(git_err)?;
    let used_before_tree = commit.data.len() as u64;
    let tree = commit.decode().map_err(git_err)?.tree();
    let tree_budget = remaining
        .checked_sub(used_before_tree)
        .ok_or_else(|| invalid("bound Git tree exceeds decoded input budget"))?;
    let (native, used, large_left) = pool.populate_provisional(|pool| {
        let mut blob_ingest = None;
        let mut metadata_ingest = None;
        let mut reader = ImportReader {
            git: &git,
            pool,
            blob_ingest: &mut blob_ingest,
            metadata_ingest: &mut metadata_ingest,
            adaptive_pool: None,
            map: HashMap::new(),
            limits: ImportLimits {
                total_bytes: Some(tree_budget),
                preserve_gitlinks: true,
                large_blob_budget: *remaining_large,
                ..NORMAL_IMPORT
            },
            bytes: 0,
            large_bytes_left: *remaining_large,
            preserved_signed_commits: 0,
            preserved_signed_tags: 0,
            preserved_encoded_commits: 0,
            preserved_merge_tags: 0,
            preserved_device_names: 0,
            preserved_case_aliases: 0,
            partial_bodies: None,
            locally_recovered_objects: 0,
        };
        let native = if let Some(selected) = selected {
            project_bound_tree(&mut reader, tree, selected, &mut 0, 0)?
        } else {
            reader.translate(tree, GitKind::Tree)?.id
        };
        Ok((native, reader.bytes, reader.large_bytes_left))
    })?;
    *remaining -= used_before_tree + used;
    *remaining_large = large_left;
    Ok(native)
}

// A partial view is an unpublished native projection, not a replacement
// for the donor's exact Commit or the original Git tree ID.
fn project_bound_tree(
    reader: &mut ImportReader<'_, '_>,
    tree: GitId,
    selected: &BTreeSet<String>,
    walked: &mut usize,
    depth: usize,
) -> io::Result<ObjectId> {
    if depth >= 256 || *walked + reader.map.len() >= reader.limits.objects {
        return Err(invalid("selected donor tree exceeds its work budget"));
    }
    *walked += 1;
    let header = reader.git.find_header(tree).map_err(git_err)?;
    reader.charge_decoded_input(header.size())?;
    let raw = read_git_object_with_header(reader.git, tree, GitKind::Tree, header)?
        .try_into_tree()
        .map_err(git_err)?;
    let decoded = raw.decode().map_err(git_err)?;
    let mut wanted = Vec::new();
    let mut canonical = Vec::with_capacity(decoded.entries.len());
    let mut normalized = BTreeSet::new();
    for entry in decoded.entries {
        let name = utf8(entry.filename)?;
        if name.contains('/') || !normalized.insert(crate::path::portable_spelling(name)) {
            return Err(invalid(
                "Git tree has a non-component or a case-colliding name",
            ));
        }
        let mode = if entry.mode.kind() == EntryKind::Commit {
            Mode::Gitlink
        } else {
            from_git_mode(entry.mode.kind())?
        };
        let pinned = entry.oid.to_owned();
        canonical.push(objs::tree::Entry {
            mode: git_mode(mode).into(),
            filename: entry.filename.to_owned(),
            oid: pinned,
        });
        let prefix = format!("{name}/");
        let entire = selected.contains(name);
        let partial = if !entire && matches!(mode, Mode::Directory | Mode::Gitlink) {
            selected
                .range(prefix.clone()..)
                .take_while(|path| path.starts_with(&prefix))
                .map(|path| path[prefix.len()..].to_owned())
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        if entire || !partial.is_empty() {
            git_history_component(name, false)?;
            wanted.push((name.as_bytes().to_vec(), mode, pinned, partial));
        }
    }
    canonical.sort();
    exact(&raw.data, &objs::Tree { entries: canonical })?;
    drop(raw);
    let mut native = Vec::with_capacity(wanted.len());
    for (name, mode, git, partial) in wanted {
        let child = match mode {
            Mode::Gitlink => {
                if git.is_null() {
                    return Err(invalid("Git submodule pointer is null"));
                }
                reader
                    .pool
                    .store_imported_blob(git.as_bytes(), git.as_bytes().len() as u64)?
            }
            Mode::Directory if !partial.is_empty() => {
                project_bound_tree(reader, git, &partial, walked, depth + 1)?
            }
            mode => {
                let kind = if mode == Mode::Directory {
                    GitKind::Tree
                } else {
                    GitKind::Blob
                };
                let overall = reader.limits.objects;
                reader.limits.objects = overall.saturating_sub(*walked);
                let result = reader.translate(git, kind);
                reader.limits.objects = overall;
                result?.id
            }
        };
        native.push(TreeEntry { name, mode, child });
    }
    native.sort_by(|a, b| a.name.cmp(&b.name));
    reader
        .pool
        .store_imported_metadata(&MetadataObject::Tree(native))
}

/// A single explicit submodule pointer edit, not a donor checkout or import.
pub struct GitlinkUpdateRequest<'a> {
    pub path: &'a crate::path::RepoPath,
    pub branch: &'a BranchName,
    pub expect_native: ObjectId,
    pub expect_link: &'a str,
    pub donor: &'a Path,
    pub git_commit: &'a str,
    pub author: crate::format::Identity,
    pub message: Vec<u8>,
}

#[derive(Debug, Serialize)]
pub struct GitlinkUpdate {
    pub branch: String,
    pub path: String,
    pub previous_native: String,
    pub native_commit: String,
    pub previous_git: String,
    pub next_git: String,
    pub algorithm: &'static str,
}

pub fn repin_gitlink(
    repo: &Repository,
    request: GitlinkUpdateRequest<'_>,
) -> io::Result<GitlinkUpdate> {
    use crate::{
        format::{Commit, MetadataObject},
        refs::RefUpdate,
    };
    if request.author.name.is_empty()
        || request.author.email.is_empty()
        || request.message.is_empty()
    {
        return Err(invalid(
            "Gitlink update requires author name, author email and a message",
        ));
    }
    let changed = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "inactive branch or exact Gitlink pin changed",
        )
    };
    if repo.current_branch()? == *request.branch
        || repo.read_branch(request.branch)? != Some(request.expect_native)
    {
        return Err(changed());
    }
    let prior = crate::history::load_commit(repo, request.expect_native)?;
    let Some((Mode::Gitlink, pointer)) =
        crate::restore::tree_entry(repo, prior.root, request.path)?
    else {
        return Err(invalid(
            "Gitlink update requires an existing typed submodule pin",
        ));
    };
    let old = read_gitlink(repo, pointer)?;
    if old.to_string() != request.expect_link {
        return Err(changed());
    }
    let new = GitId::from_hex(request.git_commit.as_bytes()).map_err(git_err)?;
    if new.kind() != old.kind()
        || new.is_null()
        || new.to_string() != request.git_commit
        || new == old
    {
        return Err(invalid(
            "new Gitlink must be a different exact Commit ID in the same algorithm",
        ));
    }
    let donor = open_local(request.donor)?;
    if donor.object_hash() != new.kind() {
        return Err(invalid(
            "Gitlink algorithm does not match its approved donor",
        ));
    }
    let object = read_git_object(&donor, new, GitKind::Commit)?;
    object
        .try_into_commit()
        .map_err(git_err)?
        .decode()
        .map_err(git_err)?;
    let bytes = new.as_slice();
    let child = repo.pool().put_blob(bytes, bytes.len() as u64)?;
    let tree = repo.edit_tree(
        Some(prior.root),
        vec![crate::index::StagedEntry {
            path: request.path.clone(),
            mode: Mode::Gitlink,
            id: child,
        }],
        Vec::new(),
    )?;
    let commit = repo.pool().put_metadata(&MetadataObject::Commit(Commit {
        root: tree,
        parents: vec![request.expect_native],
        author: request.author.clone(),
        committer: request.author,
        message: request.message,
        git_witness: None,
    }))?;
    if repo.advance_inactive_branch(request.branch, request.expect_native, commit)?
        != RefUpdate::Applied
    {
        return Err(changed());
    }
    Ok(GitlinkUpdate {
        branch: request.branch.as_str().to_owned(),
        path: request.path.as_str().to_owned(),
        previous_native: request.expect_native.to_string(),
        native_commit: commit.to_string(),
        previous_git: old.to_string(),
        next_git: new.to_string(),
        algorithm: GitAlgorithm::from_hash(new.kind())?.name(),
    })
}
