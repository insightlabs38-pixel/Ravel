//! Validate a set of exact independent Gitlink edits and publish one native
//! Commit without switching branch, opening a worktree, or editing .gitmodules.
use super::*;
use crate::path::RepoPath;
use serde::Deserialize;

mod modules;
pub use modules::{GitmodulesReceipt, gitmodules_blob};
use modules::{ModulesEdit, prepare_modules};

const MAX_PLAN: u64 = 4 << 20;
const MAX_EDITS: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: u8,
    algorithm: String,
    #[serde(default)]
    edits: Vec<Edit>,
    gitmodules: Option<ModulesEdit>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
enum Edit {
    Add {
        path: String,
        new: String,
        donor: PathBuf,
    },
    Repin {
        path: String,
        expect: String,
        new: String,
        donor: PathBuf,
    },
    Remove {
        path: String,
        expect: String,
    },
}

impl Edit {
    fn path(&self) -> &str {
        match self {
            Self::Add { path, .. } | Self::Repin { path, .. } | Self::Remove { path, .. } => path,
        }
    }

    fn expected(&self) -> Option<&str> {
        match self {
            Self::Add { .. } => None,
            Self::Repin { expect, .. } | Self::Remove { expect, .. } => Some(expect),
        }
    }

    fn approved(&self) -> Option<(&Path, &str)> {
        match self {
            Self::Add { new, donor, .. } | Self::Repin { new, donor, .. } => Some((donor, new)),
            Self::Remove { .. } => None,
        }
    }
}

pub struct GitlinkBatchRequest<'a> {
    pub plan: &'a Path,
    pub branch: &'a BranchName,
    pub expect_native: ObjectId,
    pub author: crate::format::Identity,
    pub message: Vec<u8>,
    pub object_budget: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct GitlinkBatch {
    pub branch: String,
    pub previous_native: String,
    pub native_commit: String,
    pub algorithm: &'static str,
    pub edits: Vec<GitlinkBatchRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gitmodules: Option<GitmodulesReceipt>,
}

#[derive(Debug, Serialize)]
pub struct GitlinkBatchRow {
    pub path: String,
    pub previous_git: Option<String>,
    pub next_git: Option<String>,
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "inactive branch or exact Gitlink pin changed",
    )
}

fn parse_id(id: &str, algorithm: GitAlgorithm) -> io::Result<GitId> {
    let parsed = GitId::from_hex(id.as_bytes()).map_err(git_err)?;
    if parsed.kind() != algorithm.hash() || parsed.is_null() || parsed.to_string() != id {
        return Err(invalid(
            "Gitlink edit requires a full canonical Commit ID in the planned algorithm",
        ));
    }
    Ok(parsed)
}

fn bound_paths(edits: Vec<Edit>) -> io::Result<BTreeMap<RepoPath, Edit>> {
    use std::collections::btree_map::Entry;
    #[derive(Default)]
    struct Prefix {
        terminal: bool,
        has_children: bool,
    }
    let mut paths = BTreeMap::new();
    let mut edges = BTreeMap::<(usize, String), (String, usize)>::new();
    let mut nodes = vec![Prefix::default()];
    for edit in edits {
        let path: RepoPath = edit.path().parse().map_err(io::Error::other)?;
        let creating = matches!(&edit, Edit::Add { .. });
        let mut root = 0;
        for (depth, part) in path.as_str().split('/').enumerate() {
            let spelling = crate::path::portable_spelling(part);
            if creating
                && matches!(
                    spelling.as_str(),
                    ".gitmodules" | ".gitattributes" | ".gitignore" | ".mailmap"
                )
            {
                return Err(invalid(
                    "Gitlink plan cannot create a Git control-file path",
                ));
            }
            if depth == 256 {
                return Err(invalid("Gitlink edit path exceeds depth 256"));
            }
            if nodes[root].terminal {
                return Err(invalid("Gitlink plan contains overlapping edit paths"));
            }
            root = match edges.entry((root, spelling)) {
                Entry::Occupied(row) => {
                    let (spelling, child) = row.get();
                    if spelling != part {
                        return Err(invalid("Gitlink plan contains a portable spelling alias"));
                    }
                    *child
                }
                Entry::Vacant(row) => {
                    nodes[root].has_children = true;
                    let child = nodes.len();
                    nodes.push(Prefix::default());
                    row.insert((part.to_owned(), child));
                    child
                }
            };
        }
        if nodes[root].terminal {
            return Err(invalid("Gitlink plan contains a duplicate path"));
        }
        if nodes[root].has_children {
            return Err(invalid("Gitlink plan contains overlapping edit paths"));
        }
        nodes[root].terminal = true;
        paths.insert(path, edit);
    }
    Ok(paths)
}

fn planned_entries(
    repo: &Repository,
    root: ObjectId,
    paths: &BTreeMap<RepoPath, Edit>,
) -> io::Result<BTreeMap<RepoPath, (Mode, ObjectId)>> {
    let mut observed = BTreeMap::new();
    let first = paths
        .keys()
        .map(|path| (path, path.as_str()))
        .collect::<Vec<_>>();
    let mut visit = vec![(root, first)];
    // Resolve every requested prefix in a single pass per visited
    // directory occurrence, including portable spelling of missing names.
    while let Some((tree, requests)) = visit.pop() {
        let MetadataObject::Tree(entries) = repo.pool().get_metadata(tree, Kind::Tree)? else {
            return Err(invalid("Gitlink plan needs an exact parent Tree"));
        };
        let mut children = BTreeMap::new();
        for (path, rest) in requests {
            let (leaf, tail) = rest.split_once('/').unwrap_or((rest, ""));
            children
                .entry(leaf)
                .or_insert_with(Vec::new)
                .push((path, tail));
        }
        let mut missing = BTreeSet::new();
        for (leaf, members) in children {
            let Ok(offset) =
                entries.binary_search_by(|entry| entry.name.as_slice().cmp(leaf.as_bytes()))
            else {
                missing.insert(crate::path::portable_spelling(leaf));
                continue;
            };
            let entry = &entries[offset];
            if let [(path, "")] = members.as_slice() {
                observed.insert((*path).clone(), (entry.mode, entry.child));
                continue;
            }
            if entry.mode != Mode::Directory {
                return Err(invalid(
                    "Gitlink path ancestor must be an ordinary directory",
                ));
            }
            visit.push((entry.child, members));
        }
        if !missing.is_empty() {
            for entry in entries {
                let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
                if missing.contains(&crate::path::portable_spelling(name)) {
                    return Err(invalid("Gitlink edit would alias an existing tree path"));
                }
            }
        }
    }
    Ok(observed)
}

struct Checked {
    path: RepoPath,
    before: Option<GitId>,
    after: Option<GitId>,
}

pub fn apply_gitlink_batch(
    repo: &Repository,
    request: GitlinkBatchRequest<'_>,
) -> io::Result<GitlinkBatch> {
    if request.author.name.is_empty()
        || request.author.email.is_empty()
        || request.message.is_empty()
    {
        return Err(invalid(
            "Gitlink edit plan requires an author and a nonempty message",
        ));
    }
    if repo.current_branch()? == *request.branch
        || repo.read_branch(request.branch)? != Some(request.expect_native)
    {
        return Err(changed());
    }
    let root = crate::history::load_commit(repo, request.expect_native)?.root;
    let budget = crate::verify::graph_budget(request.object_budget)?;
    let input = crate::io::open_regular_nofollow(request.plan)?;
    let plan: Plan = serde_json::from_slice(&crate::io::read_bounded(input, MAX_PLAN)?)
        .map_err(io::Error::other)?;
    if plan.schema != 1
        || plan.edits.len() > MAX_EDITS
        || (plan.edits.is_empty() && plan.gitmodules.is_none())
    {
        return Err(invalid(
            "Gitlink plan requires schema 1 and an edit, with at most 4096 pin changes",
        ));
    }
    let algorithm: GitAlgorithm = plan.algorithm.parse()?;
    let dir = request
        .plan
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let paths = bound_paths(plan.edits)?;
    let mut checked = Vec::with_capacity(paths.len());
    let mut donors = BTreeMap::<PathBuf, BTreeSet<GitId>>::new();
    let observed = planned_entries(repo, root, &paths)?;
    for (path, edit) in paths {
        let found = observed.get(&path).copied();
        let before = if let Some(expected) = edit.expected() {
            let Some((Mode::Gitlink, exact)) = found else {
                return Err(changed());
            };
            let expected = parse_id(expected, algorithm)?;
            if read_gitlink(repo, exact)? != expected {
                return Err(changed());
            }
            Some(expected)
        } else {
            if found.is_some() {
                return Err(invalid(
                    "new Gitlink cannot replace any existing tree entry",
                ));
            }
            None
        };
        let after = if let Some((source, id)) = edit.approved() {
            let id = parse_id(id, algorithm)?;
            if Some(id) == before {
                return Err(invalid(
                    "Gitlink already points at the exact selected Commit",
                ));
            }
            if source.as_os_str().is_empty() {
                return Err(invalid("Gitlink needs an explicit local Git donor"));
            }
            let source = dir.join(source);
            donors.entry(source).or_default().insert(id);
            Some(id)
        } else {
            None
        };
        checked.push(Checked {
            path,
            before,
            after,
        });
    }

    let modules = plan
        .gitmodules
        .map(|edit| {
            prepare_modules(
                repo,
                root,
                request.expect_native,
                dir,
                &checked,
                edit,
                algorithm,
            )
        })
        .transpose()?;

    // Validate immutable donor objects per explicit donor without holding
    // one Git object database and its descriptors per path.
    for (source, ids) in donors {
        let donor = open_local(&source)?;
        if donor.object_hash() != algorithm.hash() {
            return Err(invalid(
                "Gitlink algorithm does not match its approved donor",
            ));
        }
        for id in ids {
            read_git_object(&donor, id, GitKind::Commit)?
                .try_into_commit()
                .map_err(git_err)?
                .decode()
                .map_err(git_err)?;
        }
    }

    let mut changed_paths = Vec::new();
    let mut removed = Vec::new();
    let mut edits = Vec::with_capacity(checked.len());
    for Checked {
        path,
        before,
        after,
    } in checked
    {
        edits.push(GitlinkBatchRow {
            path: path.as_str().to_owned(),
            previous_git: before.map(|id| id.to_string()),
            next_git: after.map(|id| id.to_string()),
        });
        if let Some(id) = after {
            let bytes = id.as_slice();
            let stored = repo.pool().put_blob(bytes, bytes.len() as u64)?;
            changed_paths.push(crate::index::StagedEntry {
                path,
                mode: Mode::Gitlink,
                id: stored,
            });
        } else {
            removed.push(path);
        }
    }
    let modules = modules
        .map(|prepared| prepared.stage(repo, &mut changed_paths, &mut removed))
        .transpose()?;
    let root = repo.edit_tree(Some(root), changed_paths, removed)?;
    let new = repo.pool().put_metadata(&MetadataObject::Commit(Commit {
        root,
        parents: vec![request.expect_native],
        author: request.author.clone(),
        committer: request.author,
        message: request.message,
        git_witness: None,
    }))?;
    if repo.advance_inactive_branch_with_object_budget(
        request.branch,
        request.expect_native,
        new,
        Some(budget),
    )? != crate::refs::RefUpdate::Applied
    {
        return Err(changed());
    }
    Ok(GitlinkBatch {
        branch: request.branch.as_str().to_owned(),
        previous_native: request.expect_native.to_string(),
        native_commit: new.to_string(),
        algorithm: algorithm.name(),
        edits,
        gitmodules: modules,
    })
}
