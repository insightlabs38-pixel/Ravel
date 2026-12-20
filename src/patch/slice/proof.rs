//! A sequential witness for exactly the Commit and Trees needed by a path scope.
//! Record order and identities come from the pinned Commit, never from the file.
use super::*;
use crate::format::payload_id;
use std::io::{BufReader, BufWriter, Read, Write};

const FILE: &str = "base-metadata.rvs";
const MAGIC: &[u8; 8] = b"RAVSLC1\0";
const OBJECT_BYTES: u64 = 64 << 20;
const TOTAL_BYTES: u64 = 256 << 20;
const MAX_VISITS: usize = 1_000_000;
const MAX_PENDING_PATH_BYTES: usize = 64 << 20;

pub(super) fn write(
    repo: &Repository,
    base: ObjectId,
    scope: &PathScope,
    into: &Path,
) -> io::Result<u64> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(into.join(FILE))?;
    let mut output = BufWriter::new(file);
    output.write_all(MAGIC)?;
    let mut bytes = MAGIC.len() as u64;
    walk(base, scope, |id, kind, new| {
        let object = repo.pool().get_metadata(id, kind)?;
        if !new {
            return Ok(object);
        }
        let body = object.canonical().map_err(io::Error::other)?;
        let len = body.len() as u64;
        charge(&mut bytes, len)?;
        output.write_all(&len.to_le_bytes())?;
        output.write_all(&body)?;
        Ok(object)
    })?;
    output.flush()?;
    output.get_ref().sync_all()?;
    Ok(bytes)
}

pub(super) fn read(
    root: &Dir,
    base: ObjectId,
    scope: &PathScope,
    scratch: &Path,
) -> io::Result<Repository> {
    let opts = {
        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        opts
    };
    let meta = root.symlink_metadata(FILE)?;
    if !meta.is_file() || meta.len() > TOTAL_BYTES {
        return invalid("portable slice metadata is not an admitted ordinary file");
    }
    let file = root.open_with(FILE, &opts)?;
    if !file.metadata()?.is_file() {
        return invalid("portable slice metadata is not an ordinary file");
    }
    let mut input = BufReader::new(file);
    let mut word = [0; 8];
    input.read_exact(&mut word)?;
    if &word != MAGIC {
        return invalid("unrecognized portable slice metadata");
    }
    let repo = Repository::initialize(scratch)?;
    let mut bytes = MAGIC.len() as u64;
    walk(base, scope, |id, kind, new| {
        if !new {
            return repo.pool().get_metadata(id, kind);
        }
        input.read_exact(&mut word)?;
        let len = u64::from_le_bytes(word);
        charge(&mut bytes, len)?;
        if bytes > meta.len() {
            return invalid("portable slice metadata ends before the declared record");
        }
        let mut body = vec![0; len as usize];
        input.read_exact(&mut body)?;
        if payload_id(kind, &body) != id {
            return invalid("portable slice metadata differs from the pinned base");
        }
        let object = MetadataObject::decode(kind, &body).map_err(io::Error::other)?;
        if repo.pool().put_metadata(&object)? != id {
            return invalid("portable slice metadata is not canonical");
        }
        Ok(object)
    })?;
    if bytes != meta.len() || input.read(&mut word[..1])? != 0 {
        return invalid("portable slice metadata contains unrequested bytes");
    }
    Ok(repo)
}

fn charge(bytes: &mut u64, record: u64) -> io::Result<()> {
    if record > OBJECT_BYTES || *bytes + 8 + record > TOTAL_BYTES {
        return invalid("portable slice metadata exceeds its byte budget");
    }
    *bytes += 8 + record;
    Ok(())
}

fn walk(
    base: ObjectId,
    scope: &PathScope,
    mut load: impl FnMut(ObjectId, Kind, bool) -> io::Result<MetadataObject>,
) -> io::Result<()> {
    let MetadataObject::Commit(commit) = load(base, Kind::Commit, true)? else {
        return invalid("portable slice base is not a Commit");
    };
    let mut pending = vec![(String::new(), commit.root, 0)];
    // A Tree can occur under several names; its exact bytes are sent once,
    // but each occurrence can choose different children.
    let mut seen = BTreeSet::new();
    let mut pending_bytes = 0;
    let mut visits = 0;
    while let Some((path, id, depth)) = pending.pop() {
        pending_bytes -= path.len();
        if depth >= 256 || visits >= MAX_VISITS {
            return invalid("portable slice proof exceeds its traversal budget");
        }
        visits += 1;
        let MetadataObject::Tree(entries) = load(id, Kind::Tree, seen.insert(id))? else {
            return invalid("portable slice witness is not a Tree");
        };
        let inside = !path.is_empty() && scope.contains(&path);
        for entry in entries.iter().rev() {
            if entry.mode != Mode::Directory {
                continue;
            }
            let Ok(name) = std::str::from_utf8(&entry.name) else {
                if inside {
                    return invalid("portable slice contains an unsupported directory name");
                }
                continue;
            };
            let child = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}/{name}")
            };
            if inside || scope.contains(&child) || scope.may_contain(&child) {
                pending_bytes += child.len();
                if visits + pending.len() >= MAX_VISITS || pending_bytes > MAX_PENDING_PATH_BYTES {
                    return invalid("portable slice proof exceeds its unresolved directory budget");
                }
                pending.push((child, entry.child, depth + 1));
            }
        }
    }
    Ok(())
}
