//! Read one exact attached branch through Git's documented worktree layout.
//! An explicitly authorized common repository provides every object and ref.

use super::*;
use std::path::Component;

const MAX_CONTROL: u64 = 32 << 10;

#[derive(Debug, Eq, PartialEq)]
struct LinkedControl {
    source: PathBuf,
    administrative: PathBuf,
    head: BranchName,
}

pub fn import_linked_worktree(
    source: &Path,
    common: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    checkout: bool,
    preserve_signed: bool,
    large_blob_budget: Option<u64>,
) -> io::Result<GitImport> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "linked Git import requires native atomic directory publication",
        ));
    }
    let git = open_local(common)?;
    let common = fs::canonicalize(git.git_dir())?;
    let control = LinkedControl::capture(source, &common)?;
    if branch.is_some_and(|wanted| wanted != &control.head) {
        return Err(invalid(
            "linked worktree HEAD differs from the expected branch",
        ));
    }
    let limits = ImportLimits {
        preserve_signed,
        large_blob_budget,
        ..NORMAL_IMPORT
    };
    crate::bundle::restore_new(
        into,
        |target| {
            let (report, _) = import_preopened(
                git,
                target,
                Some(&control.head),
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                },
                || {
                    if LinkedControl::capture(source, &common)? != control {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Git worktree linkage changed during import",
                        ));
                    }
                    Ok(())
                },
                || {},
            )?;
            Ok(report)
        },
        || {},
    )
}

impl LinkedControl {
    fn capture(worktree: &Path, common: &Path) -> io::Result<Self> {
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
        let head = read_line(&administrative.join("HEAD"))?;
        let head = head
            .strip_prefix("ref: refs/heads/")
            .ok_or_else(|| invalid("linked import requires an attached local Git branch"))?
            .parse()
            .map_err(io::Error::other)?;
        Ok(Self {
            source,
            administrative,
            head,
        })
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
