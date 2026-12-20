//! Exact temporary payloads for explicitly budgeted standalone previews.
use super::*;
use std::{
    fs::File,
    io::{Seek, SeekFrom},
};

pub struct SpooledStaticSite {
    file: File,
    files: BTreeMap<String, (u64, u64)>,
}

impl SpooledStaticSite {
    pub fn load(store: &RunStore, id: ObjectId, byte_budget: u64) -> io::Result<Self> {
        let artifact = store.artifact(id)?;
        let mut available = byte_budget;
        charge(
            &mut available,
            &artifact,
            "artifact exceeds the requested preview byte budget",
        )?;
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        // Anonymous temporary storage belongs to this preview, not the Run
        // store. No user-owned file can be replaced or exposed by a later open.
        let mut file = tempfile::tempfile()?;
        let mut files = BTreeMap::new();
        let mut sealed = BTreeMap::<ObjectId, (u64, u64)>::new();
        let mut offset = 0u64;
        for entry in artifact.entries {
            let id = entry.blob.parse().map_err(io::Error::other)?;
            let part = match sealed.entry(id) {
                std::collections::btree_map::Entry::Occupied(row) => {
                    let part = *row.get();
                    if part.1 != entry.bytes {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "reused preview Blob length differs from its manifest",
                        ));
                    }
                    part
                }
                std::collections::btree_map::Entry::Vacant(row) => {
                    pool.copy_blob_sized(id, entry.bytes, &mut file)?;
                    let part = (offset, entry.bytes);
                    offset = offset
                        .checked_add(entry.bytes)
                        .ok_or_else(|| io::Error::other("preview spool offset overflow"))?;
                    row.insert(part);
                    part
                }
            };
            files.insert(entry.path, part);
        }
        if file.metadata()?.len() != offset {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "verified preview spool length differs",
            ));
        }
        Ok(Self { file, files })
    }

    pub fn serve(&mut self, listener: TcpListener, limit: Option<usize>) -> io::Result<()> {
        serve_connections(listener, limit, |stream| self.respond(stream))
    }

    fn respond(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        let mut header = [0; MAX_REQUEST];
        let Some((url, head)) = read_request(stream, &mut header)? else {
            return Ok(());
        };
        let Some((offset, length, content)) = request_path(url).and_then(|path| {
            self.files
                .get(&path)
                .map(|&(offset, length)| (offset, length, mime(&path)))
        }) else {
            return reply(stream, 404, "Not Found", "text/plain", b"not found\n", head);
        };
        if !head {
            self.file.seek(SeekFrom::Start(offset))?;
        }
        reply_header(stream, 200, "OK", content, length)?;
        if !head && io::copy(&mut (&mut self.file).take(length), stream)? != length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "verified preview spool ended early",
            ));
        }
        stream.flush()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::artifacts::{ArtifactEntry, identity};
    use std::fs;

    #[test]
    fn large_preview_uses_one_verified_spool_even_with_duplicate_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let donor = tmp.path().join("donor");
        let metadata = tmp.path().join("meta");
        fs::create_dir(&donor).unwrap();
        fs::create_dir(&metadata).unwrap();
        let pool = LoosePool::open(&donor).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let size = MAX_SITE / 2 + 43;
        let id = pool.put_blob(io::repeat(0x42).take(size), size).unwrap();
        let entries = ["large.bin", "same.bin"]
            .into_iter()
            .map(|name| ArtifactEntry {
                path: name.into(),
                bytes: size,
                mode: 1,
                blob: id.to_string(),
            })
            .collect::<Vec<_>>();
        let artifact = identity(&entries).unwrap();
        store
            .import_cache_artifact_from_pool(
                &pool,
                &Artifact {
                    id: artifact.to_string(),
                    entries,
                },
            )
            .unwrap();
        assert!(StaticSite::load(&store, artifact).is_err());
        assert!(SpooledStaticSite::load(&store, artifact, 2 * size - 1).is_err());
        let mut preview = SpooledStaticSite::load(&store, artifact, 2 * size).unwrap();
        assert_eq!(preview.file.metadata().unwrap().len(), size);
        assert_eq!(preview.files["large.bin"], preview.files["same.bin"]);
        // A new load verifies the body itself; the existing private spool
        // contains the already checked independent bytes.
        let hex = id.to_string();
        let original = store
            .root()
            .join("artifact-pool")
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        let mut file = fs::OpenOptions::new().write(true).open(original).unwrap();
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[0x43]).unwrap();
        assert!(SpooledStaticSite::load(&store, artifact, 2 * size).is_err());
        let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
        let bound = listener.local_addr().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| preview.serve(listener, Some(3)).unwrap());
            let open = |method, path| {
                let mut client = TcpStream::connect(bound).unwrap();
                write!(client, "{method} {path} HTTP/1.1\r\nHost: {bound}\r\n\r\n").unwrap();
                let mut input = io::BufReader::new(client);
                let mut line = String::new();
                let mut header = String::new();
                loop {
                    line.clear();
                    assert!(io::BufRead::read_line(&mut input, &mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    header.push_str(&line);
                }
                assert!(header.starts_with("HTTP/1.1 200"));
                assert!(header.contains(&format!("Content-Length: {size}\r\n")));
                input
            };
            let mut head = open("HEAD", "/same.bin");
            assert_eq!(head.read(&mut [0]).unwrap(), 0);
            for path in ["/large.bin", "/same.bin"] {
                let mut get = open("GET", path);
                let mut remaining = size;
                let mut buffer = [0; 64 << 10];
                while remaining > 0 {
                    let n = remaining.min(buffer.len() as u64) as usize;
                    get.read_exact(&mut buffer[..n]).unwrap();
                    assert!(buffer[..n].iter().all(|&byte| byte == 0x42));
                    remaining -= n as u64;
                }
                assert_eq!(get.read(&mut [0]).unwrap(), 0);
            }
            worker.join().unwrap();
        });
    }
}
