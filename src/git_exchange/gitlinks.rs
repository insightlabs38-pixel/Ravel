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
                },
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}

pub(super) fn read_gitlink(repo: &Repository, id: ObjectId) -> io::Result<GitId> {
    read_pin(repo.pool(), id)
}

pub(crate) fn verify_gitlink_blob(pool: &crate::pool::LoosePool, id: ObjectId) -> io::Result<()> {
    read_pin(pool, id).map(|_| ())
}

fn read_pin(pool: &crate::pool::LoosePool, id: ObjectId) -> io::Result<GitId> {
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
