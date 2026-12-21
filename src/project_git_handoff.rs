//! One independently verifiable Git repository per frozen Project component.
use crate::{
    git_exchange::{self, GitAlgorithm, GitExportOptions},
    object::ObjectId,
    project::{METADATA, Project, bindings},
    selector::Revision,
    snapshots::{SnapshotSelector, bound_repository},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug, Default)]
pub struct GitHandoffOptions {
    pub expected: Option<ObjectId>,
    pub components: Vec<String>,
    pub default_algorithm: GitAlgorithm,
    pub algorithms: BTreeMap<String, GitAlgorithm>,
    pub object_budget: Option<usize>,
    pub large_blob_budget: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectGitHandoff {
    pub schema: u8,
    pub project: Uuid,
    pub snapshot: String,
    pub complete_component_set: bool,
    pub components: Vec<GitHandoffComponent>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitHandoffComponent {
    pub name: String,
    pub component: Uuid,
    pub native_repository: Uuid,
    pub mount: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Uuid>,
    pub native_commit: String,
    pub native_tree: String,
    pub git_path: String,
    pub git_head: String,
    pub git_algorithm: String,
    pub git_objects: usize,
}

mod adopt;
pub use adopt::{GitAdoptOptions, GitAdoption, adopt_git_handoff};

impl ProjectGitHandoff {
    fn encoded(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(io::Error::other)
    }

    /// ID of the exact receipt bytes, for verification by the receiver.
    pub fn receipt_id(&self) -> io::Result<ObjectId> {
        Ok(crate::object::blob_id(&self.encoded()?))
    }
}

impl Project {
    /// Publish a fresh directory of packed Git repositories implementing
    /// this exact Project Snapshot's component pins. The portable manifest
    /// relates their histories without inventing a monorepo or moving refs.
    pub fn export_git_handoff(
        &self,
        source: &SnapshotSelector,
        into: &Path,
        options: &GitHandoffOptions,
    ) -> io::Result<ProjectGitHandoff> {
        let snapshot = self.resolve_snapshot(source)?;
        if options
            .expected
            .is_some_and(|expected| expected != snapshot.id)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project Snapshot no longer matches the expected handoff source",
            ));
        }
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let selected: BTreeSet<_> = options.components.iter().map(String::as_str).collect();
        if selected.len() != options.components.len() {
            return Err(invalid(
                "a Git handoff component was selected more than once",
            ));
        }
        let choices: Vec<_> = manifest
            .components
            .iter()
            .filter(|component| selected.is_empty() || selected.contains(component.name.as_str()))
            .collect();
        if choices.is_empty()
            || !selected.is_empty() && choices.len() != selected.len()
            || options
                .algorithms
                .keys()
                .any(|name| !choices.iter().any(|item| &item.name == name))
        {
            return Err(invalid(
                "Git handoff names a component outside the selected Snapshot scope",
            ));
        }
        let into = checked_target(into)?;
        if into.starts_with(self.info().root.join(METADATA)) {
            return Err(invalid(
                "Git handoff cannot publish inside its source Project metadata",
            ));
        }
        let binding = bindings(&self.connection()?)?;
        let mut owners = Vec::new();
        for component in choices {
            let pin = snapshot
                .pins
                .iter()
                .find(|pin| pin.component == component.id && pin.repository == component.repository)
                .ok_or_else(|| invalid("Git handoff lacks an exact component pin"))?;
            let repository = bound_repository(&binding, component.id, component.repository)?;
            if into.starts_with(repository.info().root.join(".ravel")) {
                return Err(invalid(
                    "Git handoff cannot publish inside source repository metadata",
                ));
            }
            if crate::history::load_commit(&repository, pin.commit)?.root != pin.tree {
                return Err(invalid(
                    "Git handoff component tree differs from its Snapshot pin",
                ));
            }
            owners.push((component, *pin, repository));
        }
        owners.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        let all = owners.len() == manifest.components.len();
        let branch = "main".parse().map_err(io::Error::other)?;
        crate::bundle::restore_new(
            &into,
            |staging| {
                let requirements = staging.join("components");
                fs::create_dir(&requirements)?;
                let mut rows = Vec::with_capacity(owners.len());
                for (component, pin, repo) in &owners {
                    let algorithm = options
                        .algorithms
                        .get(&component.name)
                        .copied()
                        .unwrap_or(options.default_algorithm);
                    // UUID rather than a user-provided spelling is portable
                    // even for component names reserved by some filesystems.
                    let name = format!("{}.git", component.id);
                    let bare_path = requirements.join(&name);
                    let selected = Revision::Commit(pin.commit);
                    let export = GitExportOptions {
                        algorithm,
                        packed: true,
                        durable: true,
                        object_budget: options.object_budget,
                        ..Default::default()
                    };
                    let exported = if let Some(bytes) = options.large_blob_budget {
                        git_exchange::export_with_large_blob_budget(
                            repo,
                            Some((&selected, &branch)),
                            &bare_path,
                            export,
                            bytes,
                        )?
                    } else {
                        git_exchange::export_revision_with_options(
                            repo, &selected, &branch, &bare_path, export,
                        )?
                    };
                    let native_commit = pin.commit.to_string();
                    if exported.branches != 1
                        || exported.source_revision.as_deref() != Some(native_commit.as_str())
                    {
                        return Err(invalid(
                            "Git handoff export does not describe the exact component Commit",
                        ));
                    }
                    let git = gix::open_opts(
                        &bare_path,
                        gix::open::Options::isolated().open_path_as_is(true),
                    )
                    .map_err(io::Error::other)?;
                    let git_head = git.head_id().map_err(io::Error::other)?.to_string();
                    rows.push(GitHandoffComponent {
                        name: component.name.clone(),
                        component: component.id,
                        native_repository: pin.repository,
                        mount: component.mount.clone(),
                        role: Some(component.role.clone()),
                        requires: component.requires.clone(),
                        native_commit,
                        native_tree: pin.tree.to_string(),
                        git_path: format!("components/{name}"),
                        git_head,
                        git_algorithm: exported.algorithm.into(),
                        git_objects: exported.objects,
                    });
                }
                let receipt = ProjectGitHandoff {
                    schema: 2,
                    project: snapshot.project,
                    snapshot: snapshot.id.to_string(),
                    complete_component_set: all,
                    components: rows,
                };
                crate::io::publish_new(&staging.join("handoff.json"), &receipt.encoded()?)?;
                Ok(receipt)
            },
            || crate::bundle::restore_cut("before-project-git-handoff"),
        )
    }
}

pub(super) fn checked_target(into: &Path) -> io::Result<PathBuf> {
    let name = into
        .file_name()
        .ok_or_else(|| invalid("Git handoff needs a new named directory"))?;
    let parent = into
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(parent.canonicalize()?.join(name))
}

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, repository::Repository};
    use std::process::Command;

    fn component(root: &Path, name: &str) -> Repository {
        let root = root.join(name);
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        commit(&repo, name);
        repo
    }

    fn commit(repo: &Repository, content: &str) -> ObjectId {
        fs::write(repo.info().root.join("f"), content).unwrap();
        repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"independent tracked history".to_vec(),
        )
        .unwrap()
    }

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn project_handoff_cut_child() {
        let Some(base) = std::env::var_os("RAVEL_TEST_GIT_HANDOFF_PROJECT") else {
            return;
        };
        let base = PathBuf::from(base);
        Project::open(&base.join("project"))
            .unwrap()
            .export_git_handoff(
                &"main".parse().unwrap(),
                &base.join("cut"),
                &GitHandoffOptions::default(),
            )
            .unwrap();
        panic!("Project Git handoff publication cut did not fire");
    }

    #[test]
    fn project_git_adoption_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_GIT_ADOPTION") else {
            return;
        };
        let root = PathBuf::from(root);
        let id = crate::object::blob_id(&fs::read(root.join("handoff/handoff.json")).unwrap());
        adopt_git_handoff(
            &root.join("handoff"),
            id,
            &root.join("adoption-cut"),
            "new-project",
            &GitAdoptOptions::default(),
        )
        .unwrap();
        panic!("Project Git adoption publication cut did not fire");
    }

    #[test]
    fn packed_mixed_format_project_handoff_is_pinned_selective_and_atomic() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let app = component(root, "app");
        let lib = component(root, "lib");
        let project_root = root.join("project");
        fs::create_dir(&project_root).unwrap();
        let project = Project::initialize(&project_root, "handoff").unwrap();
        for (repo, name) in [(&lib, "lib"), (&app, "app")] {
            project
                .add_component(
                    repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: format!("mount/{name}"),
                        role: if name == "app" { "service" } else { "library" }.into(),
                        requires: if name == "app" {
                            vec!["lib".into()]
                        } else {
                            vec![]
                        },
                    },
                )
                .unwrap();
        }
        let reference = "main".parse().unwrap();
        let intent = project
            .prepare_unprotected_snapshot(&reference, None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(intent.operation).unwrap();
        let latest = commit(&app, "native successor");
        fs::write(app.info().root.join("f"), "uncommitted work").unwrap();
        let options = GitHandoffOptions {
            expected: Some(snapshot.id),
            algorithms: BTreeMap::from([("app".into(), GitAlgorithm::Sha256)]),
            ..Default::default()
        };
        let source = SnapshotSelector::Id(snapshot.id);
        let into = root.join("handoff");
        assert!(
            project
                .export_git_handoff(
                    &source,
                    &root.join("bad"),
                    &GitHandoffOptions {
                        expected: Some(ObjectId([0; 32])),
                        ..Default::default()
                    }
                )
                .is_err()
        );
        assert!(!root.join("bad").exists());

        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_git_handoff::tests::project_handoff_cut_child",
            ])
            .env("RAVEL_TEST_GIT_HANDOFF_PROJECT", root)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-project-git-handoff")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(81), "{cut:?}");
        assert!(!root.join("cut").exists());

        let receipt = project
            .export_git_handoff(&source, &into, &options)
            .unwrap();
        assert!(receipt.complete_component_set);
        assert_eq!(receipt.components.len(), 2);
        assert_eq!(receipt.components[0].name, "app");
        assert_eq!(receipt.schema, 2);
        assert_eq!(
            receipt.components[0].requires,
            [receipt.components[1].component]
        );
        assert_eq!(receipt.components[0].role.as_deref(), Some("service"));
        assert_ne!(receipt.components[0].native_commit, latest.to_string());
        assert!(
            project
                .export_git_handoff(&source, &into, &options)
                .is_err()
        );
        let one = project
            .export_git_handoff(
                &source,
                &root.join("one"),
                &GitHandoffOptions {
                    components: vec!["lib".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!one.complete_component_set);
        assert_eq!(one.components[0].name, "lib");
        let subset_source = root.join("app-only-handoff");
        let app_only = project
            .export_git_handoff(
                &source,
                &subset_source,
                &GitHandoffOptions {
                    components: vec!["app".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!app_only.complete_component_set);
        assert_eq!(
            app_only.components[0].requires,
            [receipt.components[1].component]
        );
        let small = adopt_git_handoff(
            &subset_source,
            app_only.receipt_id().unwrap(),
            &root.join("app-only-adopted"),
            "app-only",
            &GitAdoptOptions::default(),
        )
        .unwrap();
        assert_eq!(small.dependency_edges, 0);
        assert_eq!(small.omitted_dependency_edges, 1);
        assert_eq!(
            small.components[0].omitted_source_dependencies,
            [receipt.components[1].component]
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(into.join("handoff.json")).unwrap()).unwrap();
        assert_eq!(manifest, serde_json::to_value(&receipt).unwrap());

        fs::rename(app.info().root.as_path(), root.join("app-offline")).unwrap();
        fs::rename(lib.info().root.as_path(), root.join("lib-offline")).unwrap();
        let receipt_id = receipt.receipt_id().unwrap();
        let adopted = root.join("adopted");
        assert!(
            adopt_git_handoff(
                &into,
                ObjectId([0; 32]),
                &adopted,
                "new-project",
                &GitAdoptOptions::default(),
            )
            .is_err()
        );
        assert!(!adopted.exists());
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_git_handoff::tests::project_git_adoption_cut_child",
            ])
            .env("RAVEL_TEST_GIT_ADOPTION", root)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-project-git-adoption")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(81), "{cut:?}");
        assert!(!root.join("adoption-cut").exists());
        let admitted = adopt_git_handoff(
            &into,
            receipt_id,
            &adopted,
            "new-project",
            &GitAdoptOptions::default(),
        )
        .unwrap();
        assert_ne!(admitted.new_project, receipt.project);
        assert_ne!(admitted.new_snapshot, receipt.snapshot);
        assert_eq!(admitted.source_snapshot, receipt.snapshot);
        assert_eq!(admitted.components.len(), 2);
        assert_eq!(admitted.dependency_edges, 1);
        assert_eq!(admitted.omitted_dependency_edges, 0);
        // Old schema-1 receipts contained only owner/path/Commit pins and
        // continue to import with no implied dependency or original role.
        let mut legacy = serde_json::to_value(&receipt).unwrap();
        legacy["schema"] = serde_json::Value::from(1);
        for row in legacy["components"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("role");
            row.as_object_mut().unwrap().remove("requires");
        }
        let legacy = serde_json::to_vec_pretty(&legacy).unwrap();
        fs::write(into.join("handoff.json"), &legacy).unwrap();
        let legacy_adoption = adopt_git_handoff(
            &into,
            crate::object::blob_id(&legacy),
            &root.join("legacy-adopted"),
            "legacy",
            &GitAdoptOptions::default(),
        )
        .unwrap();
        assert_eq!(legacy_adoption.dependency_edges, 0);
        assert_eq!(legacy_adoption.omitted_dependency_edges, 0);
        fs::write(into.join("handoff.json"), receipt.encoded().unwrap()).unwrap();
        let renamed = root.join("handoff-offline");
        fs::rename(&into, &renamed).unwrap();
        let reloaded = Project::open(&adopted).unwrap();
        let adoption_layout = reloaded.manifest().unwrap().manifest;
        let app = adoption_layout
            .components
            .iter()
            .find(|c| c.name == "app")
            .unwrap();
        let lib = adoption_layout
            .components
            .iter()
            .find(|c| c.name == "lib")
            .unwrap();
        assert_ne!(app.id, receipt.components[0].component);
        assert_eq!(app.requires, [lib.id]);
        assert_eq!(app.role, "service");
        assert!(app.pipeline.is_none() && app.deployment.is_none());
        assert!(adoption_layout.required_pipeline.is_none());
        reloaded
            .verify_snapshot(&"main".parse().unwrap(), true)
            .unwrap();
        let rerendered = reloaded
            .export_git_handoff(
                &"main".parse().unwrap(),
                &root.join("rerendered"),
                &GitHandoffOptions {
                    algorithms: options.algorithms.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        for (fresh, old) in rerendered.components.iter().zip(&receipt.components) {
            assert_eq!(fresh.git_head, old.git_head);
            assert_eq!(fresh.native_tree, old.native_tree);
            assert_ne!(fresh.native_repository, old.native_repository);
        }
        let witness: serde_json::Value = serde_json::from_slice(
            &fs::read(adopted.join(METADATA).join("GIT_ADOPTION.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(witness, serde_json::to_value(admitted).unwrap());
        for row in receipt.components {
            let path = renamed.join(row.git_path);
            let algorithm = if row.name == "app" { "sha256" } else { "sha1" };
            assert_eq!(
                git(&path, &["rev-parse", "--show-object-format"]),
                algorithm
            );
            assert_eq!(git(&path, &["rev-parse", "HEAD"]), row.git_head);
            assert_eq!(git(&path, &["show", "HEAD:f"]), row.name);
            git(&path, &["fsck", "--full", "--strict"]);
        }
    }
}
