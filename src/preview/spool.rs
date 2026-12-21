//! Exact temporary payloads for explicitly budgeted standalone previews.
use super::*;
use std::{
    fs::File,
    io::{Seek, SeekFrom},
};

type SpoolPaths = BTreeMap<String, (u64, u64, ObjectId)>;

pub struct SpooledStaticSite {
    file: File,
    files: SpoolPaths,
    mounted: bool,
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
        Self::seal(
            store,
            false,
            artifact
                .entries
                .iter()
                .map(|entry| (entry.path.clone(), entry)),
        )
    }

    pub(crate) fn preflight_deployment(
        store: &RunStore,
        id: ObjectId,
        mut byte_budget: u64,
    ) -> io::Result<()> {
        let artifact = store.artifact(id)?;
        if !artifact
            .entries
            .iter()
            .any(|entry| entry.path == "index.html")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "deployment artifact must include index.html",
            ));
        }
        charge(
            &mut byte_budget,
            &artifact,
            "deployment artifact exceeds its configured spool budget",
        )?;
        Self::write_verified(
            store,
            artifact
                .entries
                .iter()
                .map(|entry| (entry.path.clone(), entry)),
            &mut io::sink(),
        )?;
        Ok(())
    }

    /// Mount multiple checked artifact trees without keeping their bodies in
    /// process memory. Each route pays its logical budget even when data repeats.
    pub fn compose(
        store: &RunStore,
        routes: impl IntoIterator<Item = (String, ObjectId)>,
        byte_budget: u64,
    ) -> io::Result<Self> {
        Self::compose_with(store, routes, byte_budget, true)
    }

    pub(crate) fn compose_rollout(
        store: &RunStore,
        routes: impl IntoIterator<Item = (String, ObjectId)>,
        byte_budget: u64,
    ) -> io::Result<Self> {
        Self::compose_with(store, routes, byte_budget, false)
    }

    pub(crate) fn preflight_rollout(
        store: &RunStore,
        routes: impl IntoIterator<Item = (String, ObjectId)>,
        byte_budget: u64,
    ) -> io::Result<()> {
        let plan = prepare_static_mounts(
            store,
            routes,
            byte_budget,
            "combined static rollout exceeds the configured disk budget",
        )?;
        Self::write_verified(store, mounted_entries(&plan), &mut io::sink())?;
        Ok(())
    }

    fn compose_with(
        store: &RunStore,
        routes: impl IntoIterator<Item = (String, ObjectId)>,
        byte_budget: u64,
        preview_aliases: bool,
    ) -> io::Result<Self> {
        let plan = prepare_static_mounts(
            store,
            routes,
            byte_budget,
            "combined static routes exceed the configured disk budget",
        )?;
        Self::seal(store, preview_aliases, mounted_entries(&plan))
    }

    /// Serve only the verified bytes supplied by an independently pinned
    /// archive. Reuse the ordinary aggregate route and request policies.
    pub(crate) fn compose_archived(
        routes: impl IntoIterator<Item = (String, ObjectId)>,
        byte_budget: u64,
        load: impl FnMut(ObjectId) -> io::Result<Artifact>,
        copy: impl FnMut(&str, &crate::artifacts::ArtifactEntry, &mut dyn Write) -> io::Result<()>,
    ) -> io::Result<(Self, u64, u64)> {
        let plan = prepare_static_mounts_with(
            routes,
            byte_budget,
            "archive preview exceeds the selected logical byte budget",
            load,
        )?;
        let site = Self::seal_with(true, mounted_entries(&plan), copy)?;
        let spool_bytes = site.file.metadata()?.len();
        Ok((site, plan.logical_bytes, spool_bytes))
    }

    fn seal<'a>(
        store: &RunStore,
        mounted: bool,
        entries: impl IntoIterator<Item = (String, &'a crate::artifacts::ArtifactEntry)>,
    ) -> io::Result<Self> {
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        Self::seal_with(mounted, entries, |_, entry, output| {
            pool.copy_blob_sized(
                entry.blob.parse().map_err(io::Error::other)?,
                entry.bytes,
                output,
            )
        })
    }

    fn seal_with<'a>(
        mounted: bool,
        entries: impl IntoIterator<Item = (String, &'a crate::artifacts::ArtifactEntry)>,
        copy: impl FnMut(&str, &crate::artifacts::ArtifactEntry, &mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Self> {
        // Anonymous temporary storage belongs to this serving generation,
        // not the Run store. A replaced generation survives in-flight reads.
        let mut file = tempfile::tempfile()?;
        let (files, offset) = Self::write_verified_with(entries, &mut file, copy)?;
        if file.metadata()?.len() != offset {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "verified preview spool length differs",
            ));
        }
        Ok(Self {
            file,
            files,
            mounted,
        })
    }

    fn write_verified<'a>(
        store: &RunStore,
        entries: impl IntoIterator<Item = (String, &'a crate::artifacts::ArtifactEntry)>,
        target: &mut impl Write,
    ) -> io::Result<(SpoolPaths, u64)> {
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        Self::write_verified_with(entries, target, |_, entry, output| {
            pool.copy_blob_sized(
                entry.blob.parse().map_err(io::Error::other)?,
                entry.bytes,
                output,
            )
        })
    }

    fn write_verified_with<'a>(
        entries: impl IntoIterator<Item = (String, &'a crate::artifacts::ArtifactEntry)>,
        target: &mut impl Write,
        mut copy: impl FnMut(&str, &crate::artifacts::ArtifactEntry, &mut dyn Write) -> io::Result<()>,
    ) -> io::Result<(SpoolPaths, u64)> {
        let mut files = BTreeMap::new();
        let mut sealed = BTreeMap::<ObjectId, (u64, u64)>::new();
        let mut offset = 0u64;
        for (path, entry) in entries {
            let _: RepoPath = path.parse().map_err(io::Error::other)?;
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
                    copy(&path, entry, target)?;
                    let part = (offset, entry.bytes);
                    offset = offset
                        .checked_add(entry.bytes)
                        .ok_or_else(|| io::Error::other("preview spool offset overflow"))?;
                    row.insert(part);
                    part
                }
            };
            if files.insert(path, (part.0, part.1, id)).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate spooled preview path",
                ));
            }
        }
        Ok((files, offset))
    }

    pub(crate) fn has_index(&self) -> bool {
        self.files.contains_key("index.html")
    }

    fn asset_path(&self, url: &str) -> Option<String> {
        if self.mounted {
            let route = url.split('?').next()?;
            if route.len() > 1 && route.ends_with('/') {
                return request_path(&format!("{route}index.html"));
            }
        }
        request_path(url)
    }

    pub fn serve(&mut self, listener: TcpListener, limit: Option<usize>) -> io::Result<()> {
        self.serve_with_lease(listener, limit, None)
    }

    pub(crate) fn serve_with_lease(
        &mut self,
        listener: TcpListener,
        limit: Option<usize>,
        duration: Option<std::time::Duration>,
    ) -> io::Result<()> {
        serve_connections(listener, limit, duration, |stream| self.respond(stream))
    }

    pub(crate) fn respond(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        let mut header = [0; MAX_REQUEST];
        let Some(request) = read_request(stream, &mut header)? else {
            return Ok(());
        };
        let Some(((offset, length, id), content)) = self
            .asset_path(request.url)
            .and_then(|path| self.files.get(&path).map(|&part| (part, mime(&path))))
        else {
            return reply(
                stream,
                404,
                "Not Found",
                "text/plain",
                b"not found\n",
                request.head,
            );
        };
        if let Some((start, bytes)) =
            request
                .entity
                .respond(stream, request.head, content, length, id)?
        {
            let offset = offset
                .checked_add(start)
                .ok_or_else(|| io::Error::other("preview range offset overflow"))?;
            if bytes != 0 {
                self.file.seek(SeekFrom::Start(offset))?;
                if io::copy(&mut (&mut self.file).take(bytes), stream)? != bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "verified preview spool ended early",
                    ));
                }
            }
        }
        stream.flush()
    }
}

fn mounted_entries(
    plan: &super::StaticMountPlan,
) -> impl Iterator<Item = (String, &crate::artifacts::ArtifactEntry)> {
    plan.mounts.iter().flat_map(|(mount, id)| {
        plan.manifests[id]
            .0
            .entries
            .iter()
            .map(move |item| (format!("{mount}/{}", item.path), item))
    })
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

#[cfg(all(test, unix))]
mod composed_tests {
    use super::*;
    use crate::artifacts::{ArtifactEntry, identity};

    #[test]
    fn composed_disk_preview_charges_all_routes_but_seals_repeated_payload_once() {
        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir(work.path().join("source")).unwrap();
        let pool = LoosePool::open(&work.path().join("source")).unwrap();
        std::fs::create_dir(work.path().join("runtime")).unwrap();
        let store = RunStore::open(&work.path().join("runtime"), true).unwrap();
        let bytes = (17 << 20) + 43;
        let common = pool.put_blob(io::repeat(b'X').take(bytes), bytes).unwrap();
        let control = |page: &[u8]| {
            let index = pool.put_blob(page, page.len() as u64).unwrap();
            let entries = vec![
                ArtifactEntry {
                    path: "asset.bin".into(),
                    mode: 1,
                    bytes,
                    blob: common.to_string(),
                },
                ArtifactEntry {
                    path: "index.html".into(),
                    mode: 1,
                    bytes: page.len() as u64,
                    blob: index.to_string(),
                },
            ];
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
            artifact
        };
        let a = control(b"alpha");
        let b = control(b"beta");
        let routes = || [("app".to_string(), a), ("docs".to_string(), b)];
        let logical = bytes * 2 + 9;
        assert!(StaticSite::compose(&store, a, routes()).is_err());
        assert!(SpooledStaticSite::compose(&store, routes(), logical - 1).is_err());
        assert!(
            SpooledStaticSite::compose(&store, [("App".into(), a), ("app".into(), b)], logical)
                .is_err()
        );
        let mut site = SpooledStaticSite::compose(&store, routes(), logical).unwrap();
        assert_eq!(site.files["app/asset.bin"], site.files["docs/asset.bin"]);
        assert_eq!(site.file.metadata().unwrap().len(), bytes + 9);
        let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::scope(|scope| {
            let serving = scope.spawn(|| site.serve(listener, Some(4)).unwrap());
            let request = |method: &str, path: &str| {
                let mut stream = TcpStream::connect(address).unwrap();
                write!(
                    stream,
                    "{method} {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"
                )
                .unwrap();
                let mut data = String::new();
                stream.read_to_string(&mut data).unwrap();
                data
            };
            let app = request("GET", "/app/");
            let docs = request("GET", "/docs/");
            let head = request("HEAD", "/docs/asset.bin");
            let absent = request("GET", "/unknown/");
            serving.join().unwrap();
            assert!(app.ends_with("\r\n\r\nalpha"), "{app}");
            assert!(docs.ends_with("\r\n\r\nbeta"), "{docs}");
            assert!(head.contains(&format!("Content-Length: {bytes}\r\n")));
            assert!(head.ends_with("\r\n\r\n"));
            assert!(absent.contains("404 Not Found"), "{absent}");
        });
    }
}
