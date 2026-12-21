use std::{
    collections::BTreeSet,
    fmt,
    io::{self, BufRead, Read},
    path::PathBuf,
    str::FromStr,
};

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

pub(crate) fn valid_part(part: &str) -> bool {
    safe_component_shape(part) && !windows_device_basename(part)
}

/// Admit only the device-name difference at the Git object boundary.
pub(crate) fn retained_git_device_component(part: &str) -> bool {
    safe_component_shape(part) && windows_device_basename(part)
}

fn safe_component_shape(part: &str) -> bool {
    if part.is_empty()
        || part.len() > 255
        || part.contains('/')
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
    true
}

// Reserve Windows devices on every native filesystem path, regardless of OS.
fn windows_device_basename(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    if ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
    {
        return true;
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
                return true;
            }
        }
    }
    false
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

/// Non-overlapping roots for a bounded literal path selection.
pub(crate) struct PathScope(BTreeSet<RepoPath>);
impl PathScope {
    pub(crate) fn new(picks: &[RepoPath], error: &str) -> io::Result<Self> {
        if !(1..=32).contains(&picks.len()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, error));
        }
        Ok(Self::normalize(picks.to_vec()))
    }

    pub(crate) fn from_manifest(reader: impl BufRead, limit: u64) -> io::Result<Self> {
        Ok(Self::normalize(read_literal_path_manifest(reader, limit)?))
    }

    pub(crate) fn normalize(mut sorted: Vec<RepoPath>) -> Self {
        let mut selected = BTreeSet::new();
        sorted.sort_unstable();
        for path in sorted {
            if !Self::covers(&selected, path.as_str()) {
                selected.insert(path);
            }
        }
        Self(selected)
    }

    fn covers(selected: &BTreeSet<RepoPath>, path: &str) -> bool {
        selected.contains(path)
            || path
                .match_indices('/')
                .any(|(i, _)| selected.contains(&path[..i]))
    }

    pub(crate) fn contains(&self, path: &str) -> bool {
        Self::covers(&self.0, path)
    }

    pub(crate) fn roots(&self) -> &BTreeSet<RepoPath> {
        &self.0
    }

    pub(crate) fn descendants(&self, path: &str) -> impl Iterator<Item = &RepoPath> {
        let prefix = format!("{path}/");
        self.0
            .range::<str, _>((
                std::ops::Bound::Included(prefix.as_str()),
                std::ops::Bound::Unbounded,
            ))
            .take_while(move |pick| pick.as_str().starts_with(&prefix))
    }

    pub(crate) fn may_contain(&self, path: &str) -> bool {
        self.descendants(path).next().is_some()
    }
}

/// Parse without deduplicating or coalescing paths. Exact export must
/// validate each explicitly requested entry, including paths below a pick.
pub(crate) fn read_literal_path_manifest(
    mut reader: impl BufRead,
    limit: u64,
) -> io::Result<Vec<RepoPath>> {
    let mut paths = Vec::new();
    let mut charged = 0u64;
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        // At most 4096 path bytes plus CRLF. A full buffer without
        // newline is overlong regardless of later input.
        let n = (&mut reader).take(4098).read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        charged = charged
            .checked_add(n as u64)
            .filter(|&v| v <= limit)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "path manifest exceeds --paths-byte-budget",
                )
            })?;
        let bytes = line
            .strip_suffix(b"\n")
            .map_or(&line[..], |line| line.strip_suffix(b"\r").unwrap_or(line));
        let path = std::str::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "path manifest must be UTF-8"))?
            .parse()
            .map_err(io::Error::other)?;
        paths.push(path);
    }
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path manifest is empty",
        ));
    }
    Ok(paths)
}

/// Conservative portable comparison used before physical publication. The
/// filesystem's no-clobber operation remains the final authority.
pub(crate) fn portable_spelling(value: &str) -> String {
    if value.is_ascii() {
        return value.to_ascii_lowercase();
    }
    unicode_spelling(value)
}

fn unicode_spelling(value: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    value.nfd().flat_map(char::to_lowercase).nfd().collect()
}

#[cfg(test)]
mod spelling_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    #[test]
    fn git_history_device_exception_never_admits_a_worktree_path_or_other_nonportable_name() {
        for name in ["aux.c", "CON.txt", "lpt¹.rs", "com2", "PRN"] {
            assert!(retained_git_device_component(name));
            assert!(name.parse::<RepoPath>().is_err());
        }
        for name in [
            "aux-dir",
            "aux/note",
            "aux.",
            "aux:extra",
            "AUX\\file",
            ".git",
            ".ravel",
            "..",
        ] {
            assert!(!retained_git_device_component(name));
        }
    }

    #[test]
    fn ascii_shortcut_agrees_with_unicode_policy_for_every_byte_and_path_shape() {
        for byte in 0..=127u8 {
            let raw = format!("AbC/{}{}-File", byte as char, (127 - byte) as char);
            assert_eq!(portable_spelling(&raw), unicode_spelling(&raw));
        }
        for raw in [
            "",
            "à/A",
            "A\u{300}/a",
            "İ/Σ/ß",
            "cafe\u{301}/FILE",
            "가/가",
            "work/🦀/Main",
        ] {
            assert_eq!(portable_spelling(raw), unicode_spelling(raw));
        }
    }

    #[test]
    #[ignore = "portable spelling primitive benchmark"]
    fn portable_spelling_comparison() {
        for unicode_rate in [0, 5, 100] {
            let names: Vec<_> = (0..32_768)
                .map(|n| {
                    format!(
                        "Project-{}/Source/FILE-{n:06}{}",
                        n / 128,
                        if n % 100 < unicode_rate { "-Café" } else { "" }
                    )
                })
                .collect();
            let expected: Vec<_> = names.iter().map(|s| unicode_spelling(s)).collect();
            for r in 0..8 {
                let measure = |operation: fn(&str) -> String| {
                    let t = Instant::now();
                    let proposed = black_box(
                        names
                            .iter()
                            .map(|s| operation(black_box(s)))
                            .collect::<Vec<_>>(),
                    );
                    let us = t.elapsed().as_micros();
                    assert_eq!(proposed, expected);
                    us
                };
                let (a, b) = if r % 2 == 0 {
                    (measure(unicode_spelling), measure(portable_spelling))
                } else {
                    let b = measure(portable_spelling);
                    (measure(unicode_spelling), b)
                };
                println!("{unicode_rate},{r},{},{a},{b}", names.len());
            }
        }
    }
}
