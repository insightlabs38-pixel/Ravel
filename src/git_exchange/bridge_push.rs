//! Explicit fast-forward-only publication to a local bare Git repository.
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use gix::objs::Write as _;

pub struct GitBridgePushRequest<'a> {
    pub target: &'a Path,
    pub branch: &'a BranchName,
    pub from: &'a Revision,
    pub expected_native: ObjectId,
    /// None is an explicit requirement for an absent destination ref.
    pub expected_git: Option<&'a str>,
    pub preview: bool,
}

#[derive(Debug, Serialize)]
pub struct GitBridgePush {
    pub algorithm: &'static str,
    pub branch: String,
    pub native_tip: String,
    pub previous: Option<String>,
    pub git_tip: String,
    pub verified_objects: usize,
    pub installed_objects: usize,
    pub action: &'static str,
    pub published: bool,
}

pub fn push_bridge(
    source: &Repository,
    request: &GitBridgePushRequest<'_>,
) -> io::Result<GitBridgePush> {
    if !cfg!(unix) && !request.preview {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "writing a local Git bridge requires native Unix durability checks; use Git export for a fresh directory",
        ));
    }
    let preview = request.preview;
    let target = open_local(request.target)?;
    if !target.is_bare() {
        return Err(invalid("Git bridge publication requires a bare repository"));
    }
    match fs::symlink_metadata(target.git_dir().join("worktrees")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
        Ok(_) => {
            return Err(invalid(
                "Git bridge publication refuses registered worktrees",
            ));
        }
    }
    let location = fs::canonicalize(target.git_dir())?;
    let identity = same_file::Handle::from_path(&location)?;
    let directory = Dir::open_ambient_dir(&location, ambient_authority())?;
    let name = format!("refs/heads/{}", request.branch.as_str());
    let expected = request
        .expected_git
        .map(|text| {
            let id = GitId::from_hex(text.as_bytes()).map_err(git_err)?;
            if id.to_string() != text || id.kind() != target.object_hash() {
                return Err(invalid(
                    "Git bridge expected name does not match the repository's exact object format",
                ));
            }
            Ok(id)
        })
        .transpose()?;
    let observed = bare_ref(&target, &name)?;
    if observed != expected || source.inspect_revision(request.from)?.id != request.expected_native
    {
        return Err(stale(
            "Git branch or native revision differs from the exact expectation",
        ));
    }
    source.verify_commit_closure(request.expected_native)?;

    // Prepare the complete exact translated closure privately. Divergent
    // refs, malformed native objects and mismatched signed Git payloads do
    // not install even one object into the destination.
    let scratch = tempfile::tempdir()?;
    gix::create::into(
        scratch.path(),
        gix::create::Kind::Bare,
        gix::create::Options {
            object_hash: Some(target.object_hash()),
            ..Default::default()
        },
    )
    .map_err(git_err)?;
    let staging = open_local(scratch.path())?;
    let mut exporter = ExportWriter {
        preserve_device_names: false,
        git: &staging,
        local: source,
        map: HashMap::new(),
        large_bytes_left: None,
    };
    let tip = exporter.translate(request.expected_native, Kind::Commit)?;
    if expected.is_some_and(|old| {
        !exporter
            .map
            .values()
            .any(|&(git, kind)| git == old && kind == Kind::Commit)
    }) {
        return Err(stale(
            "Git branch diverged; no destination objects or refs were changed",
        ));
    }
    let records: BTreeMap<_, _> = exporter
        .map
        .into_values()
        .map(|(id, kind)| {
            (
                id,
                match kind {
                    Kind::Blob => GitKind::Blob,
                    Kind::Tree => GitKind::Tree,
                    Kind::Commit => GitKind::Commit,
                    Kind::Tag => GitKind::Tag,
                },
            )
        })
        .collect();
    let action = if expected == Some(tip) {
        "unchanged"
    } else if expected.is_some() {
        "fast_forward"
    } else {
        "create"
    };
    let mut installed = 0;
    let publish = !preview && action != "unchanged";
    if publish {
        let objects = directory.open_dir_nofollow("objects")?;
        let mut shards = BTreeSet::new();
        for (&id, &kind) in &records {
            if target.try_find_object(id).map_err(git_err)?.is_none() {
                let bytes = read_git_object(&staging, id, kind)?;
                if target
                    .objects
                    .write_buf(kind, &bytes.data)
                    .map_err(git_err)?
                    != id
                {
                    return Err(invalid("local Git object store wrote a different identity"));
                }
                let text = id.to_string();
                let shard = objects.open_dir_nofollow(&text[..2])?;
                let mut opts = OpenOptions::new();
                opts.read(true).follow(FollowSymlinks::No);
                let file = shard.open_with(&text[2..], &opts)?;
                if !file.metadata()?.is_file() {
                    return Err(invalid("published Git object is not an ordinary file"));
                }
                file.sync_all()?;
                shards.insert(text[..2].to_owned());
                installed += 1;
            }
            read_git_object(&target, id, kind)?;
        }
        for shard in shards {
            objects
                .open_dir_nofollow(&shard)?
                .open(".")?
                .into_std()
                .sync_all()?;
        }
        objects.open(".")?.into_std().sync_all()?;
    } else if !preview {
        for (&id, &kind) in &records {
            read_git_object(&target, id, kind)?;
        }
    }
    if same_file::Handle::from_path(&location)? != identity
        || source.inspect_revision(request.from)?.id != request.expected_native
        || bare_ref(&target, &name)? != expected
    {
        return Err(stale(
            "Git destination or native revision changed during bridge verification",
        ));
    }
    if publish {
        let guard = expected.map_or(gix::refs::transaction::PreviousValue::MustNotExist, |id| {
            gix::refs::transaction::PreviousValue::MustExistAndMatch(gix::refs::Target::Object(id))
        });
        crate::bundle::restore_cut("git-bridge-before-ref");
        target
            .edit_references_as(
                [git_edit(&name, gix::refs::Target::Object(tip), guard)?],
                None,
            )
            .map_err(git_err)?;
        // The Git ref transaction is the linearization point. Any durability
        // error after this point is reported as such, not as an absent write.
        sync_ref(&directory, &name).map_err(|e| {
            io::Error::other(format!(
                "Git branch was updated to {tip}, but its durability check failed: {e}"
            ))
        })?;
    }
    let algorithm = GitAlgorithm::from_hash(target.object_hash())?;
    Ok(GitBridgePush {
        algorithm: algorithm.name(),
        branch: request.branch.as_str().into(),
        native_tip: request.expected_native.to_string(),
        previous: expected.map(|id| id.to_string()),
        git_tip: tip.to_string(),
        verified_objects: records.len(),
        installed_objects: installed,
        action,
        published: publish,
    })
}

fn bare_ref(target: &gix::Repository, name: &str) -> io::Result<Option<GitId>> {
    let Some(reference) = target.try_find_reference(name).map_err(git_err)? else {
        return Ok(None);
    };
    match reference.target() {
        gix::refs::TargetRef::Object(id) => Ok(Some(id.to_owned())),
        gix::refs::TargetRef::Symbolic(_) => {
            Err(invalid("Git bridge cannot write a symbolic branch ref"))
        }
    }
}

fn sync_ref(root: &Dir, name: &str) -> io::Result<()> {
    let mut directories = vec![root.try_clone()?];
    let mut parts = name.split('/').peekable();
    while let Some(next) = parts.next() {
        let dir = directories.last().expect("root anchored");
        if parts.peek().is_some() {
            directories.push(dir.open_dir_nofollow(next)?);
        } else {
            let mut opts = OpenOptions::new();
            opts.read(true).follow(FollowSymlinks::No);
            match dir.open_with(next, &opts) {
                Ok(file) => file.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    root.open_with("packed-refs", &opts)?.sync_all()?;
                }
                Err(error) => return Err(error),
            }
        }
    }
    for dir in directories.into_iter().rev() {
        dir.open(".")?.into_std().sync_all()?;
    }
    Ok(())
}

fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn bridge_push_cut_child() {
        let Some(native) = std::env::var_os("RAVEL_NATIVE_BRIDGE_CUT") else {
            return;
        };
        let git = std::env::var_os("RAVEL_BARE_BRIDGE_CUT").unwrap();
        let prior = std::env::var("RAVEL_PRIOR_BRIDGE_CUT").unwrap();
        let next = std::env::var("RAVEL_NEXT_BRIDGE_CUT")
            .unwrap()
            .parse()
            .unwrap();
        push_bridge(
            &Repository::open(Path::new(&native)).unwrap(),
            &GitBridgePushRequest {
                target: Path::new(&git),
                branch: &"main".parse().unwrap(),
                from: &Revision::Commit(next),
                expected_native: next,
                expected_git: Some(&prior),
                preview: false,
            },
        )
        .unwrap();
        panic!("Git bridge cut was not reached");
    }

    #[test]
    fn emitted_objects_survive_process_cut_without_moving_git_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("native");
        let git = tmp.path().join("bare");
        fs::create_dir(&root).unwrap();
        let native = Repository::initialize(&root).unwrap();
        let branch = "main".parse().unwrap();
        let write = |name: &str| {
            fs::write(root.join(name), name.as_bytes()).unwrap();
            native.stage_files(vec![name.parse().unwrap()]).unwrap();
            native
                .commit_staged(
                    &branch,
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    name.as_bytes().to_vec(),
                )
                .unwrap()
        };
        let first = write("first");
        export_revision(&native, &Revision::Commit(first), &branch, &git).unwrap();
        let prior = bare_ref(&open_local(&git).unwrap(), "refs/heads/main")
            .unwrap()
            .unwrap();
        let next = write("next");
        let exited = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_exchange::bridge_push::tests::bridge_push_cut_child",
            ])
            .env("RAVEL_NATIVE_BRIDGE_CUT", &root)
            .env("RAVEL_BARE_BRIDGE_CUT", &git)
            .env("RAVEL_PRIOR_BRIDGE_CUT", prior.to_string())
            .env("RAVEL_NEXT_BRIDGE_CUT", next.to_string())
            .env("RAVEL_TEST_BUNDLE_CUT", "git-bridge-before-ref")
            .status()
            .unwrap();
        assert_eq!(exited.code(), Some(81));
        assert_eq!(
            bare_ref(&open_local(&git).unwrap(), "refs/heads/main").unwrap(),
            Some(prior)
        );
        let accepted = push_bridge(
            &native,
            &GitBridgePushRequest {
                target: &git,
                branch: &branch,
                from: &Revision::Commit(next),
                expected_native: next,
                expected_git: Some(&prior.to_string()),
                preview: false,
            },
        )
        .unwrap();
        assert!(accepted.published);
        assert_eq!(accepted.installed_objects, 0);
        assert_eq!(
            bare_ref(&open_local(&git).unwrap(), "refs/heads/main")
                .unwrap()
                .unwrap()
                .to_string(),
            accepted.git_tip
        );
    }
}
