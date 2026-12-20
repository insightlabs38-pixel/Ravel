//! Receive exact upstream Project history into existing component pools
//! without publishing a Project ref or editing any workspace.
use super::*;
use crate::{pool::LoosePool, snapshots::TrackingExpectation};

#[derive(Debug, Serialize)]
pub struct ProjectFetchReceipt {
    pub project: Uuid,
    pub remote: Uuid,
    pub upstream_branch: String,
    pub tracking: String,
    pub snapshot: String,
    pub history: usize,
    pub repositories: usize,
    pub copied_objects: usize,
    pub copied_bytes: u64,
    pub reused_objects: usize,
}

pub(crate) fn fetch_filesystem_project(
    project: &Project,
    request: &TrackingExpectation<'_>,
    header: &[u8],
    head: ObjectId,
    bank: &LoosePool,
) -> io::Result<ProjectFetchReceipt> {
    receive_from_bank(project, request, header, head, bank, || {
        #[cfg(test)]
        if std::env::var_os("RAVEL_PROJECT_FETCH_CUT_REMOTE").is_some() {
            std::process::exit(89);
        }
    })
}

fn receive_from_bank(
    project: &Project,
    request: &TrackingExpectation<'_>,
    header: &[u8],
    head: ObjectId,
    bank: &LoosePool,
    before_publish: impl FnOnce(),
) -> io::Result<ProjectFetchReceipt> {
    let locations = project.tracking_bindings(request)?;
    let selection = checked_bank_header(header, project.info().id, head)?;
    if request
        .expected
        .is_some_and(|base| !selection.snapshots.iter().any(|s| s.id == base))
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "remote Project history does not extend the tracked Snapshot",
        ));
    }
    let groups = selection.roots()?;
    let mut repositories = BTreeMap::<Uuid, Repository>::new();
    let mut bound = BTreeSet::new();
    // Refuse missing or remapped bindings before installing an object in any
    // existing native repository. Different copies with one UUID are not
    // interchangeable destinations for a Project's tracked history.
    for pin in selection.snapshots.iter().flat_map(|s| &s.pins) {
        if !bound.insert((pin.component, pin.repository)) {
            continue;
        }
        let repo = bound_repository(&locations, pin.component, pin.repository)?;
        match repositories.entry(pin.repository) {
            Entry::Vacant(v) => {
                v.insert(repo);
            }
            Entry::Occupied(v) if v.get().info().root == repo.info().root => (),
            Entry::Occupied(_) => {
                return Err(invalid(
                    "one tracked native repository is bound to different working copies",
                ));
            }
        }
    }

    let mut inventory_count = 0;
    let mut copied = 0;
    let mut bytes = 0;
    let mut reused = 0;
    for (repository, group) in groups {
        let repo = repositories
            .get(&repository)
            .ok_or_else(|| invalid("missing local repository for tracked Project history"))?;
        let roots = group
            .trees
            .keys()
            .map(|&id| (Kind::Commit, id))
            .collect::<Vec<_>>();
        let objects = bundle::inventory_from_pool_for_emission(
            bank,
            &group.trees.keys().copied().collect::<Vec<_>>(),
        )?;
        inventory_count = budget(inventory_count, objects.len())?;
        let mut missing = Vec::new();
        for (id, kind) in &objects {
            if repo.pool().contains_loose_record(*id)? {
                reused += 1;
            } else if *kind == Kind::Blob {
                match repo.pool().blob_envelope(*id) {
                    Ok(()) => reused += 1,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => missing.push((id, kind)),
                    Err(e) => return Err(e),
                }
            } else if repo.pool().contains_record(*id)? {
                reused += 1;
            } else {
                missing.push((id, kind));
            }
        }
        copied += missing.len();
        bundle::copy_local_records(
            bank,
            &mut repo.pool().record_population(),
            missing.into_iter(),
            |n| bundle::add_budget(&mut bytes, n),
        )?;

        // Reuse is only a transfer decision. Every installed/reused body,
        // typed edge and pinned tree still takes the same deep check.
        let mut matched = 0;
        crate::verify::walk_with(repo, roots, true, |kind, id| {
            if objects.get(&id) != Some(&kind) {
                return Err(invalid(
                    "tracked native history differs from exact remote inventory",
                ));
            }
            matched += 1;
            Ok(())
        })?;
        if matched != objects.len() {
            return Err(invalid(
                "tracked native history misses verified remote objects",
            ));
        }
        group.verify(repo)?;
        // Include all now-present loose shards; a concurrent publisher could
        // have linked a reused object after our initial presence probe.
        let mut loose = Vec::new();
        for &id in objects.keys() {
            if repo.pool().contains_loose_record(id)? {
                loose.push(id);
            }
        }
        repo.pool().flush_verified_shards(loose)?;
    }

    project.install_tracking_history(
        request,
        &selection.snapshots,
        &selection.manifests,
        &repositories,
        &locations,
        before_publish,
    )?;
    Ok(ProjectFetchReceipt {
        project: project.info().id,
        remote: request.source.remote,
        upstream_branch: request.source.branch.as_str().to_owned(),
        tracking: request.name.as_str().to_owned(),
        snapshot: head.to_string(),
        history: selection.snapshots.len(),
        repositories: repositories.len(),
        copied_objects: copied,
        copied_bytes: bytes,
        reused_objects: reused,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        format::Identity, local_remote::LocalRemote, project::ComponentSpec, selector::Revision,
    };
    use std::process::Command;

    fn main() -> BranchName {
        "main".parse().unwrap()
    }

    fn commit(repo: &Repository, file: &str, value: &[u8]) -> ObjectId {
        std::fs::write(repo.info().root.join(file), value).unwrap();
        repo.stage_files(vec![file.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &main(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            file.as_bytes().to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn fetch_cut_child() {
        let Some(path) = std::env::var_os("RAVEL_PROJECT_FETCH_CUT_REMOTE") else {
            return;
        };
        let remote = LocalRemote::open(Path::new(&path)).unwrap();
        let target = std::env::var_os("RAVEL_PROJECT_FETCH_CUT_TARGET").unwrap();
        let target = Project::open(Path::new(&target)).unwrap();
        let expected = std::env::var("RAVEL_PROJECT_FETCH_CUT_SNAPSHOT")
            .unwrap()
            .parse()
            .unwrap();
        remote
            .fetch_project(&target, &main(), &"peer".parse().unwrap(), expected, None)
            .unwrap();
        panic!("did not reach tracking publication cut");
    }

    #[test]
    fn fetched_project_tracks_two_repositories_without_publishing_and_resumes_a_real_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for n in ["donor", "app", "lib"] {
            std::fs::create_dir(root.join(n)).unwrap();
        }
        let app = Repository::initialize(&root.join("app")).unwrap();
        let lib = Repository::initialize(&root.join("lib")).unwrap();
        let donor = Project::initialize(&root.join("donor"), "origin").unwrap();
        let shared = vec![b'k'; 1 << 20];
        commit(&app, "assets", &shared);
        let app_first = commit(&app, "app", b"old app");
        let lib_first = commit(&lib, "lib", b"old lib");
        for (name, repo) in [("app", &app), ("lib", &lib)] {
            donor
                .add_component(
                    repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let rev = SnapshotSelector::Ref(main());
        let prepare = |expect, app_id, lib_id| {
            let pins = BTreeMap::from([
                ("app".into(), Revision::Commit(app_id)),
                ("lib".into(), Revision::Commit(lib_id)),
            ]);
            let intent = donor.prepare_snapshot(&main(), expect, &pins).unwrap();
            donor.resume_snapshot(intent.operation).unwrap().id
        };
        let base = prepare(None, app_first, lib_first);
        let remote_path = root.join("remote");
        let remote = LocalRemote::initialize(&remote_path).unwrap();
        remote.push_project(&donor, &rev, &main(), None).unwrap();
        let peer_path = root.join("peer");
        remote
            .clone_project(donor.info().id, &main(), &peer_path, &main())
            .unwrap();
        let peer = Project::open(&peer_path).unwrap();
        let consumer_manifest = peer.manifest().unwrap().id;
        let app_binding = peer
            .components()
            .unwrap()
            .into_iter()
            .find(|row| row.component.name == "app")
            .unwrap()
            .local_root
            .unwrap();
        let bound_app = Repository::open(&app_binding).unwrap();
        let bound_head = bound_app.read_branch(&main()).unwrap();
        std::fs::write(app_binding.join("local"), b"staged").unwrap();
        bound_app
            .stage_files(vec!["local".parse().unwrap()])
            .unwrap();
        std::fs::write(app_binding.join("local"), b"dirty after staging").unwrap();
        let before = serde_json::to_value(bound_app.status(&main(), true).unwrap()).unwrap();

        let next_app = commit(&app, "app", b"new app");
        let next_lib = commit(&lib, "lib", b"new lib");
        let next = prepare(Some(base), next_app, next_lib);
        remote
            .push_project(&donor, &rev, &main(), Some(base))
            .unwrap();
        let tracking = "peer".parse().unwrap();
        assert!(
            remote
                .fetch_project(&peer, &main(), &tracking, base, None)
                .is_err()
        );
        assert!(peer.snapshot_tracking_refs().unwrap().is_empty());

        // A fresh required body in a different repository must block the
        // entire tracked history, even if some verified objects were copied.
        let id = crate::object::blob_id(b"new lib").to_string();
        let payload = remote_path
            .join("projects-v1/object-bank/objects")
            .join(&id[..2])
            .join(&id[2..]);
        let parked = root.join("withheld-new-body");
        std::fs::rename(&payload, &parked).unwrap();
        assert!(
            remote
                .fetch_project(&peer, &main(), &tracking, next, None)
                .is_err()
        );
        assert!(peer.snapshot_tracking_refs().unwrap().is_empty());
        assert!(peer.resolve_snapshot(&SnapshotSelector::Id(next)).is_err());
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        std::fs::rename(&parked, &payload).unwrap();

        let cut = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "project_exchange::fetch::tests::fetch_cut_child"])
            .env("RAVEL_PROJECT_FETCH_CUT_REMOTE", &remote_path)
            .env("RAVEL_PROJECT_FETCH_CUT_TARGET", &peer_path)
            .env("RAVEL_PROJECT_FETCH_CUT_SNAPSHOT", next.to_string())
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(89));
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        assert!(peer.snapshot_tracking_refs().unwrap().is_empty());
        assert!(peer.resolve_snapshot(&SnapshotSelector::Id(next)).is_err());

        let recovered = remote
            .fetch_project(&peer, &main(), &tracking, next, None)
            .unwrap();
        assert_eq!(recovered.copied_objects, 0);
        assert!(recovered.reused_objects > 0);
        let tracked = SnapshotSelector::Tracking(tracking.clone());
        assert_eq!(peer.resolve_snapshot(&tracked).unwrap().id, next);
        assert_eq!(
            peer.snapshot_tracking_refs().unwrap()[0].snapshot,
            next.to_string()
        );
        peer.verify_snapshot(&tracked, true).unwrap();
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        assert_eq!(peer.manifest().unwrap().id, consumer_manifest);

        assert_eq!(peer.snapshots(100).unwrap().len(), 1);
        let exact = "exact-forward".parse().unwrap();
        assert!(peer.fork_snapshot(&exact, &tracked).is_err());
        peer.fork_snapshot(&exact, &SnapshotSelector::Id(base))
            .unwrap();
        let proposal = peer
            .prepare_snapshot_from_tracking(&tracking, &exact, base, next)
            .unwrap();
        assert_eq!(proposal.snapshot.id, next);
        assert_eq!(peer.snapshot_ref(&exact).unwrap(), Some(base));
        assert_eq!(peer.resume_snapshot(proposal.operation).unwrap().id, next);
        assert_eq!(peer.snapshot_ref(&exact).unwrap(), Some(next));
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        assert_eq!(peer.snapshots(100).unwrap().len(), 2);
        peer.verify_snapshot(&SnapshotSelector::Ref(exact), true)
            .unwrap();
        assert_eq!(
            peer.connection()
                .unwrap()
                .query_row(
                    "SELECT operation FROM snapshots WHERE id=?1",
                    [&next.0[..]],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
            proposal.operation.to_string()
        );

        let next_next_app = commit(&app, "app", b"third app");
        let third = prepare(Some(next), next_next_app, next_lib);
        remote
            .push_project(&donor, &rev, &main(), Some(next))
            .unwrap();
        assert!(
            remote
                .fetch_project(&peer, &main(), &tracking, third, Some(base))
                .is_err()
        );
        let advanced = remote
            .fetch_project(&peer, &main(), &tracking, third, Some(next))
            .unwrap();
        assert!(advanced.copied_objects > 0);
        assert!(advanced.reused_objects > advanced.copied_objects);
        assert!(advanced.copied_bytes < shared.len() as u64);
        assert_eq!(peer.resolve_snapshot(&tracked).unwrap().id, third);
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        assert_eq!(bound_app.read_branch(&main()).unwrap(), bound_head);
        assert_eq!(
            std::fs::read(app_binding.join("local")).unwrap(),
            b"dirty after staging"
        );
        assert_eq!(
            serde_json::to_value(bound_app.status(&main(), true).unwrap()).unwrap(),
            before
        );
        std::fs::rename(root.join("donor"), root.join("donor-offline")).unwrap();
        std::fs::rename(&remote_path, root.join("remote-offline")).unwrap();
        let materialized = root.join("tracked-output");
        peer.materialize_snapshot(&tracked, &materialized).unwrap();
        assert_eq!(
            std::fs::read(materialized.join("app/app")).unwrap(),
            b"third app"
        );
        assert_eq!(
            std::fs::read(materialized.join("app/assets")).unwrap(),
            shared
        );
        assert_eq!(
            std::fs::read(materialized.join("lib/lib")).unwrap(),
            b"new lib"
        );
        let review = "explicit-review".parse().unwrap();
        assert!(peer.fork_snapshot(&review, &tracked).is_err());
        assert_eq!(peer.snapshot_refs(100).unwrap().len(), 2);
        assert_eq!(peer.snapshots(100).unwrap().len(), 2);
        assert!(
            peer.prepare_snapshot_from_tracking(&tracking, &main(), base, next)
                .is_err()
        );
        let proposal = peer
            .prepare_snapshot_from_tracking(&tracking, &main(), base, third)
            .unwrap();
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(base));
        assert_eq!(
            proposal.snapshot.content,
            peer.resolve_snapshot(&tracked).unwrap().content
        );
        let published = peer.resume_snapshot(proposal.operation).unwrap();
        assert_eq!(peer.snapshot_ref(&main()).unwrap(), Some(published.id));
        assert_ne!(published.id, third);
        assert_eq!(peer.snapshots(100).unwrap().len(), 3);
        assert_eq!(peer.manifest().unwrap().id, consumer_manifest);
    }
}
