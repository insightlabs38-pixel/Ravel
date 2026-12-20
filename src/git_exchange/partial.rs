//! Offline import of a partial-clone ref selection. Promisor metadata is never
//! permission to use a remote. Explicit complete or partial local donors
//! only supply missing exact immutable objects.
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
    import_local_partial_with_donors(
        directory,
        into,
        branch,
        options,
        partial.reftable,
        &partial.donor.into_iter().collect::<Vec<_>>(),
    )
}

/// Recover exact missing objects from an ordered set of explicit local
/// stores. No original remote, donor ref, replacement, or alternates applies.
pub fn import_local_partial_with_donors(
    directory: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
    reftable: bool,
    donor_paths: &[&Path],
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    if donor_paths.len() > 64 {
        return Err(invalid(
            "one offline import supports at most 64 explicitly approved local donors",
        ));
    }
    let git = open_local_layout(directory, shallow::Layout::Optional, true)?;
    let git_dir = git.git_dir().to_owned();
    let format = git.object_hash();
    let boundary = shallow::optional_boundary_seal(&git_dir, format)?;
    let check_boundary = || {
        if shallow::optional_boundary_seal(&git_dir, format)? != boundary {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Git shallow boundary changed during offline import",
            ));
        }
        Ok(())
    };
    let mut locations = HashSet::from([git.git_dir().canonicalize()?]);
    let cache = (8 << 20).min((64 << 20) / donor_paths.len().max(1));
    let mut donors = Vec::with_capacity(donor_paths.len());
    for path in donor_paths {
        let mut donor = open_local_layout(path, shallow::Layout::Optional, true)?;
        if donor.object_hash() != git.object_hash() {
            return Err(invalid(
                "partial source and local donor use different Git object formats",
            ));
        }
        if !locations.insert(donor.git_dir().canonicalize()?) {
            return Err(invalid(
                "partial source and donors must be distinct local repositories",
            ));
        }
        // Donor refs and shallow traversal policy do not select any roots.
        shallow::optional_boundary_seal(donor.git_dir(), format)?;
        donor.object_cache_size(cache);
        donors.push(donor);
    }
    let partial_bodies = Some(PartialBodies { donors: &donors });
    if reftable {
        return reftable::import_reftable_with(
            directory,
            git,
            into,
            branch,
            options,
            partial_bodies,
            check_boundary,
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
                check_boundary,
                || {},
            )?
            .0)
        },
        || {},
    )
}
