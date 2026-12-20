//! Durable conflict choices. These rows do not grant permission to write
//! working files: they must be converted atomically to a verified file intent.
use crate::{
    format::Mode,
    index,
    merge::{Conflict, ConflictKind, MergePlan},
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    workspace::{active_branch, schema},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::{collections::BTreeSet, io};
use uuid::Uuid;

pub use crate::replay::Choice;

#[derive(Debug)]
pub struct ConflictChoice {
    pub conflict: Conflict,
    pub choice: Option<Choice>,
    pub custom: Option<(Mode, ObjectId)>,
}

#[derive(Debug)]
pub struct MergeDraft {
    pub operation: Uuid,
    pub branch: BranchName,
    pub base: ObjectId,
    pub ours: ObjectId,
    pub theirs: ObjectId,
    pub conflicts: Vec<ConflictChoice>,
}

pub(crate) const MAX_FILE_RESOLUTIONS: usize = 16;
pub(crate) const MAX_RESOLUTION_BYTES: usize = 8 << 20;

type ExistingChoice = (Option<Choice>, Option<(Mode, ObjectId)>);

pub(crate) struct FileResolution<'a> {
    pub path: &'a RepoPath,
    pub data: &'a [u8],
    pub mode: Mode,
    pub expected: Option<ExistingChoice>,
}

impl Repository {
    pub(crate) fn record_merge_draft(&self, plan: &MergePlan) -> io::Result<MergeDraft> {
        let _lock = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        if plan.conflicts.is_empty() || plan.conflicts.len() > 1_000_000 {
            return Err(invalid("invalid number of merge conflicts"));
        }
        if active_branch(&tx)? != plan.branch || read_branch(&tx, &plan.branch)? != plan.ours {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "active branch changed before conflict receipt",
            ));
        }
        let (clock, adds) = index::snapshot(&tx)?;
        if !adds.is_empty() || !index::removals(&tx)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "commit or unstage changes before merging",
            ));
        }
        crate::journal::ensure_merge_schema(&tx)?;
        let operation = Uuid::new_v4();
        let ours = plan
            .ours
            .ok_or_else(|| invalid("merge draft requires an active commit"))?;
        let base = plan
            .base
            .ok_or_else(|| invalid("merge draft requires a shared base"))?;
        if let Some(merged) = &plan.virtual_base {
            // The draft names its base as an ordinary retained Commit root.
            self.persist_virtual_base(merged)?;
        }
        tx.execute(
            "INSERT INTO merge_draft VALUES(1,?1,?2,?3,?4,?5,?6,?7)",
            params![
                operation.to_string(),
                plan.branch.as_str(),
                &base.0[..],
                &ours.0[..],
                &plan.theirs.0[..],
                clock,
                plan.conflicts.len()
            ],
        )
        .map_err(sql_error)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO merge_choices VALUES(?1,?2,?3,?4,?5,?6,NULL)")
                .map_err(sql_error)?;
            for c in &plan.conflicts {
                insert
                    .execute(params![
                        operation.to_string(),
                        c.path.as_str(),
                        stored_kind(c),
                        encode_node(c.base),
                        encode_node(c.ours),
                        encode_node(c.theirs)
                    ])
                    .map_err(sql_error)?;
            }
        }
        record_ambiguous_bases(&tx, operation, &plan.conflicts)?;
        tx.commit().map_err(sql_error)?;
        Ok(MergeDraft {
            operation,
            branch: plan.branch.clone(),
            base,
            ours,
            theirs: plan.theirs,
            conflicts: plan
                .conflicts
                .iter()
                .cloned()
                .map(|conflict| ConflictChoice {
                    conflict,
                    choice: None,
                    custom: None,
                })
                .collect(),
        })
    }

    pub fn pending_merge(&self) -> io::Result<Option<MergeDraft>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if schema(&tx)? < 9 {
            return Ok(None);
        }
        let header=tx.query_row(
            "SELECT operation,branch,base,ours,theirs,path_count FROM merge_draft WHERE singleton=1",
            [], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Vec<u8>>(2)?,r.get::<_,Vec<u8>>(3)?,
                r.get::<_,Vec<u8>>(4)?,r.get::<_,usize>(5)?)),
        ).optional().map_err(sql_error)?;
        let Some((operation, branch, base, ours, theirs, count)) = header else {
            return Ok(None);
        };
        let sql = if schema(&tx)? >= 14 {
            "SELECT c.path,c.kind,c.base,c.ours,c.theirs,c.choice,f.node FROM merge_choices c
             LEFT JOIN merge_file_resolutions f ON f.operation=c.operation AND f.path=c.path
             WHERE c.operation=?1 ORDER BY c.path"
        } else {
            "SELECT path,kind,base,ours,theirs,choice,NULL FROM merge_choices WHERE operation=?1 ORDER BY path"
        };
        let ambiguous = ambiguous_bases(&tx, &operation)?;
        let mut query = tx.prepare(sql).map_err(sql_error)?;
        let mut rows = query.query([&operation]).map_err(sql_error)?;
        let mut conflicts = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            if conflicts.len() >= count || conflicts.len() >= 1_000_000 {
                return Err(invalid("merge draft conflict count mismatch"));
            }
            let text = row.get::<_, String>(0).map_err(sql_error)?;
            let marked = ambiguous.contains(&text);
            let path = text.parse().map_err(io::Error::other)?;
            let kind = match row.get::<_, u8>(1).map_err(sql_error)? {
                1 | 2 if marked => ConflictKind::AmbiguousBase,
                1 => ConflictKind::BothAdded,
                2 => ConflictKind::DeleteModify,
                3 => ConflictKind::FileType,
                4 => ConflictKind::OverlappingContent,
                5 => ConflictKind::AmbiguousBase,
                _ => return Err(invalid("unknown merge conflict kind")),
            };
            if marked && kind != ConflictKind::AmbiguousBase {
                return Err(invalid("ambiguous merge base marker has an invalid kind"));
            }
            let conflict = Conflict {
                path,
                kind,
                base: decode_node(row.get(2).map_err(sql_error)?)?,
                ours: decode_node(row.get(3).map_err(sql_error)?)?,
                theirs: decode_node(row.get(4).map_err(sql_error)?)?,
            };
            let choice = match row.get::<_, Option<u8>>(5).map_err(sql_error)? {
                None => None,
                Some(1) => Some(Choice::Ours),
                Some(2) => Some(Choice::Theirs),
                Some(3) => Some(Choice::Base),
                _ => return Err(invalid("unknown recorded merge resolution")),
            };
            let custom = decode_node(row.get(6).map_err(sql_error)?)?;
            if custom.is_some()
                && (choice.is_some()
                    || !custom
                        .is_some_and(|(mode, _)| matches!(mode, Mode::File | Mode::Executable)))
            {
                return Err(invalid("invalid custom merge resolution"));
            }
            conflicts.push(ConflictChoice {
                conflict,
                choice,
                custom,
            });
        }
        if count == 0 || count != conflicts.len() {
            return Err(invalid("merge draft conflict count mismatch"));
        }
        Ok(Some(MergeDraft {
            operation: Uuid::parse_str(&operation).map_err(io::Error::other)?,
            branch: branch.parse().map_err(io::Error::other)?,
            base: decode_id(base)?,
            ours: decode_id(ours)?,
            theirs: decode_id(theirs)?,
            conflicts,
        }))
    }

    pub fn choose_merge_resolution(
        &self,
        operation: Uuid,
        path: &RepoPath,
        choice: Choice,
    ) -> io::Result<()> {
        let _lock = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if choice == Choice::Base
            && schema(&tx)? >= 9
            && ambiguous_bases(&tx, &operation.to_string())?.contains(path.as_str())
        {
            return Err(invalid(
                "the merge bases disagree on this path, so it has no base version; \
                 choose --ours, --theirs or an edited --resolve-file",
            ));
        }
        if schema(&tx)? < 9
            || tx
                .execute(
                    "UPDATE merge_choices SET choice=?1 WHERE operation=?2 AND path=?3",
                    params![choice as u8, operation.to_string(), path.as_str()],
                )
                .map_err(sql_error)?
                != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "path is not in the specified unresolved merge",
            ));
        }
        if schema(&tx)? >= 14 {
            tx.execute(
                "DELETE FROM merge_file_resolutions WHERE operation=?1 AND path=?2",
                params![operation.to_string(), path.as_str()],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)
    }

    /// Render one pending text conflict with diff3 markers for editing in a
    /// separate file. Nothing is recorded and no working file is read or
    /// written; the result is resolved with an edited `--resolve-file`.
    pub fn render_merge_conflict(&self, path: &RepoPath) -> io::Result<(Vec<u8>, usize)> {
        let draft = self
            .pending_merge()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        let row = draft
            .conflicts
            .iter()
            .find(|row| &row.conflict.path == path)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "path is not in the merge draft")
            })?;
        let c = &row.conflict;
        let (Some(ours), Some(theirs)) = (c.ours, c.theirs) else {
            return Err(invalid(
                "one side removed this path; choose --ours or --theirs",
            ));
        };
        if c.kind == ConflictKind::FileType
            || [c.base, Some(ours), Some(theirs)]
                .into_iter()
                .flatten()
                .any(|(mode, _)| !matches!(mode, Mode::File | Mode::Executable))
        {
            return Err(invalid("only regular-file conflicts can be rendered"));
        }
        let text = |id: ObjectId| {
            self.merge_content(id)?
                .ok_or_else(|| invalid("conflict content is too large to render"))
        };
        let base = c.base.map(|(_, id)| text(id)).transpose()?;
        let short = |id: ObjectId| id.to_string()[..12].to_owned();
        let ours_label = format!("ours ({} {})", draft.branch.as_str(), short(draft.ours));
        let theirs_label = format!("theirs ({})", short(draft.theirs));
        let base_label = format!("base ({})", short(draft.base));
        crate::merge::render_conflict(
            base.as_deref(),
            &text(ours.1)?,
            &text(theirs.1)?,
            &crate::merge::ConflictLabels {
                ours: &ours_label,
                base: c.base.is_some().then_some(base_label.as_str()),
                theirs: &theirs_label,
            },
        )
        .ok_or_else(|| invalid("conflict content is not mergeable text"))
    }

    /// Record exact bytes for a regular-file conflict, without writing the worktree.
    pub fn choose_merge_file(
        &self,
        operation: Uuid,
        path: &RepoPath,
        data: &[u8],
        executable: bool,
    ) -> io::Result<ObjectId> {
        let mode = if executable {
            Mode::Executable
        } else {
            Mode::File
        };
        self.choose_merge_files(
            operation,
            &[FileResolution {
                path,
                data,
                mode,
                expected: None,
            }],
        )?
        .into_iter()
        .next()
        .ok_or_else(|| invalid("custom resolution was not recorded"))
    }

    /// Validate all paths before pooling any bytes, and publish every choice
    /// in one transaction. The immutable results themselves are not refs.
    pub(crate) fn choose_merge_files(
        &self,
        operation: Uuid,
        edits: &[FileResolution<'_>],
    ) -> io::Result<Vec<ObjectId>> {
        if edits.is_empty() || edits.len() > MAX_FILE_RESOLUTIONS {
            return Err(invalid(
                "custom resolution needs 1 to 16 distinct conflict paths",
            ));
        }
        let mut paths = BTreeSet::new();
        let mut bytes = 0;
        for edit in edits {
            if !paths.insert(edit.path) || !matches!(edit.mode, Mode::File | Mode::Executable) {
                return Err(invalid("invalid or duplicate custom merge resolution"));
            }
            bytes = usize::checked_add(bytes, edit.data.len())
                .filter(|&size| size <= MAX_RESOLUTION_BYTES)
                .ok_or_else(|| invalid("custom merge resolution exceeds 8 MiB"))?;
        }
        let _lock = self.lock_worktree(true)?;
        let draft = self
            .pending_merge()?
            .filter(|d| d.operation == operation)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no matching merge draft"))?;
        for edit in edits {
            let at = draft
                .conflicts
                .binary_search_by(|row| row.conflict.path.cmp(edit.path))
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "path is not in the specified unresolved merge",
                    )
                })?;
            let entry = &draft.conflicts[at];
            if entry.conflict.kind == ConflictKind::FileType
                || [
                    entry.conflict.base,
                    entry.conflict.ours,
                    entry.conflict.theirs,
                ]
                .into_iter()
                .flatten()
                .any(|(mode, _)| !matches!(mode, Mode::File | Mode::Executable))
            {
                return Err(invalid(
                    "custom resolution is limited to regular-file conflicts",
                ));
            }
            if edit
                .expected
                .is_some_and(|expected| expected != (entry.choice, entry.custom))
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "merge choice changed while planning; no resolution was recorded",
                ));
            }
        }
        let mut blobs = Vec::with_capacity(edits.len());
        for edit in edits {
            blobs.push(self.pool().put_blob(edit.data, edit.data.len() as u64)?);
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::replay::ensure_file_schema(&tx)?;
        if active_branch(&tx)? != draft.branch
            || read_branch(&tx, &draft.branch)? != Some(draft.ours)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the active tip changed since the merge draft",
            ));
        }
        let key = operation.to_string();
        {
            let mut update = tx
                .prepare("UPDATE merge_choices SET choice=NULL WHERE operation=?1 AND path=?2")
                .map_err(sql_error)?;
            let mut insert = tx
                .prepare(
                    "INSERT INTO merge_file_resolutions VALUES(?1,?2,?3)
                 ON CONFLICT(operation,path) DO UPDATE SET node=excluded.node",
                )
                .map_err(sql_error)?;
            for (edit, &blob) in edits.iter().zip(&blobs) {
                if update
                    .execute(params![key, edit.path.as_str()])
                    .map_err(sql_error)?
                    != 1
                {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "merge conflict disappeared",
                    ));
                }
                let node = encode_node(Some((edit.mode, blob))).expect("custom node is present");
                insert
                    .execute(params![key, edit.path.as_str(), &node[..]])
                    .map_err(sql_error)?;
                #[cfg(test)]
                if std::env::var_os("RAVEL_TEST_MERGE_BATCH_CUT").is_some() {
                    std::process::exit(91);
                }
            }
        }
        tx.commit().map_err(sql_error)?;
        Ok(blobs)
    }

    pub fn abort_merge_draft(&self, operation: Uuid) -> io::Result<bool> {
        let _lock = self.lock_worktree(true)?;
        let db = database(&self.info().root.join(".ravel"), false)?;
        Ok(schema(&db)? >= 9
            && db
                .execute(
                    "DELETE FROM merge_draft WHERE operation=?1",
                    [operation.to_string()],
                )
                .map_err(sql_error)?
                == 1)
    }
}

fn encode_node(node: Option<(Mode, ObjectId)>) -> Option<[u8; 33]> {
    node.map(|(mode, id)| {
        let mut encoded = [0; 33];
        encoded[0] = mode as u8;
        encoded[1..].copy_from_slice(&id.0);
        encoded
    })
}

/// Ambiguous-base conflicts keep the column value an older reader already
/// understands for a path with no base (both added, or delete/modify); the
/// separate marker table restores their exact kind for this reader.
fn stored_kind(conflict: &Conflict) -> u8 {
    match conflict.kind {
        ConflictKind::AmbiguousBase if conflict.ours.is_some() && conflict.theirs.is_some() => {
            ConflictKind::BothAdded as u8
        }
        ConflictKind::AmbiguousBase => ConflictKind::DeleteModify as u8,
        kind => kind as u8,
    }
}

fn record_ambiguous_bases(
    tx: &rusqlite::Transaction<'_>,
    operation: Uuid,
    conflicts: &[Conflict],
) -> io::Result<()> {
    let marked: Vec<_> = conflicts
        .iter()
        .filter(|c| c.kind == ConflictKind::AmbiguousBase)
        .collect();
    if marked.is_empty() {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS merge_ambiguous_bases(
            operation TEXT NOT NULL,
            path TEXT NOT NULL,
            PRIMARY KEY(operation,path),
            FOREIGN KEY(operation,path) REFERENCES merge_choices(operation,path) ON DELETE CASCADE
         ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    let mut insert = tx
        .prepare("INSERT INTO merge_ambiguous_bases VALUES(?1,?2)")
        .map_err(sql_error)?;
    for c in marked {
        if c.base.is_some() {
            return Err(invalid(
                "an ambiguous merge base cannot name a base version",
            ));
        }
        insert
            .execute(params![operation.to_string(), c.path.as_str()])
            .map_err(sql_error)?;
    }
    Ok(())
}

fn ambiguous_bases(tx: &rusqlite::Connection, operation: &str) -> io::Result<BTreeSet<String>> {
    let present: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='merge_ambiguous_bases')",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if !present {
        return Ok(BTreeSet::new());
    }
    let mut query = tx
        .prepare("SELECT path FROM merge_ambiguous_bases WHERE operation=?1")
        .map_err(sql_error)?;
    let rows = query
        .query_map([operation], |row| row.get::<_, String>(0))
        .map_err(sql_error)?;
    rows.collect::<Result<_, _>>().map_err(sql_error)
}

fn decode_node(raw: Option<Vec<u8>>) -> io::Result<Option<(Mode, ObjectId)>> {
    raw.map(|bytes| {
        let (&mode, id) = bytes
            .split_first()
            .ok_or_else(|| invalid("invalid merge file mode"))?;
        let mode = Mode::try_from(mode).map_err(io::Error::other)?;
        if mode == Mode::Directory {
            return Err(invalid("unexpected directory in merge choice"));
        }
        Ok((mode, decode_id(id.to_vec())?))
    })
    .transpose()
}

fn decode_id(raw: Vec<u8>) -> io::Result<ObjectId> {
    raw.try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid commit or blob identity in merge draft"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(all(test, any(unix, windows)))]
mod batch_tests {
    use super::*;
    use crate::{
        format::{Commit, Identity, MetadataObject, TreeEntry},
        merge::StartedMerge,
        object::blob_id,
        selector::Revision,
    };
    use std::{fs, path::Path, process::Command};

    fn fixture(root: &Path) -> (Repository, ObjectId, Uuid) {
        let repo = Repository::initialize(root).unwrap();
        let who = Identity {
            name: b"Merge batch".to_vec(),
            email: b"merge-batch@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let make = |bytes: &[u8], parent| {
            let blob = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
            let entries = ["a.json", "b.json"]
                .into_iter()
                .map(|name| TreeEntry {
                    name: name.as_bytes().to_vec(),
                    mode: Mode::File,
                    child: blob,
                })
                .collect();
            let root = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(entries))
                .unwrap();
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents: Option::into_iter(parent).collect(),
                    author: who.clone(),
                    committer: who.clone(),
                    message: b"exact fixture".to_vec(),
                }))
                .unwrap()
        };
        let base = make(br#"{"a":0,"b":0}"#, None);
        let ours = make(br#"{"a":1,"b":0}"#, Some(base));
        let theirs = make(br#"{"a":0,"b":2}"#, Some(base));
        let main = "main".parse().unwrap();
        repo.compare_and_set_branch(&main, None, ours).unwrap();
        fs::write(root.join("a.json"), br#"{"a":1,"b":0}"#).unwrap();
        fs::write(root.join("b.json"), br#"{"a":1,"b":0}"#).unwrap();
        let StartedMerge::Conflicted(draft) =
            repo.start_merge(&Revision::Commit(theirs), None).unwrap()
        else {
            panic!("expected exact conflict draft");
        };
        assert_eq!(draft.conflicts.len(), 2);
        (repo, ours, draft.operation)
    }

    #[test]
    fn json_batch_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_MERGE_BATCH_ROOT") else {
            return;
        };
        let repo = Repository::open(Path::new(&root)).unwrap();
        repo.choose_json_merge_paths(&["b.json".parse().unwrap(), "a.json".parse().unwrap()])
            .unwrap();
        panic!("JSON batch did not reach its atomic transaction boundary");
    }

    #[test]
    fn process_exit_inside_json_batch_never_leaves_one_visible_resolution() {
        let root = tempfile::tempdir().unwrap();
        let (repo, ours, operation) = fixture(root.path());
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "merge_state::batch_tests::json_batch_cut_child"])
            .env("RAVEL_TEST_MERGE_BATCH_ROOT", root.path())
            .env("RAVEL_TEST_MERGE_BATCH_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(91), "{child:?}");
        let fresh = Repository::open(root.path()).unwrap();
        let pending = fresh.pending_merge().unwrap().unwrap();
        assert_eq!(pending.operation, operation);
        assert!(
            pending
                .conflicts
                .iter()
                .all(|r| r.choice.is_none() && r.custom.is_none())
        );
        assert_eq!(
            repo.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(ours)
        );
        assert_eq!(
            fs::read(root.path().join("a.json")).unwrap(),
            br#"{"a":1,"b":0}"#
        );
        fresh
            .choose_json_merge_paths(&["a.json".parse().unwrap(), "b.json".parse().unwrap()])
            .unwrap();
        assert!(
            fresh
                .pending_merge()
                .unwrap()
                .unwrap()
                .conflicts
                .iter()
                .all(|r| r.custom.is_some())
        );
        fresh.verify(true).unwrap();
    }

    #[test]
    fn a_newer_review_choice_refuses_stale_batch_before_storing_new_content() {
        let root = tempfile::tempdir().unwrap();
        let (repo, _, operation) = fixture(root.path());
        let first = "a.json".parse().unwrap();
        let second = "b.json".parse().unwrap();
        repo.choose_merge_resolution(operation, &second, Choice::Ours)
            .unwrap();
        let new = b"previously absent custom value";
        let edits = [
            FileResolution {
                path: &first,
                data: new,
                mode: Mode::File,
                expected: Some((None, None)),
            },
            FileResolution {
                path: &second,
                data: new,
                mode: Mode::File,
                expected: Some((None, None)),
            },
        ];
        assert_eq!(
            repo.choose_merge_files(operation, &edits)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let draft = repo.pending_merge().unwrap().unwrap();
        assert!(draft.conflicts[0].custom.is_none());
        assert_eq!(draft.conflicts[1].choice, Some(Choice::Ours));
        assert!(repo.pool().verify_blob(blob_id(new)).is_err());
    }
}
