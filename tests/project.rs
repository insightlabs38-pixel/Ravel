use ravel::{
    format::Identity,
    project::{BindingState, ComponentSpec, Project},
    project_manifest::{Component, Manifest},
    repository::Repository,
};
use std::{fs, path::Path, process::Command};
use uuid::Uuid;

fn add(
    project: &Project,
    repo: &Repository,
    name: &str,
    mount: &str,
    requires: &[&str],
) -> std::io::Result<Component> {
    project.add_component(
        repo,
        ComponentSpec {
            name: name.into(),
            mount: mount.into(),
            role: "library".into(),
            requires: requires.iter().map(|name| (*name).to_owned()).collect(),
        },
    )
}
fn dir(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    path
}

#[test]
fn portable_manifest_hash_is_order_independent_and_rejects_aliases_and_cycles() {
    let mk = |name: &str, mount: &str| Component {
        id: Uuid::new_v4(),
        repository: Uuid::new_v4(),
        name: name.into(),
        mount: mount.into(),
        role: "library".into(),
        requires: Vec::new(),
        pipeline: None,
        deployment: None,
    };
    let library = mk("core", "src/core");
    let mut api = mk("api", "src/api");
    api.requires.push(library.id);
    let mut manifest = Manifest {
        schema: 1,
        required_pipeline: None,
        id: Uuid::new_v4(),
        name: "example".into(),
        components: vec![api, library],
    };
    let id = manifest.identity().unwrap();
    let canonical = manifest.canonical_toml().unwrap();
    manifest.components.reverse();
    assert_eq!(manifest.identity().unwrap(), id);
    assert_eq!(
        Manifest::parse(&format!("# local comment\n{canonical}"))
            .unwrap()
            .identity()
            .unwrap(),
        id
    );
    assert!(Manifest::parse(&format!("unknown = true\n{canonical}")).is_err());
    let mut invalid = manifest.clone();
    invalid.components[1].mount = "SRC/other".into();
    assert!(invalid.identity().is_err());
    invalid.components[1].mount = "src/core/nested".into();
    assert!(invalid.identity().is_err());
    let dependent_id = manifest.components[1].id;
    manifest.components[0].requires.push(dependent_id);
    assert!(manifest.identity().is_err());
}

#[test]
fn many_to_many_components_preserve_independent_repositories_and_local_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let libdir = dir(root, "lib");
    let lib = Repository::initialize(&libdir).unwrap();
    let service = Repository::initialize(&dir(root, "service")).unwrap();
    let one = Project::initialize(&dir(root, "one"), "one").unwrap();
    let two = Project::initialize(&dir(root, "two"), "two").unwrap();
    fs::write(libdir.join("f"), b"standalone").unwrap();
    lib.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let main = "main".parse().unwrap();
    let tip = lib
        .commit_staged(
            &main,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"standalone".to_vec(),
        )
        .unwrap();
    let first = add(&one, &lib, "lib", "a/lib", &[]).unwrap();
    let second = add(&two, &lib, "lib", "b/lib", &[]).unwrap();
    assert_ne!(first.id, second.id);
    assert_eq!(first.repository, second.repository);
    assert!(add(&one, &lib, "duplicate", "a/else", &[]).is_err());
    add(&one, &service, "service", "a/service", &["lib"]).unwrap();
    assert!(one.remove_component("lib").is_err());
    assert!(matches!(
        two.components().unwrap()[0].state,
        BindingState::Available
    ));
    let before = two.manifest().unwrap().id;
    let moved = root.join("moved");
    fs::rename(&libdir, &moved).unwrap();
    assert!(matches!(
        two.components().unwrap()[0].state,
        BindingState::Missing
    ));
    let reopened = Repository::open(&moved).unwrap();
    assert!(two.bind_component("lib", &service).is_err());
    two.bind_component("lib", &reopened).unwrap();
    assert_eq!(
        two.manifest().unwrap().id,
        before,
        "machine bindings never affect the portable identity"
    );
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(tip));
    one.remove_component("service").unwrap();
    one.remove_component("lib").unwrap();
    assert!(one.components().unwrap().is_empty());
    assert_eq!(two.components().unwrap().len(), 1);
    let active = one.manifest().unwrap();
    let mut desired = active.manifest;
    let mut reused = first;
    reused.repository = service.info().id;
    desired.components.push(reused);
    assert!(
        one.apply_manifest(active.id, desired).is_err(),
        "removed component identities cannot be reassigned"
    );
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(tip));
}

#[test]
fn project_cli_discovers_both_domains_and_rejects_a_stale_edit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let component = dir(root, "component");
    Repository::initialize(&component).unwrap();
    let cli = |at: &Path, args: &[&str], success| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(at)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(if success { &out.stdout } else { &out.stderr })
            .unwrap()
    };
    cli(root, &["project", "init", "distributed"], true);
    let base = cli(root, &["project", "manifest"], true);
    let roots = cli(&component, &["root"], true);
    assert_eq!(
        roots["roots"]["repository"],
        serde_json::to_value(fs::canonicalize(&component).unwrap()).unwrap()
    );
    assert_eq!(
        roots["roots"]["project"],
        serde_json::to_value(fs::canonicalize(root).unwrap()).unwrap()
    );
    cli(
        &component,
        &[
            "project",
            "component",
            "add",
            "engine",
            "--repo",
            component.to_str().unwrap(),
            "--mount",
            "engine",
        ],
        true,
    );
    assert_eq!(
        cli(root, &["project", "status"], true)["components"][0]["state"],
        "available"
    );
    let project = Project::open(root).unwrap();
    let current = project.manifest().unwrap();
    let mut desired = current.manifest;
    desired.name = "new-name".into();
    let input = root.join("project.toml");
    fs::write(&input, desired.canonical_toml().unwrap()).unwrap();
    cli(
        root,
        &[
            "project",
            "apply",
            input.to_str().unwrap(),
            "--expect",
            base["manifest_id"].as_str().unwrap(),
        ],
        false,
    );
    cli(
        root,
        &[
            "project",
            "apply",
            input.to_str().unwrap(),
            "--expect",
            &current.id.to_string(),
        ],
        true,
    );
    assert_eq!(
        cli(root, &["project", "show"], true)["manifest"]["name"],
        "new-name"
    );
}

#[test]
fn simultaneous_project_membership_changes_are_serialized_without_loss() {
    let temp = tempfile::tempdir().unwrap();
    let path = dir(temp.path(), "project");
    let repo_a = dir(temp.path(), "left");
    let repo_b = dir(temp.path(), "right");
    Project::initialize(&path, "parallel").unwrap();
    Repository::initialize(&repo_a).unwrap();
    Repository::initialize(&repo_b).unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for (name, root) in [("left", repo_a), ("right", repo_b)] {
            let path = &path;
            let barrier = &barrier;
            scope.spawn(move || {
                let project = Project::open(path).unwrap();
                let repo = Repository::open(&root).unwrap();
                barrier.wait();
                add(&project, &repo, name, name, &[]).unwrap();
            });
        }
    });
    assert_eq!(Project::open(&path).unwrap().components().unwrap().len(), 2);
}

#[test]
fn malformed_other_domain_metadata_does_not_break_normal_commands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let nested = dir(root, "repo");
    Repository::initialize(&nested).unwrap();
    fs::write(root.join(".ravel-project"), b"broken Project marker").unwrap();
    let cli = |at: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(at)
            .args(args)
            .output()
            .unwrap()
    };
    let result = cli(&nested, &["status"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        !cli(&nested, &["root"]).status.success(),
        "the mixed root diagnostic should surface the bad marker"
    );
    fs::remove_file(root.join(".ravel-project")).unwrap();
    Project::initialize(root, "independent").unwrap();
    let broken = dir(root, "broken");
    fs::write(broken.join(".ravel"), b"broken repo marker").unwrap();
    assert!(cli(&broken, &["project", "show"]).status.success());
}
