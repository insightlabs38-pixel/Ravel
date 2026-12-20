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
    let pin = GitId::try_from(bytes.as_slice()).map_err(git_err)?;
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
) -> io::Result<ObjectId> {
    let mut git = open_local(source)?;
    if id.kind() != git.object_hash() || id.is_null() {
        return Err(invalid(
            "Gitlink and approved donor use different object formats",
        ));
    }
    git.object_cache_size(8 << 20);
    let commit = read_git_object(&git, id, GitKind::Commit)?
        .try_into_commit()
        .map_err(git_err)?;
    let used_before_tree = commit.data.len() as u64;
    let tree = commit.decode().map_err(git_err)?.tree();
    let tree_budget = remaining
        .checked_sub(used_before_tree)
        .ok_or_else(|| invalid("bound Git tree exceeds decoded input budget"))?;
    let (native, used, large_left) = pool.populate_provisional(|pool| {
        let mut reader = ImportReader {
            git: &git,
            pool,
            blob_ingest: None,
            metadata_ingest: None,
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
            partial_bodies: None,
            locally_recovered_objects: 0,
        };
        let native = reader.translate(tree, GitKind::Tree)?;
        Ok((native.id, reader.bytes, reader.large_bytes_left))
    })?;
    *remaining -= used_before_tree + used;
    *remaining_large = large_left;
    Ok(native)
}
