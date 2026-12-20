//! Offline import of a partial-clone ref selection. Promisor metadata is never
//! permission to use a remote; an explicit complete local store can supply
//! missing exact immutable objects only.
use super::*;

#[derive(Default)]
pub struct GitPartialOptions<'a> {
    pub reftable: bool,
    pub donor: Option<&'a Path>,
}

pub fn import_local_partial(
    directory: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
    partial: GitPartialOptions<'_>,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let git = open_local_layout(directory, false, true)?;
    let mut donor = partial.donor.map(open_local).transpose()?;
    if let Some(donor) = donor.as_mut() {
        if donor.object_hash() != git.object_hash() {
            return Err(invalid(
                "partial source and local donor use different Git object formats",
            ));
        }
        if donor.git_dir() == git.git_dir() {
            return Err(invalid(
                "partial source and local donor must be different repositories",
            ));
        }
        donor.object_cache_size(8 << 20);
    }
    let partial_bodies = Some(PartialBodies {
        donor: donor.as_ref(),
    });
    if partial.reftable {
        return reftable::import_reftable_with(
            directory,
            git,
            into,
            branch,
            options,
            partial_bodies,
        );
    }
    let limits = options.limits()?;
    crate::bundle::restore_new(
        into,
        |target| {
            Ok(import_preopened(
                git,
                target,
                branch,
                ImportSettings {
                    limits,
                    checkout: options.checkout,
                    precreated: true,
                    partial_bodies,
                },
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}
