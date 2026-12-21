//! Explicit inbound bridge. Existing Git is always read-only; only one named
//! inactive native branch is writable, with source and receiver pins.
use super::*;
use crate::refs::{install_branch, read_branch};
use rusqlite::{Connection, OptionalExtension};

pub struct GitBridgeRequest<'a> {
    pub source: &'a Path,
    pub upstream: &'a BranchName,
    pub expected_git: &'a str,
    pub tracking: &'a BranchName,
    pub expected_local: Option<ObjectId>,
    pub preserve_signed: bool,
    pub preview: bool,
}

#[derive(Clone, Copy, Default)]
pub struct GitBridgeFetchOptions<'a> {
    /// Reuse the exact prior tracking tip; independently verify its retained closure.
    pub reuse_boundary: bool,
    /// Logical bytes of all oversized Blobs in the resulting exact source closure.
    pub large_blob_budget: Option<u64>,
    /// Exact decoded Git bytes admitted for the translated (non-reused) portion.
    pub decoded_byte_budget: Option<u64>,
    /// Admit new typed Gitlink pins, without consulting submodules.
    pub preserve_gitlinks: bool,
    /// Bound Git graph translation and the exact native closure, separately.
    pub object_budget: Option<usize>,
    /// Stage small incoming Blobs in additive verified packs on a fenced receiver.
    pub packed: bool,
    /// Stored bytes allowed to copy into an isolated shared-clone view.
    pub borrowed_primary_budget: Option<u64>,
    /// The only approved local fallback stores for a shallow/partial source.
    pub donor_paths: &'a [&'a Path],
    /// Approve the common Git store backing the selected linked worktree.
    pub linked_common: Option<&'a Path>,
    /// Require the selected read-only Git reftable profile.
    pub reftable: bool,
}

#[derive(Debug, Serialize)]
pub struct GitBridgeFetch {
    pub algorithm: &'static str,
    pub upstream: String,
    pub tracking: String,
    pub git_tip: String,
    pub native_tip: String,
    pub previous: Option<String>,
    pub observed_objects: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_batches: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locally_recovered_objects: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borrowed_primary_copy_bytes: Option<u64>,
    pub preserved_signed_commits: usize,
    pub action: &'static str,
    pub published: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused_boundary: Option<GitBridgeBoundary>,
}

#[derive(Debug, Serialize)]
pub struct GitBridgeBoundary {
    pub git_commit: String,
    pub native_commit: String,
    pub translated_objects: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Upstream {
    directory: String,
    branch: String,
    signed: bool,
    git_tip: String,
    native_tip: Vec<u8>,
    objects: usize,
    signed_commits: usize,
}

pub fn fetch_bridge(
    repo: &Repository,
    request: &GitBridgeRequest<'_>,
) -> io::Result<GitBridgeFetch> {
    fetch_bridge_with_options(repo, request, GitBridgeFetchOptions::default())
}

/// Reuse only the previously confirmed exact Git/native branch tip. The
/// resulting native closure is still verified in full before publication.
pub fn fetch_bridge_with_boundary(
    repo: &Repository,
    request: &GitBridgeRequest<'_>,
) -> io::Result<GitBridgeFetch> {
    fetch_bridge_with_options(
        repo,
        request,
        GitBridgeFetchOptions {
            reuse_boundary: true,
            ..Default::default()
        },
    )
}

pub fn fetch_bridge_with_options(
    repo: &Repository,
    request: &GitBridgeRequest<'_>,
    options: GitBridgeFetchOptions<'_>,
) -> io::Result<GitBridgeFetch> {
    let GitBridgeFetchOptions {
        reuse_boundary,
        large_blob_budget,
        decoded_byte_budget,
        preserve_gitlinks,
        object_budget,
        packed,
        donor_paths,
        borrowed_primary_budget,
        linked_common,
        reftable: approved_table,
    } = options;
    let defaults = if request.preview {
        DISPOSABLE_CHECK
    } else {
        NORMAL_IMPORT
    };
    let graph_budget = crate::verify::graph_budget(object_budget)?;
    let translation_budget = object_budget.unwrap_or(defaults.objects);
    if decoded_byte_budget == Some(0) {
        return Err(invalid("decoded Git bridge byte budget must be positive"));
    }
    if reuse_boundary && request.preview {
        return Err(invalid(
            "boundary reuse requires the existing native storage, not a scratch preview",
        ));
    }
    if large_blob_budget.is_some() {
        large_stream::supported_platform()?;
    }
    let expected = GitId::from_hex(request.expected_git.as_bytes()).map_err(git_err)?;
    if expected.to_string() != request.expected_git {
        return Err(invalid("an exact canonical Git object name is required"));
    }
    let _workspace = if request.preview {
        None
    } else {
        Some(repo.lock_worktree(false)?)
    };
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    if packed && !request.preview && !repo.pool().has_guarded_lease() {
        let floor: u32 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(sql_error)?;
        if floor < crate::bundle::PACKED_RESTORE_SCHEMA {
            return Err(invalid(
                "packed Git bridge needs an existing packed-reader fence or a guarded pool",
            ));
        }
    }
    let prior = {
        let tx = db.transaction().map_err(sql_error)?;
        local_expectation(&tx, request)?
    };
    let store_path = linked_common.unwrap_or(request.source);
    if borrowed_primary_budget.is_some() && (donor_paths.is_empty() || approved_table) {
        return Err(invalid(
            "borrowed Git bridge needs explicit donors and a files-ref source",
        ));
    }
    if borrowed_primary_budget.is_some()
        && linked_common.is_some()
        && repo
            .info()
            .root
            .canonicalize()?
            .starts_with(request.source.canonicalize()?)
    {
        return Err(invalid(
            "borrowed bridge receiver must be outside the linked source worktree",
        ));
    }
    let borrowed = borrowed_primary_budget
        .map(|budget| {
            borrowed::BridgeView::create(
                store_path,
                &repo.info().root,
                GitAlgorithm::from_hash(expected.kind())?,
                budget,
            )
        })
        .transpose()?;
    let mut source = if let Some(view) = &borrowed {
        view.open()?
    } else if donor_paths.is_empty() {
        open_local(store_path)?
    } else {
        open_local_layout(store_path, shallow::Layout::Optional, true)?
    };
    let common_directory = borrowed.as_ref().map_or_else(
        || fs::canonicalize(source.git_dir()),
        |view| Ok(view.location().to_owned()),
    )?;
    let linked_control = linked_common
        .map(|_| {
            if approved_table {
                linked::LinkedControl::for_reftable(request.source, &common_directory)
            } else {
                linked::LinkedControl::for_branch(
                    request.source,
                    &common_directory,
                    request.upstream,
                )
            }
        })
        .transpose()?;
    let boundary_seal = shallow::optional_boundary_seal(source.git_dir(), source.object_hash())?;
    if donor_paths.is_empty() && boundary_seal.is_some() {
        return Err(stale(
            "Git source became shallow without an approved local donor",
        ));
    }
    let donors = partial::open_donors(&source, donor_paths)?;
    let partial_bodies = (!donor_paths.is_empty()).then_some(PartialBodies { donors: &donors });
    source.object_cache_size(8 << 20);
    let directory = linked_control
        .as_ref()
        .map_or(common_directory.as_path(), |control| {
            control.administrative.as_path()
        });
    let directory = directory
        .to_str()
        .ok_or_else(|| invalid("Git bridge requires a portable absolute source path"))?
        .to_owned();
    if prior.as_ref().is_some_and(|row| {
        row.directory != directory
            || row.branch != request.upstream.as_str()
            || row.signed != request.preserve_signed
    }) {
        return Err(stale(
            "native bridge name belongs to another Git source, branch, or import mode",
        ));
    }
    let table = if approved_table {
        Some(reftable::SelectedRefs::open(store_path, &source)?)
    } else {
        if reftable::uses_reftable(&source) {
            return Err(invalid(
                "inbound Git reftable bridge requires explicit --reftable",
            ));
        }
        None
    };
    let selected = BTreeSet::from([request.upstream.as_str()]);
    let read_selected = || -> io::Result<SourceRefs> {
        if let Some(control) = &linked_control {
            control.recheck(request.source, &common_directory)?;
        }
        if let Some(view) = &borrowed {
            return view.observe(store_path, request.upstream);
        }
        if shallow::optional_boundary_seal(source.git_dir(), source.object_hash())? != boundary_seal
        {
            return Err(stale(
                "the exact Git source boundary changed during bridge verification",
            ));
        }
        if let Some(observer) = &table {
            let algorithm = GitAlgorithm::from_hash(source.object_hash())?;
            if let Some(control) = &linked_control {
                observer.require_linked_head(control, request.source, request.upstream)?;
            }
            let found =
                observer.observe(algorithm, request.upstream, &selected, &BTreeSet::new())?;
            if let Some(control) = &linked_control {
                observer.require_linked_head(control, request.source, request.upstream)?;
            }
            Ok(select_refs(found, Some(request.upstream))?.0)
        } else {
            Ok(read_selected_source_refs(&source, Some(request.upstream))?.0)
        }
    };
    let frozen = read_selected()?;
    if frozen.branch[request.upstream.as_str()] != expected {
        return Err(stale(
            "Git branch does not match the exact expected object name",
        ));
    }

    if let Some(old) = prior.as_ref() {
        let old_git = GitId::from_hex(old.git_tip.as_bytes()).map_err(git_err)?;
        if expected == old_git {
            let tip = request
                .expected_local
                .ok_or_else(|| invalid("bridge ref has no exact native tip"))?;
            verify_bridge_source(repo, tip, large_blob_budget, graph_budget)?;
            if read_selected()? != frozen || local_expectation(&db, request)? != prior {
                return Err(stale(
                    "exact Git or native bridge ref changed during verification",
                ));
            }
            return Ok(GitBridgeFetch {
                algorithm: frozen.algorithm.name(),
                upstream: request.upstream.as_str().into(),
                tracking: request.tracking.as_str().into(),
                git_tip: expected.to_string(),
                native_tip: tip.to_string(),
                previous: Some(tip.to_string()),
                observed_objects: old.objects,
                packed_batches: packed.then_some(0),
                locally_recovered_objects: partial_bodies.map(|_| 0),
                borrowed_primary_copy_bytes: borrowed.as_ref().map(|view| view.primary_bytes),
                preserved_signed_commits: old.signed_commits,
                action: "unchanged",
                published: false,
                reused_boundary: None,
            });
        }
        if !extends_git(&source, partial_bodies, expected, old_git, graph_budget)? {
            return Err(stale(
                "Git branch diverged or rewound; use another inactive branch to review",
            ));
        }
    }

    let boundary = if reuse_boundary {
        prior
            .as_ref()
            .map(|old| {
                let git = GitId::from_hex(old.git_tip.as_bytes()).map_err(git_err)?;
                let native = request
                    .expected_local
                    .ok_or_else(|| invalid("bridge has no native boundary"))?;
                if mapped_object(repo, &old.git_tip)? != Some((native, Kind::Commit)) {
                    return Err(stale(
                        "confirmed Git bridge mapping does not match the native boundary",
                    ));
                }
                // Verify the immutable old Git tip itself is still available;
                // its agreed native closure is checked with the new candidate.
                let (store, header, _) = offline_object_source(&source, partial_bodies, git)?;
                read_git_object_with_header(store, git, GitKind::Commit, header)?;
                Ok((git, native))
            })
            .transpose()?
    } else {
        None
    };
    // Preview imports only into disposable storage and returns the same
    // complete-closure result, without touching live refs or pools.
    let scratch = request.preview.then(tempfile::tempdir).transpose()?;
    let staged;
    let target = if let Some(temp) = &scratch {
        staged = Repository::initialize(temp.path())?;
        &staged
    } else {
        repo
    };
    let mut pack_ingest = packed
        .then(|| crate::blob_pack::CompactIngest::new(target.pool()))
        .transpose()?;
    let mut metadata_ingest = None;
    let mut population = target.pool().record_population();
    let mut importer = ImportReader {
        git: &source,
        pool: &mut population,
        blob_ingest: &mut pack_ingest,
        metadata_ingest: &mut metadata_ingest,
        adaptive_pool: None,
        map: boundary
            .map(|(git, id)| {
                (
                    git,
                    Imported {
                        id,
                        kind: Kind::Commit,
                    },
                )
            })
            .into_iter()
            .collect(),
        limits: ImportLimits {
            objects: translation_budget,
            preserve_signed: request.preserve_signed,
            reuse_verified_blobs: packed && !request.preview,
            preserve_gitlinks,
            large_blob_budget,
            total_bytes: decoded_byte_budget.or(defaults.total_bytes),
            ..defaults
        },
        bytes: 0,
        large_bytes_left: large_blob_budget,
        preserved_signed_commits: 0,
        preserved_signed_tags: 0,
        preserved_encoded_commits: 0,
        preserved_merge_tags: 0,
        preserved_device_names: 0,
        preserved_case_aliases: 0,
        partial_bodies,
        locally_recovered_objects: 0,
    };
    let tip = importer.translate(expected, GitKind::Commit)?;
    if let Some(old) = prior.as_ref() {
        let last = GitId::from_hex(old.git_tip.as_bytes()).map_err(git_err)?;
        if !importer.map.get(&last).is_some_and(|value| {
            value.kind == Kind::Commit && value.id.0.as_slice() == old.native_tip
        }) {
            return Err(stale(
                "Git branch diverged or rewound; use another inactive branch to review",
            ));
        }
    }
    let locally_recovered_objects = partial_bodies.map(|_| importer.locally_recovered_objects);
    let (map, preserved_signed_commits) = (importer.map, importer.preserved_signed_commits);
    let packed_batches = match pack_ingest {
        Some(ingest) if request.preview => Some(ingest.install(target.pool())?),
        Some(ingest) => Some(ingest.install_fenced(target.pool())?),
        None => None,
    };
    if packed {
        crate::bundle::restore_cut("git-bridge-inbound-after-packs");
    }
    verify_bridge_source(target, tip.id, large_blob_budget, graph_budget)?;
    if request.expected_local == Some(tip.id) {
        return Err(invalid(
            "different exact Git commits collapsed to one native identity",
        ));
    }
    let action = if request.expected_local.is_some() {
        "fast_forward"
    } else {
        "create"
    };
    if read_selected()? != frozen {
        return Err(stale("Git source ref changed during bridge verification"));
    }
    if request.preview && local_expectation(&db, request)? != prior {
        return Err(stale("native branch changed during the bridge preview"));
    }
    if !request.preview {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if local_expectation(&tx, request)? != prior {
            return Err(stale("native bridge receipt changed during verification"));
        }
        crate::journal::ensure_idle(&tx)?;
        write_git_mappings(&tx, frozen.algorithm, &map)?;
        crate::operations::ensure_schema(&tx)?;
        install_branch(&tx, request.tracking, tip.id)?;
        ensure_receipt_capacity(&tx, map.len())?;
        tx.execute(
                "INSERT INTO git_bridge_inbound(name,directory,upstream,preserve_signed,git_tip,native_tip,objects,signed_commits)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(name) DO UPDATE SET git_tip=excluded.git_tip,native_tip=excluded.native_tip,
                 objects=excluded.objects,signed_commits=excluded.signed_commits",
                params![request.tracking.as_str(),directory,request.upstream.as_str(),request.preserve_signed,
                    expected.to_string(),&tip.id.0[..],map.len(),preserved_signed_commits],
            ).map_err(sql_error)?;
        record(
            &tx,
            Uuid::new_v4(),
            Event {
                kind: OperationKind::Branch,
                subject: request.tracking.as_str(),
                from_branch: None,
                before: request.expected_local,
                after: tip.id,
                related: None,
            },
        )?;
        tx.commit().map_err(sql_error)?;
    }
    Ok(GitBridgeFetch {
        algorithm: frozen.algorithm.name(),
        upstream: request.upstream.as_str().into(),
        tracking: request.tracking.as_str().into(),
        git_tip: expected.to_string(),
        native_tip: tip.id.to_string(),
        previous: request.expected_local.map(|id| id.to_string()),
        observed_objects: map.len(),
        packed_batches,
        locally_recovered_objects,
        borrowed_primary_copy_bytes: borrowed.as_ref().map(|view| view.primary_bytes),
        preserved_signed_commits,
        action,
        published: !request.preview,
        reused_boundary: boundary.map(|(git, native)| GitBridgeBoundary {
            git_commit: git.to_string(),
            native_commit: native.to_string(),
            translated_objects: map.len() - 1,
        }),
    })
}

const RECEIPT_TABLE: &str = "CREATE TABLE IF NOT EXISTS git_bridge_inbound(
    name TEXT PRIMARY KEY, directory TEXT NOT NULL, upstream TEXT NOT NULL,
    preserve_signed INTEGER NOT NULL CHECK(preserve_signed IN (0,1)),
    git_tip TEXT NOT NULL, native_tip BLOB NOT NULL CHECK(length(native_tip)=32),
    objects INTEGER NOT NULL CHECK(objects >= 1),
    signed_commits INTEGER NOT NULL CHECK(signed_commits BETWEEN 0 AND objects)
) WITHOUT ROWID, STRICT;";

/// Widen only a legacy table that would reject this exact checked count.
/// Columns and meanings stay readable by older binaries. Ref, evidence,
/// and migration commit together in the caller's publication transaction.
fn ensure_receipt_capacity(tx: &rusqlite::Transaction<'_>, objects: usize) -> io::Result<()> {
    tx.execute_batch(RECEIPT_TABLE).map_err(sql_error)?;
    if objects > MAX_OBJECTS {
        let definition: String = tx
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='git_bridge_inbound' AND type='table'",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if definition.contains("objects BETWEEN 1 AND 1000000") {
            tx.execute_batch("ALTER TABLE git_bridge_inbound RENAME TO git_bridge_inbound_legacy;")
                .map_err(sql_error)?;
            tx.execute_batch(RECEIPT_TABLE).map_err(sql_error)?;
            tx.execute_batch(
                "INSERT INTO git_bridge_inbound
                 SELECT name,directory,upstream,preserve_signed,git_tip,native_tip,objects,signed_commits
                   FROM git_bridge_inbound_legacy;
                 DROP TABLE git_bridge_inbound_legacy;",
            )
            .map_err(sql_error)?;
        }
    }
    Ok(())
}

fn verify_bridge_source(
    repo: &Repository,
    tip: ObjectId,
    large_blob_budget: Option<u64>,
    object_budget: usize,
) -> io::Result<()> {
    let Some(mut left) = large_blob_budget else {
        return repo.verify_commit_closure_with_object_budget(tip, Some(object_budget));
    };
    crate::verify::walk_with_blob_check_and_budget(
        repo,
        vec![(Kind::Commit, tip)],
        object_budget,
        |_, _| Ok(()),
        |id| {
            let length = repo.pool().blob_length(id)?;
            if length > MAX_OBJECT_BYTES {
                left = left.checked_sub(length).ok_or_else(|| {
                    invalid("verified Git bridge closure exceeds the approved large-Blob budget")
                })?;
            }
            repo.pool().verify_blob(id)
        },
    )?;
    Ok(())
}

fn extends_git(
    source: &gix::Repository,
    partial: Option<PartialBodies<'_>>,
    tip: GitId,
    ancestor: GitId,
    object_budget: usize,
) -> io::Result<bool> {
    let mut pending = std::collections::VecDeque::from([tip]);
    let mut seen = HashSet::from([tip]);
    while let Some(id) = pending.pop_front() {
        if id == ancestor {
            return Ok(true);
        }
        let (store, header, _) = offline_object_source(source, partial, id)?;
        let raw = read_git_object_with_header(store, id, GitKind::Commit, header)?;
        let commit = raw.try_into_commit().map_err(git_err)?;
        for parent in commit.decode().map_err(git_err)?.parents() {
            if seen.insert(parent) {
                if seen.len() > object_budget {
                    return Err(invalid("Git bridge ancestry exceeds its graph budget"));
                }
                pending.push_back(parent);
            }
        }
    }
    Ok(false)
}

fn local_expectation(
    db: &Connection,
    request: &GitBridgeRequest<'_>,
) -> io::Result<Option<Upstream>> {
    if crate::workspace::active_branch(db)? == *request.tracking {
        return Err(stale("Git bridge requires an inactive native branch"));
    }
    let branch = read_branch(db, request.tracking)?;
    if branch != request.expected_local {
        return Err(stale(
            "native bridge branch differs from its exact expectation",
        ));
    }
    let present = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='git_bridge_inbound' AND type='table')",
        [], |r| r.get::<_,bool>(0),
    ).map_err(sql_error)?;
    let receipt = if present {
        db.query_row(
            "SELECT directory,upstream,preserve_signed,git_tip,native_tip,objects,signed_commits FROM git_bridge_inbound WHERE name=?1",
            [request.tracking.as_str()], |row| Ok(Upstream {
                directory: row.get(0)?, branch: row.get(1)?, signed: row.get(2)?,
                git_tip: row.get(3)?,native_tip: row.get(4)?,objects: row.get(5)?,signed_commits: row.get(6)?
            }),
        ).optional().map_err(sql_error)?
    } else {
        None
    };
    match (&receipt, branch) {
        (None, None) => (),
        (Some(row), Some(tip)) if row.native_tip.as_slice() == &tip.0[..] => (),
        _ => {
            return Err(stale(
                "native branch is not owned by this bridge receipt; choose a fresh name",
            ));
        }
    }
    Ok(receipt)
}

fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_receipt_capacity_is_widened_atomically_without_changing_columns() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(&RECEIPT_TABLE.replace("objects >= 1", "objects BETWEEN 1 AND 1000000"))
            .unwrap();
        let insert = "INSERT INTO git_bridge_inbound
                      VALUES(?1,'source','main',1,'git-id',zeroblob(32),?2,2)";
        db.execute(insert, params!["prior", MAX_OBJECTS]).unwrap();

        let wide = MAX_OBJECTS + 1;
        assert!(db.execute(insert, params!["wide", wide]).is_err());
        {
            let tx = db.transaction().unwrap();
            ensure_receipt_capacity(&tx, wide).unwrap();
            tx.execute(insert, params!["wide", wide]).unwrap();
            tx.rollback().unwrap();
        }
        assert!(db.execute(insert, params!["wide", wide]).is_err());

        {
            let tx = db.transaction().unwrap();
            ensure_receipt_capacity(&tx, wide).unwrap();
            tx.execute(insert, params!["wide", wide]).unwrap();
            tx.commit().unwrap();
        }
        let observations = db
            .prepare("SELECT name,objects,signed_commits FROM git_bridge_inbound ORDER BY name")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<(String, usize, usize)>, _>>()
            .unwrap();
        assert_eq!(
            observations,
            [("prior".into(), MAX_OBJECTS, 2), ("wide".into(), wide, 2)]
        );
        assert!(db.execute(insert, params!["invalid", 0]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn packed_inbound_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_TEST_PACKED_INBOUND_SOURCE") else {
            return;
        };
        let receiver = std::env::var_os("RAVEL_TEST_PACKED_INBOUND_TARGET").unwrap();
        let tip = std::env::var("RAVEL_TEST_PACKED_INBOUND_TIP").unwrap();
        let repo = Repository::open(Path::new(&receiver)).unwrap();
        fetch_bridge_with_options(
            &repo,
            &GitBridgeRequest {
                source: Path::new(&source),
                upstream: &"main".parse().unwrap(),
                tracking: &"incoming".parse().unwrap(),
                expected_git: &tip,
                expected_local: None,
                preserve_signed: false,
                preview: false,
            },
            GitBridgeFetchOptions {
                packed: true,
                ..Default::default()
            },
        )
        .unwrap();
        panic!("packed inbound process cut did not run");
    }

    #[cfg(unix)]
    #[test]
    fn packed_inbound_process_cut_keeps_refs_and_reuses_the_checked_pack() {
        use std::process::Command;
        if !Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("git-source");
        let target = temp.path().join("native-target");
        std::fs::create_dir(&source).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&source)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?} {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--initial-branch=main", "--object-format=sha1"]);
        std::fs::write(source.join("base"), b"kept immutable base body").unwrap();
        git(&["add", "base"]);
        git(&["commit", "-m", "exact base"]);
        let main = "main".parse().unwrap();
        super::super::import_preserving_metadata(
            &source,
            &target,
            Some(&main),
            super::super::GitImportOptions {
                compact_blobs: true,
                ..Default::default()
            },
        )
        .unwrap();
        let before = std::fs::read_dir(target.join(".ravel/pool/packs"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|item| item.path().extension().is_some_and(|ext| ext == "pack"))
            .count();
        std::fs::write(source.join("new"), b"independent incoming Blob").unwrap();
        git(&["add", "new"]);
        git(&["commit", "-m", "exact successor"]);
        let tip = git(&["rev-parse", "HEAD"]);
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_exchange::bridge::tests::packed_inbound_cut_child",
            ])
            .env("RAVEL_TEST_PACKED_INBOUND_SOURCE", &source)
            .env("RAVEL_TEST_PACKED_INBOUND_TARGET", &target)
            .env("RAVEL_TEST_PACKED_INBOUND_TIP", &tip)
            .env("RAVEL_TEST_BUNDLE_CUT", "git-bridge-inbound-after-packs")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(81), "{child:?}");
        let repo = Repository::open(&target).unwrap();
        let incoming = "incoming".parse().unwrap();
        assert_eq!(repo.read_branch(&incoming).unwrap(), None);
        repo.verify(true).unwrap();
        let middle = std::fs::read_dir(target.join(".ravel/pool/packs"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|item| item.path().extension().is_some_and(|ext| ext == "pack"))
            .count();
        assert_eq!(middle, before + 1);
        let accepted = fetch_bridge_with_options(
            &repo,
            &GitBridgeRequest {
                source: &source,
                upstream: &main,
                tracking: &incoming,
                expected_git: &tip,
                expected_local: None,
                preserve_signed: false,
                preview: false,
            },
            GitBridgeFetchOptions {
                packed: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(accepted.published && accepted.packed_batches == Some(0));
        assert_eq!(
            repo.read_branch(&incoming).unwrap(),
            Some(accepted.native_tip.parse().unwrap())
        );
        repo.verify(true).unwrap();
    }
}
