//! Verified immutable task outputs, with provenance kept separate from content.
use crate::{format::Mode, object::ObjectId, path::RepoPath, pool::LoosePool, run_store::RunStore};
#[cfg(unix)]
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};
use uuid::Uuid;

const MAX_ARTIFACT_BYTES: u64 = 512 << 20;
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEntry {
    pub path: String,
    pub bytes: u64,
    pub mode: u8,
    pub blob: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub id: String,
    pub entries: Vec<ArtifactEntry>,
}
impl RunStore {
    #[cfg(unix)]
    pub(crate) fn capture_outputs(
        &self,
        run: Uuid,
        task: &crate::pipeline::Task,
        source: &Path,
    ) -> io::Result<Option<Artifact>> {
        if task.outputs.is_empty() {
            return Ok(None);
        }
        let root = Dir::open_ambient_dir(source, ambient_authority())?;
        let base = match &task.directory {
            Some(path) => crate::restore::open_parent(root, path)?,
            None => root,
        };
        let pool_path = self.root().join("artifact-pool");
        match fs::create_dir(&pool_path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        if !fs::symlink_metadata(&pool_path)?.is_dir() {
            return Err(invalid("artifact pool is not an ordinary directory"));
        }
        let pool = LoosePool::open(&pool_path)?;
        let mut entries = Vec::new();
        let mut total = 0u64;
        for path in &task.outputs {
            let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
            let at = if parent.is_empty() {
                base.try_clone()?
            } else {
                crate::restore::open_parent(base.try_clone()?, parent)?
            };
            if !at.symlink_metadata(leaf)?.is_file() {
                return Err(invalid("artifact output must be an ordinary file"));
            }
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            let mut f = at.open_with(leaf, &options)?.into_std();
            let before = f.metadata()?;
            if !before.is_file() {
                return Err(invalid("artifact output is not a file"));
            }
            total = total
                .checked_add(before.len())
                .ok_or_else(|| invalid("artifact byte count overflow"))?;
            if total > MAX_ARTIFACT_BYTES {
                return Err(invalid("artifact outputs exceed their total byte budget"));
            }
            let observed = same_file::Handle::from_file(f.try_clone()?)?;
            let blob = pool.put_blob(&mut f, before.len())?;
            let after = f.metadata()?;
            let current = at.open_with(leaf, &options)?.into_std();
            if same_file::Handle::from_file(current)? != observed
                || before.len() != after.len()
                || before.modified()? != after.modified()?
                || crate::index::mode(&before) != crate::index::mode(&after)
            {
                return Err(invalid("artifact output changed during capture"));
            }
            entries.push(ArtifactEntry {
                path: path.clone(),
                bytes: before.len(),
                mode: crate::index::mode(&after) as u8,
                blob: blob.to_string(),
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let id = identity(&entries)?;
        let artifact = Artifact {
            id: id.to_string(),
            entries,
        };
        let encoded = serde_json::to_string(&artifact).map_err(io::Error::other)?;
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(crate::repository::sql_error)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS artifacts(id BLOB PRIMARY KEY CHECK(length(id)=32),manifest TEXT NOT NULL) WITHOUT ROWID, STRICT;
             CREATE TABLE IF NOT EXISTS artifact_provenance(run TEXT NOT NULL REFERENCES runs(id),
              task TEXT NOT NULL,attempt INTEGER NOT NULL,artifact BLOB NOT NULL REFERENCES artifacts(id),
              PRIMARY KEY(run,task,attempt), FOREIGN KEY(run,task,attempt) REFERENCES attempts(run,task,attempt)) WITHOUT ROWID, STRICT;"
        ).map_err(crate::repository::sql_error)?;
        tx.execute(
            "INSERT INTO artifacts VALUES(?1,?2) ON CONFLICT DO NOTHING",
            params![&id.0[..], encoded],
        )
        .map_err(crate::repository::sql_error)?;
        let existing: String = tx
            .query_row(
                "SELECT manifest FROM artifacts WHERE id=?1",
                [&id.0[..]],
                |r| r.get(0),
            )
            .map_err(crate::repository::sql_error)?;
        if existing != encoded {
            return Err(invalid(
                "stored artifact manifest does not match its identity",
            ));
        }
        tx.execute(
            "INSERT INTO artifact_provenance VALUES(?1,?2,1,?3)",
            params![run.to_string(), task.name, &id.0[..]],
        )
        .map_err(crate::repository::sql_error)?;
        if tx.execute("UPDATE attempts SET state='succeeded',exit_code=0 WHERE run=?1 AND task=?2 AND attempt=1 AND state='running'",
            params![run.to_string(),task.name]).map_err(crate::repository::sql_error)?!=1{
            return Err(invalid("attempt changed before artifact publication"));
        }
        tx.commit().map_err(crate::repository::sql_error)?;
        Ok(Some(artifact))
    }

    pub fn run_artifacts(&self, run: Uuid) -> io::Result<Vec<(String, Artifact)>> {
        let c = self.connection()?;
        if !schema(&c)? {
            return Ok(Vec::new());
        }
        let mut q=c.prepare("SELECT p.task,a.manifest FROM artifact_provenance p JOIN artifacts a ON p.artifact=a.id
            WHERE p.run=?1 ORDER BY p.task,p.attempt").map_err(crate::repository::sql_error)?;
        let rows = q
            .query_map([run.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(crate::repository::sql_error)?;
        rows.map(|row| {
            let (task, text) = row.map_err(crate::repository::sql_error)?;
            Ok((task, decode(&text)?))
        })
        .collect()
    }
    pub fn artifact(&self, id: ObjectId) -> io::Result<Artifact> {
        let c = self.connection()?;
        if !schema(&c)? {
            return Err(missing());
        }
        let text: String = c
            .query_row(
                "SELECT manifest FROM artifacts WHERE id=?1",
                [&id.0[..]],
                |r| r.get(0),
            )
            .optional()
            .map_err(crate::repository::sql_error)?
            .ok_or_else(missing)?;
        let value = decode(&text)?;
        if value.id != id.to_string() {
            return Err(invalid("artifact record key does not match manifest"));
        }
        Ok(value)
    }
    pub fn verify_artifact(&self, id: ObjectId) -> io::Result<Artifact> {
        let artifact = self.artifact(id)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        verify_payloads(&pool, &artifact)?;
        Ok(artifact)
    }
    pub fn materialize_artifact(&self, id: ObjectId, into: &Path) -> io::Result<Artifact> {
        use std::io::Write;
        let value = self.artifact(id)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        verify_payloads(&pool, &value)?;
        if !cfg!(unix)
            && value
                .entries
                .iter()
                .any(|item| item.mode == Mode::Executable as u8)
        {
            return Err(invalid(
                "cannot preserve executable artifact on this platform",
            ));
        }
        fs::create_dir(into)?;
        let cap = Dir::open_ambient_dir(into, ambient_authority())?;
        let marker = ".ravel";
        let mut flag = cap.open_with(marker, OpenOptions::new().write(true).create_new(true))?;
        flag.write_all(b"Ravel artifact materialization incomplete.\n")?;
        flag.into_std().sync_all()?;
        for item in &value.entries {
            let (parent, leaf) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
            let mut out = cap.try_clone()?;
            for part in parent.split('/').filter(|p| !p.is_empty()) {
                match out.create_dir(part) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e),
                }
                out = crate::restore::open_directory(out, part)?;
            }
            let private = format!(".ravel-artifact-{}", Uuid::new_v4());
            let mut file = out
                .open_with(&private, OpenOptions::new().write(true).create_new(true))?
                .into_std();
            let result = (|| {
                pool.copy_blob(item.blob.parse().map_err(io::Error::other)?, &mut file)?;
                crate::restore::apply_mode(
                    &file,
                    Mode::try_from(item.mode).map_err(io::Error::other)?,
                )?;
                file.sync_all()?;
                drop(file);
                out.hard_link(&private, &out, leaf)
            })();
            let cleaned = out.remove_file(private);
            result.and(cleaned)?;
            #[cfg(unix)]
            out.open(".")?.into_std().sync_all()?;
        }
        cap.remove_file(marker)?;
        #[cfg(unix)]
        cap.open(".")?.into_std().sync_all()?;
        Ok(value)
    }
}
fn verify_payloads(pool: &LoosePool, artifact: &Artifact) -> io::Result<()> {
    for item in &artifact.entries {
        let id = item.blob.parse().map_err(io::Error::other)?;
        if pool.blob_length(id)? != item.bytes {
            return Err(invalid("artifact payload length mismatch"));
        }
        pool.verify_blob(id)?;
    }
    Ok(())
}

fn schema(c: &rusqlite::Connection) -> io::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='artifacts' AND type='table')",
        [],
        |r| r.get(0),
    )
    .map_err(crate::repository::sql_error)
}
fn decode(text: &str) -> io::Result<Artifact> {
    if text.len() > 1 << 20 {
        return Err(invalid("artifact manifest exceeds byte budget"));
    }
    let v: Artifact = serde_json::from_str(text).map_err(io::Error::other)?;
    if v.id != identity(&v.entries)?.to_string() {
        return Err(invalid("artifact content identity mismatch"));
    }
    Ok(v)
}
fn identity(entries: &[ArtifactEntry]) -> io::Result<ObjectId> {
    if entries.is_empty() || entries.len() > 128 {
        return Err(invalid("artifact entry count invalid"));
    }
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0ARTIFACT\0\x01");
    h.update(&(entries.len() as u32).to_le_bytes());
    let mut last = "";
    let mut total = 0u64;
    let folded: std::collections::BTreeSet<_> = entries
        .iter()
        .map(|e| crate::path::portable_spelling(&e.path))
        .collect();
    if folded.len() != entries.len() {
        return Err(invalid("aliased artifact path"));
    }
    for entry in entries {
        entry.path.parse::<RepoPath>().map_err(io::Error::other)?;
        let key = crate::path::portable_spelling(&entry.path);
        if key
            .match_indices('/')
            .any(|(cut, _)| folded.contains(&key[..cut]))
        {
            return Err(invalid("artifact file/directory conflict"));
        }
        if entry.path.as_str() <= last || !matches!(entry.mode, 1 | 2) {
            return Err(invalid("artifact paths or modes are noncanonical"));
        }
        last = &entry.path;
        total = total
            .checked_add(entry.bytes)
            .ok_or_else(|| invalid("artifact byte count overflow"))?;
        if total > MAX_ARTIFACT_BYTES {
            return Err(invalid("artifact payload budget exceeded"));
        }
        let blob: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
        h.update(&(entry.path.len() as u32).to_le_bytes());
        h.update(entry.path.as_bytes());
        h.update(&[entry.mode]);
        h.update(&entry.bytes.to_le_bytes());
        h.update(&blob.0);
    }
    Ok(ObjectId(*h.finalize().as_bytes()))
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "artifact does not exist")
}
