//! Exact link copies for complete and declared isolated task views.
use super::*;

#[derive(Default)]
pub(super) struct LinkCopies {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pending: BTreeMap<String, String>,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    retained: usize,
}

impl LinkCopies {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(super) fn collect(
        &mut self,
        source: &Dir,
        parent: &Path,
        name: &str,
        limit: &mut Limits,
    ) -> io::Result<()> {
        const RETAINED_BYTES: usize = 16 << 20;
        let path = parent
            .iter()
            .map(|part| {
                part.to_str()
                    .ok_or_else(|| invalid("non-UTF-8 source link path"))
            })
            .chain([Ok(name)])
            .collect::<io::Result<Vec<_>>>()?
            .join("/");
        let _: RepoPath = path.parse().map_err(io::Error::other)?;
        let leaf = Path::new(name);
        let before = source.symlink_metadata(leaf)?;
        if !before.is_symlink() {
            return Err(invalid("isolated source link changed during copy"));
        }
        let text = crate::native_link::observe_worktree_target(source, leaf, &before)?;
        if text.is_empty() || text.len() as u64 > crate::materialize::MAX_LINK_TARGET {
            return Err(invalid(
                "isolated source link target exceeds its length bound",
            ));
        }
        limit.item(text.len() as u64)?;
        self.retained = self
            .retained
            .checked_add(path.len() + text.len() + 64)
            .filter(|&len| len <= RETAINED_BYTES)
            .ok_or_else(|| {
                invalid("isolated source link declarations exceed their memory bound")
            })?;
        let text =
            String::from_utf8(text).map_err(|_| invalid("isolated source link is not UTF-8"))?;
        if self.pending.insert(path.to_owned(), text).is_some() {
            return Err(invalid("isolated source repeats a link path"));
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    pub(super) fn collect(&mut self, _: &Dir, _: &Path, _: &str, _: &mut Limits) -> io::Result<()> {
        Err(invalid("isolated task checkout refuses links on this host"))
    }

    pub(super) fn publish(
        self,
        into: &Dir,
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.publish_with_selection(into, None, check)
    }

    pub(super) fn publish_projected(
        self,
        into: &Dir,
        selection: &BTreeSet<RepoPath>,
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.publish_with_selection(into, Some(selection), check)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn publish_with_selection(
        self,
        into: &Dir,
        selection: Option<&BTreeSet<RepoPath>>,
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        // Validate against the copied ordinary tree before installing any links
        // or dependency overlays. A Task never runs from a partial view.
        #[cfg(windows)]
        let mut typed_targets = BTreeMap::new();
        #[cfg(windows)]
        let mut exact_targets = BTreeSet::new();
        for (path, text) in &self.pending {
            check()?;
            let target = validate(into, path, text).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("cannot copy isolated source link {path}: {e}"),
                )
            })?;
            #[cfg(windows)]
            {
                exact_targets.insert(target.path.parse::<RepoPath>().map_err(io::Error::other)?);
                typed_targets.insert(path.clone(), target.mode);
            }
            if target.mode == Mode::Directory {
                if selection.is_some_and(|paths| {
                    !paths.contains(target.path.as_str())
                        && !target
                            .path
                            .match_indices('/')
                            .any(|(end, _)| paths.contains(&target.path[..end]))
                }) {
                    return Err(invalid(
                        "an isolated source directory link needs its complete target declared",
                    ));
                }
                let prefix = format!("{}/", target.path);
                if self
                    .pending
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(name, _)| name.starts_with(&prefix))
                {
                    return Err(invalid(
                        "an isolated source directory link contains another link",
                    ));
                }
            }
        }
        #[cfg(windows)]
        crate::checkout::verify_windows_projection_spelling(into, &exact_targets)?;
        for (path, text) in self.pending {
            check()?;
            let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
            let mut dir = into.try_clone()?;
            for name in parent.split('/').filter(|part| !part.is_empty()) {
                dir = open_directory(dir, name)?;
            }
            #[cfg(unix)]
            rustix::fs::symlinkat(text.as_str(), &dir, leaf)?;
            #[cfg(windows)]
            crate::materialize::create_windows_link(
                &dir,
                leaf,
                &text,
                *typed_targets
                    .get(&path)
                    .ok_or_else(|| invalid("isolated link lost its checked target kind"))?,
            )?;
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    fn publish_with_selection(
        self,
        _: &Dir,
        _: Option<&BTreeSet<RepoPath>>,
        _: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
struct Resolved {
    path: String,
    mode: Mode,
}

/// The directory stack models actual path traversal without following a link.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn validate(root: &Dir, path: &str, text: &str) -> io::Result<Resolved> {
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let mut at: Vec<&str> = parent.split('/').filter(|part| !part.is_empty()).collect();
    let open_path = |parts: &[&str]| -> io::Result<Dir> {
        let mut current = root.try_clone()?;
        for part in parts {
            current = open_directory(current, part)?;
        }
        Ok(current)
    };
    let mut current = open_path(&at)?;
    let mut pieces = text.split('/').peekable();
    while let Some(piece) = pieces.next() {
        match piece {
            "." => (),
            ".." => {
                at.pop()
                    .ok_or_else(|| invalid("link target leaves the private task view"))?;
                // Reopen from the held root instead of retaining one descriptor
                // per ancestor. Each ordinary component is checked again.
                current = open_path(&at)?;
            }
            name => {
                let _: RepoPath = name.parse().map_err(io::Error::other)?;
                let meta = current.symlink_metadata(name)?;
                if meta.is_file() && pieces.peek().is_none() {
                    at.push(name);
                    return Ok(Resolved {
                        path: at.join("/"),
                        mode: Mode::File,
                    });
                }
                if !meta.is_dir() {
                    return Err(invalid(
                        "link target requires an ordinary directory or file",
                    ));
                }
                current = open_directory(current, name)?;
                at.push(name);
            }
        }
    }
    if at.is_empty() {
        return Err(invalid(
            "link target resolves to the root of its private task view",
        ));
    }
    Ok(Resolved {
        path: at.join("/"),
        mode: Mode::Directory,
    })
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn copies_only_links_whose_ordinary_target_is_in_the_private_view() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let into = temp.path().join("into");
        fs::create_dir_all(source.join("data/nested")).unwrap();
        fs::create_dir(&into).unwrap();
        fs::write(source.join("data/nested/readme"), b"exact bytes").unwrap();
        symlink("data/nested", source.join("alias")).unwrap();
        symlink("../data/nested/readme", source.join("data/description")).unwrap();
        let src = Dir::open_ambient_dir(&source, ambient_authority()).unwrap();
        let dst = Dir::open_ambient_dir(&into, ambient_authority()).unwrap();
        let mut limits = Limits::default();
        let mut bytes = [0; 8192];
        copy_full_sources(&src, &dst, &mut limits, &mut bytes, &mut || Ok(())).unwrap();
        assert_eq!(
            fs::read_link(into.join("alias")).unwrap(),
            Path::new("data/nested")
        );
        assert_eq!(fs::read(into.join("alias/readme")).unwrap(), b"exact bytes");
        assert_eq!(
            fs::read(into.join("data/description")).unwrap(),
            b"exact bytes"
        );

        let incomplete = temp.path().join("incomplete");
        fs::create_dir(&incomplete).unwrap();
        fs::remove_file(source.join("data/nested/readme")).unwrap();
        let dst = Dir::open_ambient_dir(&incomplete, ambient_authority()).unwrap();
        assert!(
            copy_full_sources(&src, &dst, &mut Limits::default(), &mut bytes, &mut || Ok(
                ()
            ))
            .is_err()
        );
        assert!(!incomplete.join("alias").is_symlink());
    }

    #[test]
    fn declared_projected_links_require_complete_targets_and_exact_input_identity() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("from");
        fs::create_dir_all(from.join("app/data")).unwrap();
        fs::create_dir_all(from.join("app/extra")).unwrap();
        for name in ["readme", "copy"] {
            fs::write(from.join("app/data").join(name), b"same bytes").unwrap();
        }
        fs::write(from.join("app/extra/secret"), b"unselected").unwrap();
        symlink("data", from.join("app/alias")).unwrap();
        symlink("data/readme", from.join("app/direct")).unwrap();
        let source = Dir::open_ambient_dir(&from, ambient_authority()).unwrap();
        let view = |name: &str, inputs: &[&str]| {
            let root = t.path().join(name);
            fs::create_dir(&root).unwrap();
            let into = Dir::open_ambient_dir(&root, ambient_authority()).unwrap();
            let pipeline = crate::pipeline::Pipeline::parse(&format!(
                "schema=1\nname='declared-links'\nisolated_jobs=2\n[[tasks]]\nname='use'\nargv=['/bin/true']\ninputs={}\ninputs_only=true\n",
                serde_json::json!(inputs)
            ))
            .unwrap();
            let result = project_sources(
                &pipeline.tasks[0],
                &source,
                &into,
                &mut Limits::default(),
                &mut [0; 8192],
                &mut || Ok(()),
            );
            (root, into, result)
        };
        let include = ["app/alias", "app/direct", "app/data"];
        let (first, first_dir, result) = view("first", &include);
        result.unwrap();
        assert_eq!(
            fs::read_link(first.join("app/alias")).unwrap(),
            Path::new("data")
        );
        assert_eq!(
            fs::read(first.join("app/alias/readme")).unwrap(),
            b"same bytes"
        );
        assert!(!first.join("app/extra").exists());
        let identity =
            |dir: &Dir| projection_identity(dir, &mut [0; 8192], &mut || Ok(())).unwrap();
        let before = identity(&first_dir);
        let (_, identical, result) = view("identical", &include);
        result.unwrap();
        assert_eq!(before, identity(&identical));
        fs::remove_file(from.join("app/direct")).unwrap();
        symlink("data/copy", from.join("app/direct")).unwrap();
        let (_, changed, result) = view("changed", &include);
        result.unwrap();
        assert_ne!(before, identity(&changed));
        for (name, inputs) in [
            ("partial", vec!["app/alias", "app/data/readme"]),
            ("missing", vec!["app/direct"]),
            (
                "through-link",
                vec!["app/alias", "app/alias/readme", "app/data"],
            ),
        ] {
            let (out, _, result) = view(name, &inputs);
            assert!(result.is_err(), "{name} unexpectedly passed");
            assert!(!out.join("app/alias").is_symlink());
            assert!(!out.join("app/direct").is_symlink());
        }
    }
}
