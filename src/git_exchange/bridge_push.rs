//! Exact local Git publication: a bare branch or an isolated review ref.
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

#[derive(Clone, Copy, Default)]
pub struct GitBridgePushOptions {
    pub large_blob_budget: Option<u64>,
    pub object_budget: Option<usize>,
    pub preserve_device_names: bool,
    /// Install the exact missing Git objects as one verified immutable pack.
    pub packed: bool,
    /// Publish under refs/ravel/review instead of writing a Git branch.
    pub review: bool,
    /// Require the explicitly approved bare reftable profile.
    pub reftable: bool,
}

#[derive(Debug, Serialize)]
pub struct GitBridgePush {
    pub algorithm: &'static str,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_ref: Option<String>,
    pub native_tip: String,
    pub previous: Option<String>,
    pub git_tip: String,
    pub verified_objects: usize,
    pub installed_objects: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_pack: Option<String>,
    pub action: &'static str,
    pub published: bool,
}

pub fn push_bridge(
    source: &Repository,
    request: &GitBridgePushRequest<'_>,
) -> io::Result<GitBridgePush> {
    push_bridge_with_large_blob_budget(source, request, None)
}

pub fn push_bridge_with_large_blob_budget(
    source: &Repository,
    request: &GitBridgePushRequest<'_>,
    large_blob_budget: Option<u64>,
) -> io::Result<GitBridgePush> {
    push_bridge_with_options(
        source,
        request,
        GitBridgePushOptions {
            large_blob_budget,
            ..Default::default()
        },
    )
}

pub fn push_bridge_with_options(
    source: &Repository,
    request: &GitBridgePushRequest<'_>,
    options: GitBridgePushOptions,
) -> io::Result<GitBridgePush> {
    let GitBridgePushOptions {
        large_blob_budget,
        object_budget,
        preserve_device_names,
        packed,
        review,
        reftable: approved_table,
    } = options;
    let object_budget = crate::verify::graph_budget(object_budget)?;
    if !cfg!(unix) && !request.preview {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "writing a local Git bridge requires native Unix durability checks; use Git export for a fresh directory",
        ));
    }
    let preview = request.preview;
    let target = open_local(request.target)?;
    if review && (approved_table || preserve_device_names) {
        return Err(invalid(
            "Git review refs require portable paths and the files ref profile",
        ));
    }
    if !review {
        if !target.is_bare() {
            return Err(invalid(
                "Git branch publication requires a bare repository; use --review-ref to stage a review in a working repository",
            ));
        }
        match fs::symlink_metadata(target.git_dir().join("worktrees")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(invalid(
                    "Git branch publication refuses registered worktrees",
                ));
            }
        }
    }
    let location = fs::canonicalize(target.git_dir())?;
    let identity = same_file::Handle::from_path(&location)?;
    let directory = Dir::open_ambient_dir(&location, ambient_authority())?;
    let namespace = if review {
        "refs/ravel/review/"
    } else {
        "refs/heads/"
    };
    let name = format!("{namespace}{}", request.branch.as_str());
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
    let algorithm = GitAlgorithm::from_hash(target.object_hash())?;
    let table = if approved_table {
        Some(reftable::SelectedRefs::open(request.target, &target)?)
    } else {
        if reftable::uses_reftable(&target) {
            return Err(invalid(
                "outbound Git reftable bridge requires explicit --reftable",
            ));
        }
        None
    };
    let read_tip = || match &table {
        Some(observer) => observer.branch_tip(algorithm, request.branch),
        None => direct_git_ref(&target, &name),
    };
    let observed = read_tip()?;
    if observed != expected || source.inspect_revision(request.from)?.id != request.expected_native
    {
        return Err(stale(
            "Git ref or native revision differs from the exact expectation",
        ));
    }
    let mut large_sizes = BTreeMap::new();
    if let Some(mut remaining) = large_blob_budget {
        crate::verify::walk_with_blob_check_and_budget(
            source,
            vec![(Kind::Commit, request.expected_native)],
            object_budget,
            |_, _| Ok(()),
            |id| {
                let size = source.pool().blob_length(id)?;
                if size > MAX_OBJECT_BYTES {
                    remaining = remaining.checked_sub(size).ok_or_else(|| {
                        invalid("Git bridge large Blobs exceed the approved byte budget")
                    })?;
                    large_sizes.insert(id, size);
                }
                source.pool().verify_blob(id)
            },
        )?;
    } else {
        crate::verify::walk_with_object_budget(
            source,
            vec![(Kind::Commit, request.expected_native)],
            object_budget,
            true,
        )?;
    }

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
        packed: packed
            .then(|| packed_export::PackedExport::create(scratch.path(), staging.object_hash()))
            .transpose()?,
        preserve_device_names,
        git: &staging,
        local: source,
        map: HashMap::new(),
        large_bytes_left: large_blob_budget,
        object_budget,
        progress_observer: None,
    };
    let tip = exporter.translate(request.expected_native, Kind::Commit)?;
    if expected.is_some_and(|old| {
        !exporter
            .map
            .values()
            .any(|&(git, kind)| git == old && kind == Kind::Commit)
    }) {
        return Err(stale(
            "Git ref diverged; no destination objects or refs were changed",
        ));
    }
    let packed_writer = exporter.packed.take();
    let mut records = BTreeMap::new();
    let mut large_by_git = BTreeMap::new();
    for (native, (git, kind)) in exporter.map {
        if let Some(&length) = large_sizes.get(&native) {
            large_by_git.insert(git, (native, length));
        }
        let kind = match kind {
            Kind::Blob => GitKind::Blob,
            Kind::Tree => GitKind::Tree,
            Kind::Commit => GitKind::Commit,
            Kind::Tag => GitKind::Tag,
        };
        records.insert(git, kind);
    }
    let action = if expected == Some(tip) {
        "unchanged"
    } else if expected.is_some() {
        "fast_forward"
    } else {
        "create"
    };
    let mut installed = 0;
    let mut installed_pack = None;
    let publish = !preview && action != "unchanged";
    if publish {
        if let Some(observer) = &table {
            observer.require_no_ref_hooks()?;
        }
        if let Some(writer) = packed_writer {
            let mut missing = BTreeSet::new();
            for &id in records.keys() {
                if target.try_find_header(id).map_err(git_err)?.is_none() {
                    missing.insert(id);
                }
            }
            if let Some(pack) = writer.finish_selected(&missing)? {
                publish_bridge_pack(&directory, scratch.path(), pack)?;
                installed = missing.len();
                installed_pack = Some(pack.to_string());
            }
            // Reopen the Git decoder after pair publication. A durable pair
            // is not an authority receipt until every exact object is readable
            // at the actual receiver, including its previously held objects.
            let installed_target = open_local(&location)?;
            for (&id, &kind) in &records {
                verify_record(
                    &installed_target,
                    id,
                    kind,
                    large_by_git.get(&id).map(|&(_, len)| len),
                )?;
            }
        } else {
            let objects = directory.open_dir_nofollow("objects")?;
            let mut shards = BTreeSet::new();
            for (&id, &kind) in &records {
                let large = large_by_git.get(&id).copied();
                if target.try_find_header(id).map_err(git_err)?.is_none() {
                    let written = if let Some((native, length)) = large {
                        large_stream::export_blob(&target, source, native, length)?
                    } else {
                        let bytes = read_git_object(&staging, id, kind)?;
                        target
                            .objects
                            .write_buf(kind, &bytes.data)
                            .map_err(git_err)?
                    };
                    if written != id {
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
                verify_record(&target, id, kind, large.map(|(_, n)| n))?;
            }
            for shard in shards {
                objects
                    .open_dir_nofollow(&shard)?
                    .open(".")?
                    .into_std()
                    .sync_all()?;
            }
            objects.open(".")?.into_std().sync_all()?;
        }
    } else if !preview {
        for (&id, &kind) in &records {
            verify_record(&target, id, kind, large_by_git.get(&id).map(|&(_, n)| n))?;
        }
    } else if let Some(writer) = packed_writer {
        writer.finish()?;
    }
    if same_file::Handle::from_path(&location)? != identity
        || source.inspect_revision(request.from)?.id != request.expected_native
        || read_tip()? != expected
    {
        return Err(stale(
            "Git destination or native revision changed during bridge verification",
        ));
    }
    if let (true, Some(observer)) = (publish, &table) {
        crate::bundle::restore_cut("git-bridge-before-ref");
        observer.update_checked_branch(algorithm, request.branch, expected, tip)?;
        let durable = || {
            let admin = directory.open_dir_nofollow("reftable")?;
            admin.open(".")?.into_std().sync_all()?;
            directory.open(".")?.into_std().sync_all()
        };
        durable().map_err(|error: io::Error| {
            io::Error::other(format!(
                "Git ref was updated to {tip}, but its durability check failed: {error}"
            ))
        })?;
    } else if publish {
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
                "Git ref was updated to {tip}, but its durability check failed: {e}"
            ))
        })?;
    }
    Ok(GitBridgePush {
        algorithm: algorithm.name(),
        branch: request.branch.as_str().into(),
        review_ref: review.then_some(name),
        native_tip: request.expected_native.to_string(),
        previous: expected.map(|id| id.to_string()),
        git_tip: tip.to_string(),
        verified_objects: records.len(),
        installed_objects: installed,
        installed_pack,
        action,
        published: publish,
    })
}

fn publish_bridge_pack(directory: &Dir, staging: &Path, id: GitId) -> io::Result<()> {
    let objects = directory.open_dir_nofollow("objects")?;
    let pack = match objects.open_dir_nofollow("pack") {
        Ok(pack) => pack,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match objects.create_dir("pack") {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            objects.open(".")?.into_std().sync_all()?;
            objects.open_dir_nofollow("pack")?
        }
        Err(error) => return Err(error),
    };
    for suffix in ["pack", "idx"] {
        let name = format!("pack-{id}.{suffix}");
        let staged = staging.join("objects/pack").join(&name);
        let temporary = format!("ravel-pending-{}", Uuid::new_v4());
        let mut write = OpenOptions::new();
        write
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        let mut created = false;
        let install = (|| {
            let mut body = fs::File::open(&staged)?;
            let mut staged_copy = pack.open_with(&temporary, &write)?;
            created = true;
            if io::copy(&mut body, &mut staged_copy)? != body.metadata()?.len() {
                return Err(invalid(
                    "short copy while preparing a Git bridge pack member",
                ));
            }
            staged_copy.sync_all()?;
            drop(staged_copy);
            match pack.hard_link(&temporary, &pack, &name) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    verify_pack_name(&pack, &name, &staged)
                }
                Err(error) => Err(error),
            }
        })();
        if created {
            match pack.remove_file(&temporary) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) if install.is_ok() => return Err(error),
                Err(_) => (),
            }
        }
        install?;
        // Git cannot follow an incomplete pair. Sync the payload name
        // before making its index visible, then sync again before refs.
        pack.open(".")?.into_std().sync_all()?;
        if suffix == "pack" {
            crate::bundle::restore_cut("git-bridge-pack-before-index");
        }
    }
    Ok(())
}

fn verify_pack_name(directory: &Dir, name: &str, staged: &Path) -> io::Result<()> {
    use std::io::Read;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let mut existing = directory.open_with(name, &options)?.into_std();
    let metadata = existing.metadata()?;
    let mut expected = fs::File::open(staged)?;
    if !metadata.is_file() || metadata.len() != expected.metadata()?.len() {
        return Err(invalid(
            "existing Git bridge pack member is not the exact staged file",
        ));
    }
    let mut remaining = metadata.len();
    let mut a = vec![0; 128 << 10];
    let mut b = vec![0; 128 << 10];
    while remaining != 0 {
        let count = remaining.min(a.len() as u64) as usize;
        existing.read_exact(&mut a[..count])?;
        expected.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Err(invalid(
                "existing Git bridge pack member has different bytes",
            ));
        }
        remaining -= count as u64;
    }
    existing.sync_all()
}

fn verify_record(
    target: &gix::Repository,
    id: GitId,
    kind: GitKind,
    length: Option<u64>,
) -> io::Result<()> {
    if let Some(length) = length {
        large_stream::verify_blob(target, id, length)
    } else {
        read_git_object(target, id, kind).map(|_| ())
    }
}

fn direct_git_ref(target: &gix::Repository, name: &str) -> io::Result<Option<GitId>> {
    let Some(reference) = target.try_find_reference(name).map_err(git_err)? else {
        return Ok(None);
    };
    match reference.target() {
        gix::refs::TargetRef::Object(id) => Ok(Some(id.to_owned())),
        gix::refs::TargetRef::Symbolic(_) => Err(invalid(
            "Git bridge cannot write a symbolic destination ref",
        )),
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
        push_bridge_with_options(
            &Repository::open(Path::new(&native)).unwrap(),
            &GitBridgePushRequest {
                target: Path::new(&git),
                branch: &"main".parse().unwrap(),
                from: &Revision::Commit(next),
                expected_native: next,
                expected_git: Some(&prior),
                preview: false,
            },
            GitBridgePushOptions {
                packed: std::env::var_os("RAVEL_TEST_PACKED_BRIDGE").is_some(),
                ..Default::default()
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
        let prior = direct_git_ref(&open_local(&git).unwrap(), "refs/heads/main")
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
            direct_git_ref(&open_local(&git).unwrap(), "refs/heads/main").unwrap(),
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
            direct_git_ref(&open_local(&git).unwrap(), "refs/heads/main")
                .unwrap()
                .unwrap()
                .to_string(),
            accepted.git_tip
        );
    }

    #[test]
    fn missing_only_pack_recovers_both_publication_cuts_in_sha1_and_sha256() {
        for algorithm in [gix::hash::Kind::Sha1, gix::hash::Kind::Sha256] {
            for phase in ["git-bridge-pack-before-index", "git-bridge-before-ref"] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().join("native");
                let git = temp.path().join("bare");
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
                gix::create::into(
                    &git,
                    gix::create::Kind::Bare,
                    gix::create::Options {
                        object_hash: Some(algorithm),
                        ..Default::default()
                    },
                )
                .unwrap();
                let first = write("first");
                let advance = |commit, prior: Option<&str>, packed, preview| {
                    push_bridge_with_options(
                        &native,
                        &GitBridgePushRequest {
                            target: &git,
                            branch: &branch,
                            from: &Revision::Commit(commit),
                            expected_native: commit,
                            expected_git: prior,
                            preview,
                        },
                        GitBridgePushOptions {
                            packed,
                            ..Default::default()
                        },
                    )
                    .unwrap()
                };
                let initial = advance(first, None, false, false);
                let prior = initial.git_tip;
                assert_eq!(initial.installed_objects, 3);
                let next = write("next");
                let plan = advance(next, Some(&prior), true, true);
                assert!(!plan.published && plan.installed_pack.is_none());

                let cut = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "git_exchange::bridge_push::tests::bridge_push_cut_child",
                    ])
                    .env("RAVEL_NATIVE_BRIDGE_CUT", &root)
                    .env("RAVEL_BARE_BRIDGE_CUT", &git)
                    .env("RAVEL_PRIOR_BRIDGE_CUT", &prior)
                    .env("RAVEL_NEXT_BRIDGE_CUT", next.to_string())
                    .env("RAVEL_TEST_PACKED_BRIDGE", "true")
                    .env("RAVEL_TEST_BUNDLE_CUT", phase)
                    .output()
                    .unwrap();
                assert_eq!(cut.status.code(), Some(81), "{algorithm:?} {phase} {cut:?}");
                assert_eq!(
                    direct_git_ref(&open_local(&git).unwrap(), "refs/heads/main")
                        .unwrap()
                        .unwrap()
                        .to_string(),
                    prior
                );
                let file_count = || {
                    fs::read_dir(git.join("objects/pack"))
                        .unwrap()
                        .map(Result::unwrap)
                        .filter(|path| {
                            path.path()
                                .extension()
                                .is_some_and(|ext| ext == "pack" || ext == "idx")
                        })
                        .count()
                };
                let at_pair = phase == "git-bridge-before-ref";
                assert_eq!(file_count(), if at_pair { 2 } else { 1 });
                let final_receipt = advance(next, Some(&prior), true, false);
                assert_eq!(final_receipt.installed_objects, if at_pair { 0 } else { 3 });
                assert_eq!(final_receipt.git_tip, plan.git_tip);
                assert!(final_receipt.published);
                assert_eq!(file_count(), 2);
                let rechecked = advance(next, Some(&final_receipt.git_tip), true, false);
                assert_eq!(rechecked.action, "unchanged");
                assert_eq!(rechecked.installed_objects, 0);
            }
        }
    }
}
