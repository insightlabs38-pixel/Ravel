use std::{fmt, path::PathBuf, str::FromStr};

/// Canonical portable path for a repository entry, not filesystem authorization.
/// Callers must still prevent symlink traversal while opening or materializing entries.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RepoPath(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidRepoPath;

impl fmt::Display for InvalidRepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "expected a portable relative repository path without internal or special components",
        )
    }
}

impl std::error::Error for InvalidRepoPath {}

impl FromStr for RepoPath {
    type Err = InvalidRepoPath;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > 4096 || !value.split('/').all(valid_part) {
            return Err(InvalidRepoPath);
        }
        Ok(Self(value.to_owned()))
    }
}

fn valid_part(part: &str) -> bool {
    if part.is_empty()
        || part.len() > 255
        || part.ends_with(['.', ' '])
        || [".ravel", ".ravel-project", ".git"]
            .iter()
            .any(|name| part.eq_ignore_ascii_case(name))
        || part
            .chars()
            .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
    {
        return false;
    }
    // Reserve Windows device names on every platform to keep object trees portable.
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    if ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
    {
        return false;
    }
    for prefix in ["com", "lpt"] {
        if let Some(head) = stem.get(..prefix.len()) {
            if head.eq_ignore_ascii_case(prefix)
                && matches!(
                    stem.get(prefix.len()..),
                    Some(
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                )
            {
                return false;
            }
        }
    }
    true
}

impl std::borrow::Borrow<str> for RepoPath {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl RepoPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn to_native(&self) -> PathBuf {
        self.0.split('/').collect()
    }
}

/// Conservative portable comparison used before physical publication. The
/// filesystem's no-clobber operation remains the final authority.
pub(crate) fn portable_spelling(value: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    value.nfd().flat_map(char::to_lowercase).nfd().collect()
}
