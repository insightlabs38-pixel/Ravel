//! Read an attached branch or an exact detached Commit from a linked worktree.
//! An explicitly authorized common repository provides every object and ref.

use super::*;
use std::path::Component;

const MAX_CONTROL: u64 = 32 << 10;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct LinkedControl {
    source: PathBuf,
    pub(super) administrative: PathBuf,
    worktree_identity: same_file::Handle,
    admin_identity: same_file::Handle,
    head: LinkedHead,
}

#[derive(Debug, Eq, PartialEq)]
enum LinkedHead {
    Attached(BranchName),
    Detached(GitId),
    Reftable,
}

pub fn import_linked_worktree(
    source: &Path,
    common: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    import_linked_with_limits(
        source,
        common,
        into,
        branch,
        options.limits()?,
        options.checkout,
    )
    .map(|result| result.0)
}

pub(super) fn import_linked_with_limits(
    source: &Path,
    common: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    limits: ImportLimits,
    checkout: bool,
) -> io::Result<(GitImport, SourceRefs)> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "linked Git import requires native atomic directory publication",
        ));
    }
    let git = open_local(common)?;
    let common = fs::canonicalize(git.git_dir())?;
    let control = LinkedControl::capture(source, &common)?;
    let LinkedHead::Attached(head) = &control.head else {
        return Err(invalid(
            "detached linked import requires an exact --from-commit",
        ));
    };
    if branch.is_some_and(|wanted| wanted != head) {
        return Err(invalid(
            "linked worktree HEAD differs from the expected branch",
        ));
    }
    crate::bundle::restore_new(
        into,
        |target| {
            import_preopened(
                git,
                target,
                Some(head),
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                    partial_bodies: None,
                },
                || control.recheck(source, &common),
                || {},
            )
        },
        || {},
    )
}

/// Adopt only the explicit Commit at the observed detached worktree HEAD.
/// Never substitute the common repository's current branch or any reflog.
pub fn import_detached_linked_worktree(
    source: &Path,
    common: &Path,
    into: &Path,
    commit: &str,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    import_detached_with_limits(
        source,
        common,
        into,
        commit,
        options.limits()?,
        options.checkout,
    )
    .map(|result| result.0)
}

pub(super) fn import_detached_with_limits(
    source: &Path,
    common: &Path,
    into: &Path,
    commit: &str,
    limits: ImportLimits,
    checkout: bool,
) -> io::Result<(GitImport, SourceRefs)> {
    let pin = GitId::from_hex(commit.as_bytes()).map_err(git_err)?;
    let git = open_local(common)?;
    let common = fs::canonicalize(git.git_dir())?;
    let control = LinkedControl::capture(source, &common)?;
    if control.head != LinkedHead::Detached(pin) {
        return Err(invalid(
            "linked worktree is not detached at the exact requested Commit",
        ));
    }
    super::direct_pin::import_pinned_with_limits(git, into, pin, limits, checkout, || {
        control.recheck(source, &common)
    })
}

/// Import from an explicitly approved reftable worktree and common object
/// store. A detached worktree is always selected by exact Commit.
pub fn import_reftable_linked_worktree(
    source: &Path,
    common: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    commit: Option<&str>,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    import_reftable_linked_with_limits(
        source,
        common,
        into,
        branch,
        commit,
        options.limits()?,
        options.checkout,
    )
    .map(|(imported, _)| imported)
}

pub(super) fn import_reftable_linked_with_limits(
    source: &Path,
    common: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    commit: Option<&str>,
    limits: ImportLimits,
    checkout: bool,
) -> io::Result<(GitImport, SourceRefs)> {
    large_stream::supported_platform()?;
    if branch.is_some() && commit.is_some() {
        return Err(invalid(
            "choose a linked branch or exact detached Commit, not both",
        ));
    }
    let git = open_local(common)?;
    let common_directory = fs::canonicalize(git.git_dir())?;
    let control = LinkedControl::for_reftable(source, &common_directory)?;
    let table = reftable::SelectedRefs::open(common, &git)?;
    if let Some(commit) = commit {
        let pin = GitId::from_hex(commit.as_bytes()).map_err(git_err)?;
        if pin.is_null() || pin.kind() != git.object_hash() || pin.to_string() != commit {
            return Err(invalid(
                "reftable linked import requires a complete canonical Commit ID",
            ));
        }
        table.require_linked_detached(&control, source, pin)?;
        super::direct_pin::import_pinned_with_limits(git, into, pin, limits, checkout, || {
            table.require_linked_detached(&control, source, pin)
        })
    } else {
        let head = table.linked_branch(&control, source)?;
        if branch.is_some_and(|wanted| wanted != &head) {
            return Err(invalid(
                "the linked Git reftable HEAD differs from the selected branch",
            ));
        }
        reftable::import_reftable_with(
            common,
            git,
            into,
            Some(&head),
            ImportSettings {
                limits,
                checkout,
                precreated: true,
                partial_bodies: None,
            },
            || table.require_linked_head(&control, source, &head),
        )
    }
}

impl LinkedControl {
    pub(super) fn for_branch(
        worktree: &Path,
        common: &Path,
        branch: &BranchName,
    ) -> io::Result<Self> {
        let control = Self::capture(worktree, common)?;
        if !matches!(&control.head, LinkedHead::Attached(head) if head == branch) {
            return Err(invalid(
                "linked Git worktree is not attached to the selected branch",
            ));
        }
        Ok(control)
    }

    pub(super) fn for_reftable(worktree: &Path, common: &Path) -> io::Result<Self> {
        Self::capture_mode(worktree, common, true)
    }

    pub(super) fn uses_reftable(&self) -> bool {
        self.head == LinkedHead::Reftable
    }

    fn capture(worktree: &Path, common: &Path) -> io::Result<Self> {
        Self::capture_mode(worktree, common, false)
    }

    fn capture_mode(worktree: &Path, common: &Path, reftable: bool) -> io::Result<Self> {
        if !fs::symlink_metadata(worktree)?.is_dir() {
            return Err(invalid("linked Git worktree must be an ordinary directory"));
        }
        let source = fs::canonicalize(worktree)?;
        let pointer = source.join(".git");
        let gitdir = read_line(&pointer)?;
        let gitdir = gitdir
            .strip_prefix("gitdir: ")
            .ok_or_else(|| invalid("expected a Git linked-worktree directory pointer"))?;
        let actual = lexical(&source, Path::new(gitdir))?;
        let name = actual
            .file_name()
            .ok_or_else(|| invalid("missing Git worktree administrative name"))?;
        let registry = common.join("worktrees");
        let administrative = registry.join(name);
        if actual != lexical(common, &administrative)?
            || !fs::symlink_metadata(&registry)?.is_dir()
            || !fs::symlink_metadata(&administrative)?.is_dir()
        {
            return Err(invalid(
                "worktree pointer must name an ordinary child of the approved Git worktree registry",
            ));
        }
        let parent = read_line(&administrative.join("commondir"))?;
        if lexical(&administrative, Path::new(&parent))? != lexical(common, common)? {
            return Err(invalid(
                "linked Git worktree names a different common directory",
            ));
        }
        let back = read_line(&administrative.join("gitdir"))?;
        if lexical(&administrative, Path::new(&back))? != lexical(&source, &pointer)? {
            return Err(invalid(
                "linked Git worktree has a different reverse pointer",
            ));
        }
        let text = read_line(&administrative.join("HEAD"))?;
        let head = if reftable {
            if text != "ref: refs/heads/.invalid"
                || !fs::symlink_metadata(administrative.join("reftable"))?.is_dir()
            {
                return Err(invalid("linked Git reftable controls are incomplete"));
            }
            match fs::symlink_metadata(administrative.join("config.worktree")) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
                Ok(_) => {
                    return Err(invalid(
                        "linked reftable configuration overrides are unsupported",
                    ));
                }
            }
            check_git_nodes(administrative.join("reftable"), false)?;
            LinkedHead::Reftable
        } else {
            match text.strip_prefix("ref: refs/heads/") {
                Some(name) => LinkedHead::Attached(name.parse().map_err(io::Error::other)?),
                None => LinkedHead::Detached(GitId::from_hex(text.as_bytes()).map_err(git_err)?),
            }
        };
        Ok(Self {
            worktree_identity: same_file::Handle::from_path(&source)?,
            admin_identity: same_file::Handle::from_path(&administrative)?,
            source,
            administrative,
            head,
        })
    }
    pub(super) fn recheck(&self, source: &Path, common: &Path) -> io::Result<()> {
        if Self::capture_mode(source, common, self.uses_reftable())? != *self {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Git worktree linkage changed during verification",
            ));
        }
        Ok(())
    }
}

fn read_line(path: &Path) -> io::Result<String> {
    let bytes = crate::io::read_bounded(crate::io::open_regular_nofollow(path)?, MAX_CONTROL)?;
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(invalid(
            "Git worktree administrative record must contain one bounded line",
        ));
    }
    Ok(text.to_owned())
}

// Normalize spelling without following the .git pointer or any path it names.
fn lexical(base: &Path, path: &Path) -> io::Result<PathBuf> {
    let path = base.join(path);
    #[cfg(windows)]
    let path = {
        let text = path
            .to_str()
            .ok_or_else(|| invalid("unsupported Git worktree path spelling"))?;
        if let Some(tail) = text.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{tail}"))
        } else if let Some(tail) = text.strip_prefix(r"\\?\") {
            PathBuf::from(tail)
        } else {
            path
        }
    };
    if !path.is_absolute() {
        return Err(invalid(
            "worktree control path does not resolve to an absolute path",
        ));
    }
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                if !output.pop() {
                    return Err(invalid("worktree control path crosses its filesystem root"));
                }
            }
            ordinary => output.push(ordinary.as_os_str()),
        }
    }
    Ok(output)
}
