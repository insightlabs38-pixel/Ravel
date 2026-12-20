//! Bounded native ignore rules: rooted paths or literal names at any depth.
use crate::path::RepoPath;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

mod git;

const FILE: &str = ".ravelignore";
const MAX_BYTES: u64 = 64 << 10;
const MAX_RULES: usize = 1024;

#[derive(Default)]
pub(crate) struct IgnoreRules {
    any: BTreeSet<String>,
    directory: BTreeSet<String>,
    any_name: BTreeSet<String>,
    directory_name: BTreeSet<String>,
    suffix_name: SuffixRules,
    suffix_rooted: BTreeMap<String, SuffixRules>,
    use_gitignore: bool,
    git: Option<git::GitRules>,
}

#[derive(Default)]
struct SuffixRules {
    any: BTreeSet<String>,
    directory: BTreeSet<String>,
}

impl SuffixRules {
    fn add(&mut self, suffix: String, only_directory: bool) {
        if only_directory {
            self.directory.insert(suffix);
        } else {
            self.any.insert(suffix);
        }
    }

    fn is_empty(&self) -> bool {
        self.any.is_empty() && self.directory.is_empty()
    }

    fn matches(&self, basename: &str, is_directory: bool) -> bool {
        if self.is_empty() {
            return false;
        }
        basename.match_indices('.').any(|(offset, _)| {
            let tail = &basename[offset..];
            self.any.contains(tail) || (is_directory && self.directory.contains(tail))
        })
    }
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
        let mut rules = Self::parse(text)?;
        if rules.use_gitignore {
            rules.git = Some(git::GitRules::new(root.try_clone()?));
        }
        Ok(rules)
    }

    fn parse(text: &str) -> io::Result<Self> {
        let mut result = Self::default();
        let mut count = 0;
        for (index, line) in text.lines().enumerate() {
            let x = line.trim();
            if x.is_empty() || x.starts_with('#') {
                continue;
            }
            if x == ":gitignore" {
                result.use_gitignore = true;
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
                        ".ravelignore line {} needs a literal portable path, **/NAME, or *.SUFFIX",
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
            let (parent, basename) = name.rsplit_once('/').unwrap_or(("", name));
            if let Some(suffix) = basename.strip_prefix('*') {
                if suffix.len() < 2 || !suffix.starts_with('.') {
                    return Err(bad());
                }
                // The sole wildcard is the leading star in a basename.
                // Parse the remaining suffix using the ordinary portable
                // component rules, rather than building a glob automaton.
                let suffix: RepoPath = suffix.parse().map_err(|_| bad())?;
                let rule = if name_rule || (parent.is_empty() && !line.trim().starts_with('/')) {
                    &mut result.suffix_name
                } else {
                    if !parent.is_empty() {
                        let _: RepoPath = parent.parse().map_err(|_| bad())?;
                    }
                    result.suffix_rooted.entry(parent.to_owned()).or_default()
                };
                rule.add(suffix.as_str().to_owned(), only_directory);
                continue;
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

    pub(crate) fn matches_worktree(&self, path: &str, directory: bool) -> io::Result<bool> {
        if self.matches(path, directory) {
            return Ok(true);
        }
        self.git
            .as_ref()
            .map_or(Ok(false), |git| git.matches(path, directory))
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
        if !self.any_name.is_empty() || !self.directory_name.is_empty() {
            let mut parts = path.rsplit('/');
            let leaf = parts.next().unwrap_or(path);
            if self.any_name.contains(leaf)
                || (is_directory && self.directory_name.contains(leaf))
                || parts
                    .any(|name| self.any_name.contains(name) || self.directory_name.contains(name))
            {
                return true;
            }
        }
        if self.suffix_name.is_empty() && self.suffix_rooted.is_empty() {
            return false;
        }
        let matches = |entry: &str, directory| {
            let (parent, basename) = entry.rsplit_once('/').unwrap_or(("", entry));
            self.suffix_name.matches(basename, directory)
                || self
                    .suffix_rooted
                    .get(parent)
                    .is_some_and(|rule| rule.matches(basename, directory))
        };
        matches(path, is_directory)
            || path
                .match_indices('/')
                .any(|(cut, _)| matches(&path[..cut], true))
    }
}

#[cfg(test)]
mod tests {
    use super::IgnoreRules;

    #[test]
    fn suffixes_distinguish_literal_parents_and_unanchored_basenames() {
        let rules = IgnoreRules::parse("*.log\n**/*.swp\n/*.bak\ncache/*.tar.gz/\n").unwrap();
        for (path, is_dir) in [
            ("root.log", false),
            ("nested/root.log", false),
            ("deep/vim.swp", false),
            ("root.bak", false),
            ("cache/data.tar.gz", true),
            ("cache/data.tar.gz/chunk", false),
        ] {
            assert!(rules.matches(path, is_dir), "{path}");
        }
        for (path, is_dir) in [
            ("nested/root.bak", false),
            ("pkg/cache/data.tar.gz", true),
            ("cache/data.tar.gz", false),
            ("cache/inner/data.tar.gz", true),
            ("root.log.keep", false),
            ("foo.LOG", false),
        ] {
            assert!(!rules.matches(path, is_dir), "{path}");
        }
        for rule in [
            "**/*",
            "file*.log",
            "*.log?",
            "nested*/*.log",
            "**/nested/*.log",
        ] {
            assert!(IgnoreRules::parse(rule).is_err(), "{rule}");
        }
    }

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
