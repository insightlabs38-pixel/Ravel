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
    import_local_partial_roots(
        directory,
        into,
        PartialRoots::Advertised { branch, reftable },
        options.limits()?,
        options.checkout,
        donor_paths,
    )
    .map(|result| result.0)
}

/// Restore exactly the roots of a reviewed ref set using only the approved
/// local partial source and donor object stores.
pub fn import_pinned_ref_set_with_donors(
    directory: &Path,
    into: &Path,
    manifest: &Path,
    options: GitImportOptions,
    donor_paths: &[&Path],
) -> io::Result<GitImport> {
    import_local_partial_roots(
        directory,
        into,
        PartialRoots::Pinned(manifest),
        options.limits()?,
        options.checkout,
        donor_paths,
    )
    .map(|result| result.0)
}

pub(super) enum PartialRoots<'a> {
    Advertised {
        branch: Option<&'a BranchName>,
        reftable: bool,
    },
    Pinned(&'a Path),
}

pub(super) fn import_local_partial_roots(
    directory: &Path,
    into: &Path,
    roots: PartialRoots<'_>,
    limits: ImportLimits,
    checkout: bool,
    donor_paths: &[&Path],
) -> io::Result<(GitImport, SourceRefs)> {
    large_stream::supported_platform()?;
    let git = open_local_layout(directory, shallow::Layout::Optional, true)?;
    let git_dir = git.git_dir().to_owned();
    let format = git.object_hash();
    let pinned = match roots {
        PartialRoots::Advertised { .. } => None,
        PartialRoots::Pinned(path) => Some(ref_set::read_pins(
            path,
            GitAlgorithm::from_hash(format)?,
            limits.refs,
        )?),
    };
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
    let donors = open_donors(&git, donor_paths)?;
    let partial_bodies = Some(PartialBodies { donors: &donors });
    if let PartialRoots::Advertised {
        branch,
        reftable: true,
    } = roots
    {
        return reftable::import_reftable_with(
            directory,
            git,
            into,
            branch,
            ImportSettings {
                limits,
                checkout,
                precreated: true,
                partial_bodies,
            },
            check_boundary,
        );
    }
    let branch = match roots {
        PartialRoots::Advertised { branch, .. } => branch,
        PartialRoots::Pinned(_) => None,
    };
    crate::bundle::restore_new(
        into,
        |target| {
            import_resolved(
                git,
                target,
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                    partial_bodies,
                },
                |git| {
                    if let Some(r) = &pinned {
                        Ok((r.clone(), 0))
                    } else {
                        read_selected_source_refs_with_budget(git, branch, limits.refs)
                    }
                },
                check_boundary,
                || {},
            )
        },
        || {},
    )
}

/// Donor bodies never supply the advertised ref set or remote behavior.
pub(super) fn open_donors(
    primary: &gix::Repository,
    donor_paths: &[&Path],
) -> io::Result<Vec<gix::Repository>> {
    if donor_paths.is_empty() {
        return Ok(Vec::new());
    }
    if donor_paths.len() > 64 {
        return Err(invalid(
            "one offline import supports at most 64 explicitly approved local donors",
        ));
    }
    let format = primary.object_hash();
    let mut locations = HashSet::from([primary.git_dir().canonicalize()?]);
    let cache = (8 << 20).min((64 << 20) / donor_paths.len().max(1));
    let mut donors = Vec::with_capacity(donor_paths.len());
    for path in donor_paths {
        let mut donor = open_local_layout(path, shallow::Layout::Optional, true)?;
        if donor.object_hash() != primary.object_hash() {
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
    Ok(donors)
}
