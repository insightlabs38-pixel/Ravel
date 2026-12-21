use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Roots {
    pub repository: Option<PathBuf>,
    pub project: Option<PathBuf>,
}

impl Roots {
    /// Discover each domain independently. A project may contain several repositories.
    pub fn discover(start: &Path) -> io::Result<Self> {
        let anchor = resolve_start(start)?;
        if !anchor.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "start path is not a directory",
            ));
        }
        let mut roots = Self {
            repository: None,
            project: None,
        };
        for dir in anchor.ancestors() {
            if roots.repository.is_none() && marker(dir, ".ravel")? {
                roots.repository = Some(dir.to_owned());
            }
            if roots.project.is_none() && marker(dir, ".ravel-project")? {
                roots.project = Some(dir.to_owned());
            }
            if roots.repository.is_some() && roots.project.is_some() {
                break;
            }
        }
        Ok(roots)
    }
    /// Resolve only the requested domain. Broken Project metadata must not
    /// make a standalone repository unusable (or vice versa).
    pub fn discover_repository(start: &Path) -> io::Result<Option<PathBuf>> {
        discover_one(start, ".ravel")
    }

    pub fn discover_project(start: &Path) -> io::Result<Option<PathBuf>> {
        discover_one(start, ".ravel-project")
    }
}

/// Name the directory a user typed when it cannot be resolved at all.
fn resolve_start(start: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(start)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", start.display())))
}

fn discover_one(start: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    let anchor = resolve_start(start)?;
    if !anchor.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "start path is not a directory",
        ));
    }
    for parent in anchor.ancestors() {
        if marker(parent, name)? {
            return Ok(Some(parent.to_owned()));
        }
    }
    Ok(None)
}

fn marker(dir: &Path, name: &str) -> io::Result<bool> {
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not an ordinary metadata directory", path.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    }
}
