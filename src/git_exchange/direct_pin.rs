//! Import one exact Git object and its ancestry, independent of moving refs.
use super::*;

#[derive(Default)]
pub struct GitImportOptions {
    pub checkout: bool,
    pub checkout_safe_links: bool,
    pub preserve_signed: bool,
    pub preserve_gitlinks: bool,
    pub preserve_object_tags: bool,
    pub preserve_encoding: bool,
    pub preserve_device_names: bool,
    pub compact_blobs: bool,
    pub group_metadata: bool,
    pub adaptive_storage: bool,
    /// Stream oversized ordinary loose Blobs without invoking another executable.
    pub stream_loose_blobs: bool,
    pub large_blob_budget: Option<u64>,
    pub ref_budget: Option<usize>,
    pub object_budget: Option<usize>,
    /// Optionally observe exact admitted translation and staging milestones.
    pub progress_observer: Option<fn(GitMigrationProgress)>,
}

/// Source-independent import policy; the donor/ref selection stays separate.
impl GitImportOptions {
    pub(super) fn limits(&self) -> io::Result<ImportLimits> {
        if self.checkout_safe_links && !self.checkout {
            return Err(invalid(
                "safe symbolic links require a fresh import checkout",
            ));
        }
        if self.checkout_safe_links && !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "safe native link checkout requires Linux or macOS; use a literal detached export on Windows",
            ));
        }
        if self.compact_blobs || self.group_metadata || self.adaptive_storage {
            large_stream::supported_platform()?;
        }
        // Gitlinks are native historical objects. Checkout still rejects
        // any Gitlink in the selected tip before publishing the new tree.
        if self.checkout && self.preserve_device_names {
            return Err(invalid(
                "preserved Windows device names cannot be checked out",
            ));
        }
        Ok(ImportLimits {
            checkout_safe_links: self.checkout_safe_links,
            preserve_gitlinks: self.preserve_gitlinks,
            preserve_object_tags: self.preserve_object_tags,
            preserve_encoding: self.preserve_encoding,
            preserve_device_names: self.preserve_device_names,
            compact_blobs: self.compact_blobs,
            group_metadata: self.group_metadata,
            adaptive_storage: self.adaptive_storage,
            stream_loose_blobs: self.stream_loose_blobs,
            preserve_signed: self.preserve_signed,
            large_blob_budget: self.large_blob_budget,
            refs: ref_budget(self.ref_budget)?,
            objects: crate::verify::graph_budget(self.object_budget)?,
            progress: self.progress_observer,
            ..NORMAL_IMPORT
        })
    }
}

/// A local Git submodule donor (or any ordinary complete Git repository)
/// need not have a branch at the requested commit. Do not substitute a ref.
pub fn import_exact_commit(
    source: &Path,
    into: &Path,
    commit: &str,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    let pin = GitId::from_hex(commit.as_bytes()).map_err(git_err)?;
    import_pinned_from_open_git(open_local(source)?, into, pin, options, || Ok(()))
}

pub(super) fn import_pinned_from_open_git(
    git: gix::Repository,
    into: &Path,
    pin: GitId,
    options: GitImportOptions,
    verify_context: impl FnOnce() -> io::Result<()>,
) -> io::Result<GitImport> {
    import_pinned_with_limits(
        git,
        into,
        pin,
        options.limits()?,
        options.checkout,
        verify_context,
    )
    .map(|result| result.0)
}

pub(super) fn import_pinned_with_limits(
    git: gix::Repository,
    into: &Path,
    pin: GitId,
    limits: ImportLimits,
    checkout: bool,
    verify_context: impl FnOnce() -> io::Result<()>,
) -> io::Result<(GitImport, SourceRefs)> {
    large_stream::supported_platform()?;
    if pin.is_null() || pin.kind() != git.object_hash() {
        return Err(invalid(
            "the complete Git commit ID must match the local Git object format",
        ));
    }
    if git.find_header(pin).map_err(git_err)?.kind() != GitKind::Commit {
        return Err(invalid("the exact Git object is not a commit"));
    }
    let branch: BranchName = "main".parse().expect("default branch");
    let selected = SourceRefs {
        algorithm: GitAlgorithm::from_hash(git.object_hash())?,
        head: branch.clone(),
        branch: BTreeMap::from([(branch.as_str().to_owned(), pin)]),
        tag: BTreeMap::new(),
        ignored: 0,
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
                    partial_bodies: None,
                },
                |_| Ok((selected.clone(), 0)),
                verify_context,
                || {},
            )
        },
        || {},
    )
}
