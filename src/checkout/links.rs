//! Checked native links in journaled worktree transitions (Linux and macOS).
//!
//! A link is admitted only under the same contract as a fresh checked
//! import: its UTF-8 target is relative, never leaves the destination tree,
//! passes only through ordinary directories of that tree, and names an
//! ordinary file or a directory that holds no further link. Ravel never
//! opens a working entry through a link, so the rule bounds what other tools
//! that follow the link can reach, not Ravel's own writes.
use crate::{
    format::Mode,
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    transition::{Files, Transition},
};
use std::io;

const MAX_LINK_TARGET: u64 = 4096;

fn refuse(path: &str, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("cannot check out symbolic link {path}: {why}"),
    )
}

/// The exact bounded UTF-8 text of one stored link target.
pub(crate) fn link_target(repo: &Repository, id: ObjectId) -> io::Result<String> {
    let mut contents = Vec::new();
    repo.pool()
        .copy_framed_blob(id, &mut contents, |len, output| {
            if len == 0 || len > MAX_LINK_TARGET {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "symbolic link target exceeds its bound",
                ));
            }
            output.reserve_exact(len as usize);
            Ok(())
        })?;
    String::from_utf8(contents).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "symbolic link target must be UTF-8",
        )
    })
}

fn has_child(files: &Files, prefix: &str) -> bool {
    files
        .range::<str, _>((
            std::ops::Bound::Included(prefix),
            std::ops::Bound::Unbounded,
        ))
        .next()
        .is_some_and(|(next, _)| next.as_str().starts_with(prefix))
}

/// Check every link that a plan installs against the complete destination tree.
pub(crate) fn validate_planned_links(
    repo: &Repository,
    destination: &Files,
    changes: &[(RepoPath, Transition)],
) -> io::Result<()> {
    for (path, step) in changes {
        let new = match step {
            Transition::Add { new } | Transition::Replace { new, .. } => *new,
            Transition::Remove { .. } => continue,
        };
        if new.0 != Mode::Symlink {
            continue;
        }
        if destination.get(path) != Some(&new) {
            return Err(refuse(
                path.as_str(),
                "the plan differs from its destination tree",
            ));
        }
        let text = link_target(repo, new.1)?;
        validate(path.as_str(), &text, destination)?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn validate_spelling(path: &str, text: &str) -> io::Result<()> {
    if text.starts_with('/') {
        return Err(refuse(path, "the target is absolute"));
    }
    let mut depth = path.matches('/').count();
    for part in text.split('/') {
        match part {
            "." => (),
            ".." => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| refuse(path, "the target leaves the repository"))?
            }
            name => {
                name.parse::<RepoPath>()
                    .map_err(|_| refuse(path, "the target is not a portable relative path"))?;
                depth += 1;
            }
        }
    }
    if depth == 0 {
        return Err(refuse(path, "the target is the repository root"));
    }
    Ok(())
}

pub(crate) fn validate(path: &str, text: &str, destination: &Files) -> io::Result<()> {
    resolve(path, text, destination).map(drop)
}

/// Resolve in the exact immutable file inventory, never through a working link.
pub(crate) fn resolve(path: &str, text: &str, destination: &Files) -> io::Result<(RepoPath, Mode)> {
    if text.starts_with('/') {
        return Err(refuse(path, "the target is absolute"));
    }
    let mut at: Vec<&str> = path
        .rsplit_once('/')
        .map_or_else(Vec::new, |(parent, _)| parent.split('/').collect());
    let mut components = text.split('/').peekable();
    while let Some(part) = components.next() {
        match part {
            "." => (),
            ".." => {
                at.pop()
                    .ok_or_else(|| refuse(path, "the target leaves the repository"))?;
            }
            name => {
                name.parse::<RepoPath>()
                    .ok()
                    .filter(|_| !name.contains('/'))
                    .ok_or_else(|| refuse(path, "the target is not a portable relative path"))?;
                at.push(name);
                if components.peek().is_some() {
                    let prefix = at.join("/");
                    if destination.contains_key(prefix.as_str())
                        || !has_child(destination, &format!("{prefix}/"))
                    {
                        return Err(refuse(
                            path,
                            "a target ancestor is missing or is not an ordinary directory",
                        ));
                    }
                }
            }
        }
    }
    let target = at.join("/");
    if target.is_empty() {
        return Err(refuse(path, "the target is the repository root"));
    }
    match destination.get(target.as_str()) {
        Some((mode @ (Mode::File | Mode::Executable), _)) => {
            Ok((target.parse().map_err(io::Error::other)?, *mode))
        }
        Some(_) => Err(refuse(
            path,
            "the target is another link or a non-file entry",
        )),
        None => {
            let prefix = format!("{target}/");
            if !has_child(destination, &prefix) {
                return Err(refuse(
                    path,
                    "the target does not exist in the destination tree",
                ));
            }
            if path.starts_with(&prefix) {
                return Err(refuse(
                    path,
                    "the target directory contains the link itself",
                ));
            }
            let nested_link = destination
                .range::<str, _>((
                    std::ops::Bound::Included(prefix.as_str()),
                    std::ops::Bound::Unbounded,
                ))
                .take_while(|(next, _)| next.as_str().starts_with(&prefix))
                .any(|(_, (mode, _))| *mode == Mode::Symlink);
            if nested_link {
                return Err(refuse(
                    path,
                    "a directory target contains another symbolic link",
                ));
            }
            Ok((target.parse().map_err(io::Error::other)?, Mode::Directory))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(entries: &[(&str, Mode)]) -> Files {
        entries
            .iter()
            .map(|(path, mode)| {
                (
                    path.parse().unwrap(),
                    (*mode, crate::object::blob_id(path.as_bytes())),
                )
            })
            .collect()
    }

    #[test]
    fn link_targets_stay_inside_the_exact_destination_tree() {
        let files = tree(&[
            ("pkg/brew/ripgrep.rb", Mode::File),
            ("docs/a.md", Mode::File),
            ("docs/inner/b.md", Mode::File),
            ("HomebrewFormula", Mode::Symlink),
            ("loop/self", Mode::Symlink),
            ("loop/x", Mode::File),
        ]);
        validate("HomebrewFormula", "pkg/brew", &files).unwrap();
        validate("HomebrewFormula", "./pkg/brew/ripgrep.rb", &files).unwrap();
        validate("docs/inner/up", "../a.md", &files).unwrap();
        for bad in [
            "/etc/passwd",
            "../outside",
            "pkg/missing",
            "pkg/brew/ripgrep.rb/x",
            "HomebrewFormula",
            "loop",
            ".",
            "pkg//brew",
        ] {
            assert!(validate("link", bad, &files).is_err(), "{bad}");
        }
        assert!(validate("docs/inner/up", "..", &files).is_err());
    }
}
