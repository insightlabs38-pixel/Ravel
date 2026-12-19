//! A bounded native root ignore file. No glob engine or Git behavior is assumed.
use crate::path::RepoPath;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{collections::BTreeSet, io, path::Path};

const FILE: &str = ".ravelignore";
const MAX_BYTES: u64 = 64 << 10;
const MAX_RULES: usize = 1024;

#[derive(Default)]
pub(crate) struct IgnoreRules {
    any: BTreeSet<String>,
    directory: BTreeSet<String>,
}

impl IgnoreRules {
    pub(crate) fn load(root: &Dir) -> io::Result<Self> {
        let name = Path::new(FILE);
        match root.symlink_metadata(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(meta) if meta.is_file() => (),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    ".ravelignore must be an ordinary root file",
                ));
            }
            Err(e) => return Err(e),
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let file = root.open_with(name, &options)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".ravelignore must be an ordinary root file",
            ));
        }
        let bytes = crate::io::read_bounded(file, MAX_BYTES)?;
        let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        Self::parse(text)
    }

    fn parse(text: &str) -> io::Result<Self> {
        let mut result = Self::default();
        let mut count = 0;
        for (index, line) in text.lines().enumerate() {
            let x = line.trim();
            if x.is_empty() || x.starts_with('#') {
                continue;
            }
            count += 1;
            if count > MAX_RULES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    ".ravelignore exceeds 1024 rules",
                ));
            }
            let x = x.strip_prefix('/').unwrap_or(x);
            let bad = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        ".ravelignore line {} needs a literal portable root-relative path",
                        index + 1
                    ),
                )
            };
            if x.starts_with('!') || x.chars().any(|c| matches!(c, '[' | ']')) {
                return Err(bad());
            }
            if let Some(folder) = x.strip_suffix('/') {
                let parsed: RepoPath = folder.parse().map_err(|_| bad())?;
                result.directory.insert(parsed.as_str().to_owned());
            } else {
                let parsed: RepoPath = x.parse().map_err(|_| bad())?;
                result.any.insert(parsed.as_str().to_owned());
            }
        }
        Ok(result)
    }

    pub(crate) fn matches(&self, path: &str, is_directory: bool) -> bool {
        if self.any.is_empty() && self.directory.is_empty() {
            return false;
        }
        self.any.contains(path)
            || (is_directory && self.directory.contains(path))
            || path.match_indices('/').any(|(cut, _)| {
                self.any.contains(&path[..cut]) || self.directory.contains(&path[..cut])
            })
    }
}
