//! Explicit fresh exports of link-bearing native trees. Not worktree switching.
use super::*;

const MAX_LINK_BYTES: usize = 16 << 20;

#[derive(Debug, Serialize)]
pub struct MaterializedWithLinks {
    #[serde(flatten)]
    pub tree: Materialized,
    pub links: usize,
}

impl Repository {
    /// Preserve portable relative link text only when lookup stays in the
    /// exact exported manifest. No output leaf is reachable until complete.
    pub fn materialize_with_safe_links(
        &self,
        revision: &Revision,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<MaterializedWithLinks> {
        let found = self.inspect_revision(revision)?;
        let picks = (!paths.is_empty())
            .then(|| selected_paths(paths))
            .transpose()?;
        let mut manifest = Manifest::collect_with_links(
            found.commit.root,
            picks.as_ref(),
            |id| self.pool().get_metadata(id, Kind::Tree),
            true,
        )?;
        let verified = prepare_links(&mut manifest, picks.as_ref(), &BTreeSet::new(), |_| {
            self.pool()
        })?;
        write_checked(self, found.id, manifest, into, &verified)
    }
}

pub(super) fn write_checked(
    repo: &Repository,
    commit: ObjectId,
    manifest: Manifest,
    into: &Path,
    verified: &[(RepoPath, String)],
) -> io::Result<MaterializedWithLinks> {
    crate::bundle::restore_new(
        into,
        |private| {
            let tree = write_materialized(
                commit,
                manifest,
                private,
                true,
                MaterializeRoot::Private,
                |id, output| repo.pool().copy_blob(id, output),
            )?;
            publish_links(private, verified)?;
            Ok(MaterializedWithLinks {
                tree,
                links: verified.len(),
            })
        },
        || {},
    )
}

pub(super) fn prepare_links<'pool>(
    manifest: &mut Manifest,
    picks: Option<&BTreeSet<String>>,
    mounts: &BTreeSet<String>,
    pool_for: impl Fn(ObjectId) -> &'pool crate::pool::LoosePool,
) -> io::Result<Vec<(RepoPath, String)>> {
    let links: BTreeSet<&str> = manifest
        .entries
        .iter()
        .filter(|(_, (mode, _))| *mode == Mode::Symlink)
        .map(|(path, _)| path.as_str())
        .collect();
    let mut retained = 0usize;
    let mut verified = Vec::<(RepoPath, String)>::with_capacity(links.len().min(1_024));
    for &path in &links {
        let (_, id) = manifest.entries[path];
        let mut contents = Vec::new();
        pool_for(id).copy_framed_blob(id, &mut contents, |len, output| {
            if len == 0 || len > MAX_LINK_TARGET {
                return Err(invalid("exported symbolic link target exceeds its bound"));
            }
            retained = retained
                .checked_add(len as usize + path.len() + 48)
                .filter(|&total| total <= MAX_LINK_BYTES)
                .ok_or_else(|| invalid("symbolic link export exceeds its memory budget"))?;
            output.reserve_exact(len as usize);
            Ok(())
        })?;
        let text = String::from_utf8(contents)
            .map_err(|_| invalid("exported symbolic link target must be UTF-8"))?;
        validate(path, &text, manifest, &links, picks, mounts)?;
        verified.push((path.parse().map_err(io::Error::other)?, text));
    }
    drop(links);
    manifest
        .entries
        .retain(|_, (mode, _)| *mode != Mode::Symlink);
    Ok(verified)
}

pub(super) fn publish_links(private: &Path, verified: &[(RepoPath, String)]) -> io::Result<()> {
    let root = Dir::open_ambient_dir(private, ambient_authority())?;
    for (path, target) in verified {
        let (parent, name) = entry_location(path);
        let directory = if parent.is_empty() {
            root.try_clone()?
        } else {
            open_parent(root.try_clone()?, parent)?
        };
        // Destination uses the already opened no-follow parent.
        // Source is exact verified literal data, not dereferenced.
        rustix::fs::symlinkat(target.as_str(), &directory, name)?;
        sync_dir(&directory)?;
    }
    sync_dir(&root)?;
    Ok(())
}

fn owner_of<'p>(path: &'p str, mounts: &BTreeSet<String>) -> Option<&'p str> {
    if mounts.contains(path) {
        return Some(path);
    }
    path.match_indices('/')
        .rev()
        .map(|(cut, _)| &path[..cut])
        .find(|prefix| mounts.contains(*prefix))
}

fn validate(
    path: &str,
    text: &str,
    manifest: &Manifest,
    links: &BTreeSet<&str>,
    picks: Option<&BTreeSet<String>>,
    mounts: &BTreeSet<String>,
) -> io::Result<()> {
    let refuse = |reason: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cannot preserve symbolic link {path}: {reason}"),
        )
    };
    let mut at: Vec<&str> = path
        .rsplit_once('/')
        .map_or_else(Vec::new, |(parent, _)| parent.split('/').collect());
    let origin = owner_of(path, mounts);
    let mut components = text.split('/').peekable();
    while let Some(part) = components.next() {
        match part {
            "." => (),
            ".." => {
                at.pop()
                    .ok_or_else(|| refuse("the target leaves the fresh export"))?;
            }
            name => {
                name.parse::<RepoPath>()
                    .map_err(|_| refuse("the target is not a portable relative path"))?;
                at.push(name);
                if components.peek().is_some()
                    && !manifest
                        .entries
                        .get(at.join("/").as_str())
                        .is_some_and(|(mode, _)| *mode == Mode::Directory)
                {
                    return Err(refuse(
                        "a target ancestor is missing or is not an ordinary directory",
                    ));
                }
            }
        }
        if !mounts.is_empty() && owner_of(&at.join("/"), mounts) != origin {
            return Err(refuse("the target crosses an independent Gitlink boundary"));
        }
    }
    let target = at.join("/");
    match manifest.entries.get(target.as_str()) {
        Some((Mode::File | Mode::Executable, _)) => Ok(()),
        Some((Mode::Directory, _)) => {
            // This also refuses an alias to an ancestor, and makes directory
            // cycles impossible without traversing another link.
            if picks.is_some_and(|paths| {
                !paths.contains(&target)
                    && !target
                        .match_indices('/')
                        .any(|(cut, _)| paths.contains(&target[..cut]))
            }) {
                return Err(refuse(
                    "the full directory target must be selected explicitly",
                ));
            }
            let prefix = format!("{target}/");
            if mounts
                .range(prefix.clone()..)
                .next()
                .is_some_and(|name| name.starts_with(&prefix))
            {
                return Err(refuse(
                    "a directory target contains an independent Gitlink mount",
                ));
            }
            if links
                .range(prefix.as_str()..)
                .next()
                .is_some_and(|link| link.starts_with(&prefix))
            {
                return Err(refuse("a directory target contains another symbolic link"));
            }
            Ok(())
        }
        _ => Err(refuse("the target is missing, unselected, or another link")),
    }
}
