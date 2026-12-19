//! Bounded native ignore rules: rooted paths or literal names at any depth.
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
    any_name: BTreeSet<String>,
    directory_name: BTreeSet<String>,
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
            let bad = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        ".ravelignore line {} needs a literal portable root-relative path or **/NAME",
                        index + 1
                    ),
                )
            };
            // Recognize the unanchored form before stripping a root slash.
            let (name_rule, x) = match x.strip_prefix("**/") {
                Some(name) => (true, name),
                None => (false, x.strip_prefix('/').unwrap_or(x)),
            };
            let (only_directory, name) = match x.strip_suffix('/') {
                Some(name) => (true, name),
                None => (false, x),
            };
            if name.starts_with('!')
                || name.chars().any(|c| matches!(c, '[' | ']'))
                || (name_rule && name.contains('/'))
            {
                return Err(bad());
            }
            let parsed: RepoPath = name.parse().map_err(|_| bad())?;
            let set = match (name_rule, only_directory) {
                (false, false) => &mut result.any,
                (false, true) => &mut result.directory,
                (true, false) => &mut result.any_name,
                (true, true) => &mut result.directory_name,
            };
            set.insert(parsed.as_str().to_owned());
        }
        Ok(result)
    }

    pub(crate) fn matches(&self, path: &str, is_directory: bool) -> bool {
        let rooted = !self.any.is_empty() || !self.directory.is_empty();
        if rooted
            && (self.any.contains(path)
                || (is_directory && self.directory.contains(path))
                || path.match_indices('/').any(|(cut, _)| {
                    self.any.contains(&path[..cut]) || self.directory.contains(&path[..cut])
                }))
        {
            return true;
        }
        if self.any_name.is_empty() && self.directory_name.is_empty() {
            return false;
        }
        let mut parts = path.rsplit('/');
        let leaf = parts.next().unwrap_or(path);
        self.any_name.contains(leaf)
            || (is_directory && self.directory_name.contains(leaf))
            || parts.any(|name| self.any_name.contains(name) || self.directory_name.contains(name))
    }
}

#[cfg(test)]
mod tests {
    use super::IgnoreRules;

    #[test]
    fn literal_name_rules_apply_to_real_directories_and_ancestors() {
        let rules = IgnoreRules::parse("**/target/\n**/.DS_Store\n/root-only/\n").unwrap();
        for (path, directory) in [
            ("target", true),
            ("target/hidden", false),
            ("a/target", true),
            ("a/b/target/hidden", false),
            (".DS_Store", false),
            ("a/.DS_Store", true),
            ("a/.DS_Store/hidden", false),
            ("root-only/hidden", false),
        ] {
            assert!(rules.matches(path, directory), "{path}");
        }
        for path in [
            "target",
            "a/target",
            "a/Target/visible",
            "a/target-output/visible",
            "a/root-only/visible",
            "a/visible.DS_Store",
        ] {
            assert!(!rules.matches(path, false), "{path}");
        }
        for bad in [
            "**/",
            "**/a/b",
            "/**/target",
            "**/*",
            "**/[ab]",
            "!**/a",
            "**/../",
        ] {
            assert!(IgnoreRules::parse(bad).is_err(), "{bad}");
        }
    }
}
