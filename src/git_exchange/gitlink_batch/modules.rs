//! Optional .gitmodules bytes checked against the resulting typed pin set.
//! Parse literal Git configuration only; no attached config, includes or use of URLs.
use super::*;

const PATH: &str = ".gitmodules";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum ModulesEdit {
    Add { file: PathBuf },
    Replace { expect: String, file: PathBuf },
    Remove { expect: String },
}

#[derive(Debug, Serialize)]
pub struct GitmodulesReceipt {
    pub previous_blob: Option<String>,
    pub next_blob: Option<String>,
}

pub(super) struct PreparedModules {
    path: RepoPath,
    old: Option<ObjectId>,
    new: Option<Vec<u8>>,
}

impl PreparedModules {
    pub(super) fn stage(
        self,
        repo: &Repository,
        writes: &mut Vec<crate::index::StagedEntry>,
        removed: &mut Vec<RepoPath>,
    ) -> io::Result<GitmodulesReceipt> {
        let next_blob = if let Some(bytes) = self.new {
            let blob = repo.pool().put_blob(bytes.as_slice(), bytes.len() as u64)?;
            writes.push(crate::index::StagedEntry {
                path: self.path,
                mode: Mode::File,
                id: blob,
            });
            Some(blob.to_string())
        } else {
            removed.push(self.path);
            None
        };
        Ok(GitmodulesReceipt {
            previous_blob: self.old.map(|id| id.to_string()),
            next_blob,
        })
    }
}

fn prior_blob(repo: &Repository, root: ObjectId) -> io::Result<Option<ObjectId>> {
    let MetadataObject::Tree(entries) = repo.pool().get_metadata(root, Kind::Tree)? else {
        return Err(invalid(
            "Git modules edit requires an exact prior root Tree",
        ));
    };
    let mut old = None;
    for entry in entries {
        let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
        if crate::path::portable_spelling(name) != PATH {
            continue;
        }
        if name != PATH || entry.mode != Mode::File || old.is_some() {
            return Err(invalid(
                "Git modules edit cannot replace a path alias or a nonordinary file",
            ));
        }
        old = Some(entry.child);
    }
    Ok(old)
}

/// Look up the exact native configuration Blob on a reviewed revision.
pub fn gitmodules_blob(repo: &Repository, commit: ObjectId) -> io::Result<Option<ObjectId>> {
    let root = crate::history::load_commit(repo, commit)?.root;
    let blob = prior_blob(repo, root)?;
    if let Some(id) = blob {
        repo.pool().verify_blob(id)?;
    }
    Ok(blob)
}

pub(super) fn prepare_modules(
    repo: &Repository,
    root: ObjectId,
    revision: ObjectId,
    dir: &Path,
    checked: &[Checked],
    edit: ModulesEdit,
    algorithm: GitAlgorithm,
) -> io::Result<PreparedModules> {
    let path: RepoPath = PATH.parse().map_err(io::Error::other)?;
    let old = prior_blob(repo, root)?;
    let (expected, source) = match edit {
        ModulesEdit::Add { file } => (None, Some(file)),
        ModulesEdit::Replace { expect, file } => (Some(expect), Some(file)),
        ModulesEdit::Remove { expect } => (Some(expect), None),
    };
    let mismatch = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "exact prior .gitmodules Blob changed",
        )
    };
    if old.map(|id| id.to_string()) != expected {
        return Err(mismatch());
    }

    let (_, pins) = super::super::gitlink_pins(repo, &crate::selector::Revision::Commit(revision))?;
    let mut result: BTreeMap<_, _> = pins
        .into_iter()
        .map(|pin| (pin.path, pin.algorithm))
        .collect();
    for edit in checked {
        if edit.after.is_some() {
            result.insert(edit.path.as_str().to_owned(), algorithm.name());
        } else {
            result.remove(edit.path.as_str());
        }
    }
    if result.values().any(|name| *name != algorithm.name()) {
        return Err(invalid(
            "Git modules edit mixes Gitlink algorithms in the resulting tree",
        ));
    }
    let desired = result.into_keys().collect::<BTreeSet<_>>();
    let bytes = if let Some(source) = source {
        if source.as_os_str().is_empty() {
            return Err(invalid("Git modules edit needs an explicit file"));
        }
        let bytes = crate::io::read_bounded(
            crate::io::open_regular_nofollow(&dir.join(source))?,
            MAX_PLAN,
        )?;
        if declaration_paths(&bytes)? != desired {
            return Err(invalid(
                ".gitmodules declarations differ from the resulting exact Gitlink paths",
            ));
        }
        if old == Some(crate::object::blob_id(&bytes)) {
            return Err(invalid(
                "Git modules file already has the exact proposed bytes",
            ));
        }
        Some(bytes)
    } else {
        if !desired.is_empty() {
            return Err(invalid(
                "Git modules file cannot be removed while the new tree has Gitlinks",
            ));
        }
        None
    };

    Ok(PreparedModules {
        path,
        old,
        new: bytes,
    })
}

fn declaration_paths(input: &[u8]) -> io::Result<BTreeSet<String>> {
    let config = gix::config::File::from_bytes_no_includes(
        input,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(git_err)?;
    let mut names = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    for section in config.sections() {
        let header = section.header();
        if !header.name().eq_ignore_ascii_case(b"submodule") {
            return Err(invalid(
                ".gitmodules plan accepts only literal submodule sections",
            ));
        }
        let sub = header
            .subsection_name()
            .ok_or_else(|| invalid("submodule needs an explicit name"))?;
        let name = std::str::from_utf8(sub.as_ref()).map_err(io::Error::other)?;
        name.parse::<RepoPath>().map_err(io::Error::other)?;
        if name.starts_with('-') || !names.insert(name.to_owned()) {
            return Err(invalid(
                ".gitmodules contains a duplicate or invalid submodule name",
            ));
        }
        let path = section.body().values("path");
        let url = section.body().values("url");
        let (Some(path), Some(url)) = (single(&path), single(&url)) else {
            return Err(invalid(
                "each .gitmodules section needs one explicit path and URL",
            ));
        };
        let path: RepoPath = std::str::from_utf8(path)
            .map_err(io::Error::other)?
            .parse()
            .map_err(io::Error::other)?;
        let safe_alias = path
            .as_str()
            .split('/')
            .map(crate::path::portable_spelling)
            .collect::<Vec<_>>()
            .join("/");
        if path.as_str().starts_with('-')
            || !aliases.insert(safe_alias)
            || !paths.insert(path.as_str().to_owned())
        {
            return Err(invalid(".gitmodules contains a duplicate or aliased path"));
        }
        if url.is_empty()
            || url.contains(&0)
            || url.starts_with(b"-")
            || url.iter().any(|b| b.is_ascii_control())
        {
            return Err(invalid(".gitmodules contains an invalid submodule URL"));
        }
        let updates = section.body().values("update");
        if !updates.is_empty()
            && !single(&updates)
                .is_some_and(|value| matches!(value, b"checkout" | b"rebase" | b"merge" | b"none"))
        {
            return Err(invalid(".gitmodules contains an unsupported update mode"));
        }
    }
    Ok(paths)
}

fn single<'a>(values: &'a [std::borrow::Cow<'_, gix::bstr::BStr>]) -> Option<&'a [u8]> {
    match values {
        [one] => Some(one.as_ref().as_ref()),
        _ => None,
    }
}
