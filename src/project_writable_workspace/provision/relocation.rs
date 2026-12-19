//! Same-volume relocation of already verified independent checkout roots.
use super::*;

#[derive(Debug, Eq, PartialEq)]
struct Move {
    origin: PathBuf,
    destination: PathBuf,
    ready: ReadyMembers,
}

impl Project {
    /// Move a registered writable workspace as a whole, preserving its exact ownership.
    pub fn move_writable_workspace(
        &self,
        name: &str,
        into: &Path,
    ) -> io::Result<WritableWorkspace> {
        self.move_workspace_with(name, into, |_| {})
    }

    pub(in crate::project_writable_workspace) fn move_workspace_with(
        &self,
        name: &str,
        into: &Path,
        mut cut: impl FnMut(&str),
    ) -> io::Result<WritableWorkspace> {
        let requested = translate_destination(into)?;
        if requested.starts_with(&self.info().root) {
            return Err(invalid(
                "workspace destination must not be inside its owning Project",
            ));
        }
        let view = self.workspace(Some(name))?;
        let _owner = owner_lock(self, view.id)?;
        let mut c = self.connection()?;
        let view_now = crate::project_workspace::read_view(&c, Some(name))?;
        let original = registered_root(&c, view.id)?
            .ok_or_else(|| invalid("workspace has no independent writable checkout to move"))?;
        if view_now.id != view.id || view_now.snapshot != view.snapshot {
            return Err(conflict("workspace registration changed before moving"));
        }
        let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(view.snapshot))?;
        let scope = workspace_selection(&c, view.id)?;
        let claim = claim_for(self, view.id, &view.name, &snapshot, scope.as_ref())?;
        let movement = if let Some(existing) = read_move(&c, view.id)? {
            if existing.destination != requested || existing.origin != original {
                return Err(conflict(
                    "retry the exact reserved workspace destination or cancel the pending move",
                ));
            }
            existing
        } else {
            let ready = inspect_root(&original, &claim)?;
            verify_members(&original, &claim, &ready)?;
            if requested == original {
                return Ok(receipt(&claim, original));
            }
            if requested.starts_with(&original) {
                return Err(invalid("workspace cannot be moved inside its own root"));
            }
            require_absent(&requested)?;
            check_volume(&original, &requested)?;
            let movement = Move {
                origin: original.clone(),
                destination: requested,
                ready,
            };
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            let current = crate::project_workspace::read_view(&tx, Some(name))?;
            if current.id != view.id
                || current.snapshot != view.snapshot
                || registered_root(&tx, view.id)?.as_deref() != Some(&original)
                || workspace_selection(&tx, view.id)? != scope
            {
                return Err(conflict(
                    "workspace registration changed before move reservation",
                ));
            }
            if bindings(&tx)?
                .values()
                .any(|(_, owner)| movement.destination.starts_with(owner))
            {
                return Err(invalid(
                    "workspace destination must not be inside a bound source repository",
                ));
            }
            let dest = text_path(&movement.destination)?;
            if containing_root(
                &tx,
                "SELECT root FROM project_workspace_provisions UNION ALL SELECT root FROM project_workspace_roots LIMIT 1025",
                dest,
            )? || target_reserved(&tx, dest)?
            {
                return Err(conflict("workspace destination is already reserved"));
            }
            ensure_move_schema(&tx)?;
            tx.execute(
                "INSERT INTO project_workspace_moves(id,origin,destination,ready) VALUES(?1,?2,?3,?4)",
                params![view.id.to_string(), text_path(&movement.origin)?,dest,
                    serde_json::to_string(&movement.ready).map_err(io::Error::other)?],
            ).map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
            movement
        };
        cut("before-root");
        if path_exists(&movement.origin)? {
            require_absent(&movement.destination)?;
            check_volume(&movement.origin, &movement.destination)?;
            verify_members(&movement.origin, &claim, &movement.ready)?;
            crate::io::move_directory_new(&movement.origin, &movement.destination)?;
        }
        verify_members(&movement.destination, &claim, &movement.ready)?;
        flush(parent(&movement.origin)?)?;
        if parent(&movement.origin)? != parent(&movement.destination)? {
            flush(parent(&movement.destination)?)?;
        }
        cut("after-root");
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = crate::project_workspace::read_view(&tx, Some(name))?;
        if read_move(&tx, view.id)?.as_ref() != Some(&movement)
            || current.id != view.id
            || current.snapshot != view.snapshot
        {
            return Err(conflict("workspace move changed before registration"));
        }
        if tx
            .execute(
                "UPDATE project_workspace_roots SET root=?1 WHERE id=?2 AND root=?3",
                params![
                    text_path(&movement.destination)?,
                    view.id.to_string(),
                    text_path(&movement.origin)?
                ],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(conflict(
                "workspace source changed before registering its relocation",
            ));
        }
        tx.execute(
            "DELETE FROM project_workspace_moves WHERE id=?1",
            [view.id.to_string()],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(receipt(&claim, movement.destination))
    }

    /// Release only a move reservation whose exact original checkout is still present.
    pub fn cancel_writable_workspace_move(&self, name: &str) -> io::Result<()> {
        let view = self.workspace(Some(name))?;
        let _owner = owner_lock(self, view.id)?;
        let mut c = self.connection()?;
        let moved =
            read_move(&c, view.id)?.ok_or_else(|| conflict("workspace has no pending move"))?;
        if !path_exists(&moved.origin)? {
            return Err(conflict(
                "workspace may already be relocated; finish the move instead",
            ));
        }
        let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(view.snapshot))?;
        let scope = workspace_selection(&c, view.id)?;
        let claim = claim_for(self, view.id, &view.name, &snapshot, scope.as_ref())?;
        verify_members(&moved.origin, &claim, &moved.ready)?;
        if inspect_root(&moved.destination, &claim).is_ok() {
            return Err(conflict(
                "both workspace locations appear owned; resolve the duplicate first",
            ));
        }
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if read_move(&tx, view.id)?.as_ref() != Some(&moved)
            || registered_root(&tx, view.id)?.as_deref() != Some(&moved.origin)
        {
            return Err(conflict("workspace move changed before cancellation"));
        }
        tx.execute(
            "DELETE FROM project_workspace_moves WHERE id=?1",
            [view.id.to_string()],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }
}

fn verify_members(root: &Path, claim: &WorkspaceClaim, ready: &ReadyMembers) -> io::Result<()> {
    let current = inspect_root(root, claim)?;
    if &current != ready {
        return Err(invalid(
            "writable workspace physical ownership changed during relocation",
        ));
    }
    let members = WritableBindings {
        root: root.to_owned(),
        claim: claim.clone(),
        ready: current,
    };
    for (name, id) in &claim.members {
        members.repository(name, *id)?;
    }
    Ok(())
}

fn text_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("workspace root must be UTF-8"))
}
fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| invalid("workspace move has no containing directory"))
}
fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
fn require_absent(path: &Path) -> io::Result<()> {
    if path_exists(path)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "workspace move destination is occupied",
        ));
    }
    Ok(())
}
fn check_volume(origin: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(origin)?.dev() != fs::metadata(parent(dest)?)?.dev() {
            return Err(invalid("workspace move requires the same filesystem"));
        }
    }
    #[cfg(not(unix))]
    let _ = (origin, dest);
    Ok(())
}

pub(super) fn target_reserved(db: &Connection, destination: &str) -> io::Result<bool> {
    if !table_exists(db, "project_workspace_moves")? {
        return Ok(false);
    }
    containing_root(
        db,
        "SELECT destination FROM project_workspace_moves LIMIT 1025",
        destination,
    )
}

fn containing_root(db: &Connection, statement: &str, destination: &str) -> io::Result<bool> {
    let mut q = db.prepare(statement).map_err(sql_error)?;
    let mut rows = q.query([]).map_err(sql_error)?;
    let path = Path::new(destination);
    let mut count = 0;
    while let Some(r) = rows.next().map_err(sql_error)? {
        count += 1;
        if count > 1024 {
            return Err(invalid("workspace destination audit exceeds its bound"));
        }
        let root: String = r.get(0).map_err(sql_error)?;
        if !Path::new(&root).is_absolute() {
            return Err(invalid("workspace registry root is not absolute"));
        }
        if path.starts_with(root) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ensure_move_schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_workspace_moves(
            id TEXT PRIMARY KEY REFERENCES project_workspace_roots(id),
            origin TEXT NOT NULL, destination TEXT NOT NULL UNIQUE CHECK(destination<>origin),
            ready TEXT NOT NULL CHECK(length(CAST(ready AS BLOB))<=1048576)
        ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)
}
fn read_move(db: &Connection, id: Uuid) -> io::Result<Option<Move>> {
    if !table_exists(db, "project_workspace_moves")? {
        return Ok(None);
    }
    let result: Option<(String, String, String)> = db
        .query_row(
            "SELECT origin,destination,ready FROM project_workspace_moves WHERE id=?1",
            [id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sql_error)?;
    result
        .map(|(origin, destination, text)| {
            let origin = PathBuf::from(origin);
            let destination = PathBuf::from(destination);
            if !origin.is_absolute() || !destination.is_absolute() || origin == destination {
                return Err(invalid(
                    "stored workspace move does not identify two exact absolute roots",
                ));
            }
            let ready: ReadyMembers = serde_json::from_str(&text).map_err(io::Error::other)?;
            if serde_json::to_string(&ready).map_err(io::Error::other)? != text {
                return Err(invalid(
                    "stored workspace move ready receipt is not canonical",
                ));
            }
            Ok(Move {
                origin,
                destination,
                ready,
            })
        })
        .transpose()
}
