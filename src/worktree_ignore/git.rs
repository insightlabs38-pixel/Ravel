//! Opt-in, worktree-local Git ignore matching using Gitoxide's glob rules.
//! This never reads parent Git configuration or per-user excludes.
use super::*;
use gix::{
    bstr::ByteSlice,
    glob::{Pattern, pattern::Case, wildmatch},
};
use std::{cell::RefCell, rc::Rc};

const CACHE_BYTES: usize = 8 << 20;
const CACHE_DIRS: usize = 8192;

pub(super) struct GitRules {
    root: Dir,
    cache: RefCell<Cache>,
    ignored_dirs: RefCell<BTreeMap<String, bool>>,
}

#[derive(Default)]
struct Cache {
    lists: BTreeMap<String, Rc<Vec<Pattern>>>,
    size: usize,
}

impl GitRules {
    pub(super) fn new(root: Dir) -> Self {
        Self {
            root,
            cache: RefCell::default(),
            ignored_dirs: RefCell::default(),
        }
    }

    pub(super) fn matches(&self, path: &str, directory: bool) -> io::Result<bool> {
        // A later negation cannot revive an ancestor already excluded by Git.
        // Explicit recursive entry points must honor this just like full scans.
        for (slash, _) in path.match_indices('/') {
            if self.directory_excluded(&path[..slash])? {
                return Ok(true);
            }
        }
        if directory {
            self.directory_excluded(path)
        } else {
            self.single(path, false)
        }
    }

    fn directory_excluded(&self, path: &str) -> io::Result<bool> {
        if let Some(&value) = self.ignored_dirs.borrow().get(path) {
            return Ok(value);
        }
        let ignored = self.single(path, true)?;
        let mut cache = self.ignored_dirs.borrow_mut();
        if cache.len() == CACHE_DIRS {
            cache.clear();
        }
        cache.insert(path.to_owned(), ignored);
        Ok(ignored)
    }

    fn single(&self, path: &str, directory: bool) -> io::Result<bool> {
        // Most specific file first, its last matching rule wins. A file
        // without a decision inherits the containing directory's rules.
        for (offset, _) in path.rmatch_indices('/') {
            if let Some(verdict) = match_list(
                self.list(&path[..offset])?.as_ref(),
                &path[offset + 1..],
                directory,
            ) {
                return Ok(verdict);
            }
        }
        Ok(match_list(self.list("")?.as_ref(), path, directory).unwrap_or(false))
    }

    fn list(&self, directory: &str) -> io::Result<Rc<Vec<Pattern>>> {
        if let Some(result) = self.cache.borrow().lists.get(directory) {
            return Ok(result.clone());
        }
        let directory_handle = if directory.is_empty() {
            self.root.try_clone()?
        } else {
            crate::restore::open_parent(self.root.try_clone()?, directory)?
        };
        let bytes = load_gitignore(&directory_handle)?;
        let patterns = Rc::new(parse(&bytes));
        let weight =
            directory.len() + 96 + bytes.len() + patterns.len() * std::mem::size_of::<Pattern>();
        let mut cache = self.cache.borrow_mut();
        if cache.size + weight > CACHE_BYTES || cache.lists.len() == CACHE_DIRS {
            *cache = Cache::default();
        }
        cache.size += weight;
        cache.lists.insert(directory.to_owned(), patterns.clone());
        Ok(patterns)
    }
}

fn load_gitignore(dir: &Dir) -> io::Result<Vec<u8>> {
    const NAME: &str = ".gitignore";
    match dir.symlink_metadata(NAME) {
        Ok(meta) if meta.file_type().is_symlink() => return Ok(Vec::new()),
        Ok(meta) if meta.is_file() => (),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                ".gitignore is not an ordinary file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = dir.open_with(NAME, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            ".gitignore changed during discovery",
        ));
    }
    crate::io::read_bounded(file, MAX_BYTES)
}

fn parse(bytes: &[u8]) -> Vec<Pattern> {
    bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .split(|&b| b == b'\n')
        .filter_map(|row| {
            let mut line = row.strip_suffix(b"\r").unwrap_or(row);
            if line.first() == Some(&b'#') {
                return None;
            }
            while let Some(prefix) = line.strip_suffix(b" ") {
                let escape = prefix.iter().rev().take_while(|&&b| b == b'\\').count();
                if escape % 2 != 0 {
                    break;
                }
                line = prefix;
            }
            Pattern::from_bytes(line)
        })
        .collect()
}

fn match_list(list: &[Pattern], path: &str, directory: bool) -> Option<bool> {
    let basename = path.rfind('/').map(|slash| slash + 1);
    list.iter()
        .rev()
        .find(|pattern| {
            pattern.matches_repo_relative_path(
                path.as_bytes().as_bstr(),
                basename,
                Some(directory),
                Case::Sensitive,
                wildmatch::Mode::NO_MATCH_SLASH_LITERAL,
            )
        })
        .map(|rule| !rule.is_negative())
}
