//! Loopback-only static preview of an immutable verified artifact.
use crate::{
    artifacts::Artifact,
    local_http::{LocalHeaders, is_origin_path},
    object::ObjectId,
    path::RepoPath,
    pool::LoosePool,
    run_store::RunStore,
};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};
mod range;
mod spool;
pub use spool::SpooledStaticSite;

pub(crate) const MAX_SITE: u64 = 32 << 20;
const MAX_REQUEST: usize = 8192;
const SHARE_STATIC_BODY: u64 = 64 << 10;

pub struct StaticSite {
    pub artifact: ObjectId,
    files: BTreeMap<String, StaticAsset>,
}

struct StaticAsset {
    id: ObjectId,
    storage: StaticBody,
}

impl StaticAsset {
    fn bytes(&self) -> &[u8] {
        self.storage.bytes()
    }
}

enum StaticBody {
    Inline(Vec<u8>),
    Shared(Arc<Vec<u8>>),
}
impl StaticBody {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Inline(bytes) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

impl StaticSite {
    pub fn load(store: &RunStore, id: ObjectId) -> io::Result<Self> {
        let artifact = store.artifact(id)?;
        let mut remaining = MAX_SITE;
        charge(
            &mut remaining,
            &artifact,
            "static preview exceeds the memory budget",
        )?;
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let mut files = BTreeMap::new();
        for entry in artifact.entries {
            let body = load_body(&pool, &entry.blob, entry.bytes, None)?;
            files.insert(entry.path, body);
        }
        Ok(Self {
            artifact: id,
            files,
        })
    }

    /// Exact immutable static services under disjoint top-level prefixes.
    pub(crate) fn compose(
        store: &RunStore,
        id: ObjectId,
        services: impl IntoIterator<Item = (String, ObjectId)>,
    ) -> io::Result<Self> {
        Self::compose_with::<true>(store, id, services)
    }

    fn compose_with<const SHARE: bool>(
        store: &RunStore,
        id: ObjectId,
        services: impl IntoIterator<Item = (String, ObjectId)>,
    ) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let plan = prepare_static_mounts(
            store,
            services,
            MAX_SITE,
            "combined static release exceeds memory budget",
        )?;
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let mut verified = BTreeMap::new();
        for (name, artifact) in plan.mounts {
            mount_files(
                &pool,
                &plan.manifests[&artifact].0,
                &name,
                &mut files,
                if SHARE { Some(&mut verified) } else { None },
            )?;
        }
        Ok(Self {
            artifact: id,
            files,
        })
    }

    pub(crate) fn has_index(&self) -> bool {
        self.files.contains_key("index.html")
    }

    #[cfg(all(unix, any(test, feature = "backend")))]
    pub(crate) fn response_body(&self, url: &str) -> Option<(&[u8], &'static str)> {
        let path = request_path(url)?;
        self.files
            .get(&path)
            .map(|body| (body.bytes(), mime(&path)))
    }

    pub fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "preview only supports loopback addresses",
            ));
        }
        TcpListener::bind(addr)
    }

    pub fn serve(&self, listener: TcpListener, limit: Option<usize>) -> io::Result<()> {
        self.serve_with_lease(listener, limit, None)
    }

    pub(crate) fn serve_with_lease(
        &self,
        listener: TcpListener,
        limit: Option<usize>,
        duration: Option<Duration>,
    ) -> io::Result<()> {
        serve_connections(listener, limit, duration, |stream| self.respond(stream))
    }

    pub(crate) fn respond(&self, stream: &mut TcpStream) -> io::Result<()> {
        let mut raw = [0; MAX_REQUEST];
        let Some(request) = read_request(stream, &mut raw)? else {
            return Ok(());
        };
        let Some((asset, content)) = request_path(request.url)
            .and_then(|path| self.files.get(&path).map(|body| (body, mime(&path))))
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
        let bytes = asset.bytes();
        if let Some((start, length)) =
            request
                .entity
                .respond(stream, request.head, content, bytes.len() as u64, asset.id)?
        {
            let start = start as usize;
            let end = start + length as usize;
            stream.write_all(&bytes[start..end])?;
        }
        stream.flush()
    }
}

/// Validate before building a proposed site. The actual lease starts only
/// when the independent preview is ready to accept its first request.
pub(crate) fn validate_preview_lease(
    serve_for_seconds: Option<u64>,
) -> io::Result<Option<Duration>> {
    serve_for_seconds
        .map(|seconds| {
            let duration = Duration::from_secs(seconds);
            if duration.is_zero() || Instant::now().checked_add(duration).is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "preview lease must be positive and representable",
                ));
            }
            Ok(duration)
        })
        .transpose()
}

fn serve_connections(
    listener: TcpListener,
    limit: Option<usize>,
    duration: Option<Duration>,
    respond: impl FnMut(&mut TcpStream) -> io::Result<()>,
) -> io::Result<()> {
    let address = listener.local_addr()?;
    if !address.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "listener must be loopback",
        ));
    }
    if limit == Some(0) {
        return Ok(());
    }
    let Some(duration) = duration else {
        return accept_connections(listener, limit, None, respond);
    };
    let deadline = Instant::now().checked_add(duration).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "preview lease is not representable",
        )
    })?;
    // Leave idle accept blocking on every platform. At expiration one
    // loopback connection wakes it; when the request limit wins, dropping the
    // sender ends the scoped timer immediately. The wake never reaches HTTP.
    std::thread::scope(|scope| {
        let (cancel, timer) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("ravel-preview-lease".into())
            .spawn_scoped(scope, move || {
                if timer.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    let _ = TcpStream::connect_timeout(&address, Duration::from_millis(100));
                }
            })?;
        let result = accept_connections(listener, limit, Some(deadline), respond);
        drop(cancel);
        result
    })
}

fn accept_connections(
    listener: TcpListener,
    limit: Option<usize>,
    deadline: Option<Instant>,
    mut respond: impl FnMut(&mut TcpStream) -> io::Result<()>,
) -> io::Result<()> {
    let expired = || deadline.is_some_and(|end| Instant::now() >= end);
    let mut served = 0;
    while limit.is_none_or(|max| served < max) && !expired() {
        match listener.accept() {
            Ok((mut stream, _)) => {
                if expired() {
                    break;
                }
                let _ = respond(&mut stream);
                served += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

struct ReadRequest<'a> {
    url: &'a str,
    head: bool,
    entity: range::EntityHeaders<'a>,
}

fn read_request<'a>(
    stream: &mut TcpStream,
    raw: &'a mut [u8; MAX_REQUEST],
) -> io::Result<Option<ReadRequest<'a>>> {
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let (len, total) = match read_header(raw, |chunk| {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        stream.read(chunk)
    })? {
        Header::Complete(len, total) => (len, total),
        Header::Closed => return Ok(None),
        Header::Limit => {
            reply(
                stream,
                431,
                "Request Header Fields Too Large",
                "text/plain",
                b"request too long\n",
                false,
            )?;
            return Ok(None);
        }
    };
    let parsed = parse_read_headers(&raw[..len], stream.local_addr()?.port());
    let Some((method, url, entity)) = parsed.filter(|_| len == total) else {
        reply(
            stream,
            400,
            "Bad Request",
            "text/plain",
            b"bad request\n",
            false,
        )?;
        return Ok(None);
    };
    let head = method == "HEAD";
    if method != "GET" && !head {
        reply(
            stream,
            405,
            "Method Not Allowed",
            "text/plain",
            b"only GET and HEAD\n",
            false,
        )?;
        return Ok(None);
    }
    Ok(Some(ReadRequest { url, head, entity }))
}

#[derive(Debug, PartialEq, Eq)]
enum Header {
    Complete(usize, usize),
    Closed,
    Limit,
}

fn parse_read_headers(raw: &[u8], port: u16) -> Option<(&str, &str, range::EntityHeaders<'_>)> {
    let raw = raw.strip_suffix(b"\r\n\r\n")?;
    let mut lines = raw.split(|&byte| byte == b'\n').peekable();
    let first = lines.next()?;
    let first = if lines.peek().is_some() {
        first.strip_suffix(b"\r")?
    } else {
        first
    };
    let mut parts = std::str::from_utf8(first).ok()?.split(' ');
    let (Some(method), Some(url), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || !is_origin_path(url)
        || !crate::local_http::field_name(method)
    {
        return None;
    }
    let mut headers = LocalHeaders::default();
    let mut entity = range::EntityHeaders::default();
    while let Some(line) = lines.next() {
        let line = if lines.peek().is_some() {
            line.strip_suffix(b"\r")?
        } else {
            line
        };
        let colon = line.iter().position(|&byte| byte == b':')?;
        let name = std::str::from_utf8(&line[..colon]).ok()?;
        if !headers.observe(name, &line[colon + 1..], port) {
            return None;
        }
        entity.observe(name, &line[colon + 1..]);
    }

    headers.finish().then_some((method, url, entity))
}

fn read_header(
    buffer: &mut [u8; MAX_REQUEST],
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<Header> {
    let mut used = 0usize;
    while used < buffer.len() {
        let start = used.saturating_sub(3);
        let count = match read(&mut buffer[used..]) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(Header::Closed);
        }
        used += count;
        if let Some(end) = buffer[start..used]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
        {
            return Ok(Header::Complete(start + end + 4, used));
        }
    }
    Ok(Header::Limit)
}

struct StaticMountPlan {
    mounts: Vec<(String, ObjectId)>,
    manifests: BTreeMap<ObjectId, (Artifact, u64)>,
    logical_bytes: u64,
}

fn prepare_static_mounts(
    store: &RunStore,
    services: impl IntoIterator<Item = (String, ObjectId)>,
    byte_budget: u64,
    budget_error: &'static str,
) -> io::Result<StaticMountPlan> {
    prepare_static_mounts_with(services, byte_budget, budget_error, |id| store.artifact(id))
}

fn prepare_static_mounts_with(
    services: impl IntoIterator<Item = (String, ObjectId)>,
    byte_budget: u64,
    budget_error: &'static str,
    mut load: impl FnMut(ObjectId) -> io::Result<Artifact>,
) -> io::Result<StaticMountPlan> {
    let mut prefixes = std::collections::BTreeSet::new();
    let mut remaining = byte_budget;
    let mut mounts = Vec::new();
    let mut manifests = BTreeMap::new();
    for (name, artifact) in services {
        if !crate::project_manifest::valid_name(&name)
            || !prefixes.insert(name.to_ascii_lowercase())
        {
            return Err(io::Error::other(
                "invalid or duplicate static service route",
            ));
        }
        match manifests.entry(artifact) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                let manifest = load(artifact)?;
                let before = remaining;
                charge(&mut remaining, &manifest, budget_error)?;
                if !manifest
                    .entries
                    .iter()
                    .any(|entry| entry.path == "index.html")
                {
                    return Err(io::Error::other(
                        "static service artifact has no index.html",
                    ));
                }
                slot.insert((manifest, before - remaining));
            }
            std::collections::btree_map::Entry::Occupied(slot) => {
                // A duplicate immutable manifest still incurs its route's
                // full logical byte charge.
                remaining = remaining
                    .checked_sub(slot.get().1)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, budget_error))?;
            }
        }
        mounts.push((name, artifact));
    }
    if mounts.is_empty() {
        return Err(io::Error::other("static release has no verified routes"));
    }
    Ok(StaticMountPlan {
        mounts,
        manifests,
        logical_bytes: byte_budget - remaining,
    })
}

pub(crate) fn charge(
    remaining: &mut u64,
    artifact: &Artifact,
    message: &'static str,
) -> io::Result<()> {
    for entry in &artifact.entries {
        *remaining = remaining
            .checked_sub(entry.bytes)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    }
    Ok(())
}

fn mount_files(
    pool: &LoosePool,
    artifact: &Artifact,
    mount: &str,
    files: &mut BTreeMap<String, StaticAsset>,
    mut verified: Option<&mut BTreeMap<ObjectId, Arc<Vec<u8>>>>,
) -> io::Result<()> {
    for entry in &artifact.entries {
        let path = format!("{mount}/{}", entry.path);
        let _: RepoPath = path.parse().map_err(io::Error::other)?;
        let body = load_body(pool, &entry.blob, entry.bytes, verified.as_deref_mut())?;
        files.insert(path, body);
    }
    Ok(())
}

fn load_body(
    pool: &LoosePool,
    blob: &str,
    size: u64,
    verified: Option<&mut BTreeMap<ObjectId, Arc<Vec<u8>>>>,
) -> io::Result<StaticAsset> {
    let digest = blob.parse().map_err(io::Error::other)?;
    let read_body = || {
        let mut bytes = Vec::with_capacity(size as usize);
        pool.copy_blob_sized(digest, size, &mut bytes)?;
        Ok::<_, io::Error>(bytes)
    };
    let storage = match verified.filter(|_| size >= SHARE_STATIC_BODY) {
        // Retain only exact verified bytes within one composition. The
        // manifest's logical byte charge and each declared length remain
        // independent even when two routes use the same physical bytes.
        Some(bodies) => match bodies.entry(digest) {
            std::collections::btree_map::Entry::Occupied(cached) => {
                if cached.get().len() as u64 != size {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "static body length does not match its manifest",
                    ));
                }
                StaticBody::Shared(cached.get().clone())
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                StaticBody::Shared(slot.insert(Arc::new(read_body()?)).clone())
            }
        },
        None => StaticBody::Inline(read_body()?),
    };
    Ok(StaticAsset {
        id: digest,
        storage,
    })
}

fn request_path(url: &str) -> Option<String> {
    let path = url.split('?').next()?.strip_prefix('/')?;
    if path.is_empty() {
        return Some("index.html".into());
    }
    let mut remaining = path.as_bytes();
    let mut decoded = Vec::with_capacity(remaining.len());
    while let Some((&byte, after)) = remaining.split_first() {
        if byte == b'%' {
            let high = char::from(*after.first()?).to_digit(16)?;
            let low = char::from(*after.get(1)?).to_digit(16)?;
            let value = (high * 16 + low) as u8;
            if matches!(value, b'/' | b'\\') {
                return None;
            }
            decoded.push(value);
            remaining = &after[2..];
        } else {
            decoded.push(byte);
            remaining = after;
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    let _: RepoPath = path.parse().ok()?;
    Some(path)
}
fn reply(
    stream: &mut TcpStream,
    code: u16,
    label: &str,
    kind: &str,
    data: &[u8],
    head: bool,
) -> io::Result<()> {
    reply_header(stream, code, label, kind, data.len() as u64)?;
    if !head {
        stream.write_all(data)?;
    }
    stream.flush()
}
fn reply_header(
    stream: &mut TcpStream,
    code: u16,
    label: &str,
    kind: &str,
    bytes: u64,
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {code} {label}\r\nContent-Type: {kind}\r\nContent-Length: {bytes}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    )
}

fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, suffix)| suffix) {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("wav") => "audio/wav",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod limits {
    use super::*;

    #[test]
    fn static_budget_is_shared_across_mounts_and_allows_exact_limit() {
        let row = |bytes| Artifact {
            id: String::new(),
            entries: vec![crate::artifacts::ArtifactEntry {
                path: "index.html".into(),
                bytes,
                mode: 1,
                blob: String::new(),
            }],
        };
        let first = row(MAX_SITE / 2 + 1);
        let mut remaining = MAX_SITE;
        charge(&mut remaining, &first, "too large").unwrap();
        assert_eq!(
            charge(&mut remaining, &first, "too large")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        charge(&mut remaining, &row(MAX_SITE / 2 - 1), "too large").unwrap();
        charge(&mut remaining, &row(0), "too large").unwrap();
        assert_eq!(remaining, 0);
        assert!(charge(&mut remaining, &row(1), "too large").is_err());
    }

    fn entry(path: &str, id: ObjectId, bytes: u64) -> crate::artifacts::ArtifactEntry {
        crate::artifacts::ArtifactEntry {
            path: path.into(),
            bytes,
            mode: 1,
            blob: id.to_string(),
        }
    }

    fn artifact(rows: Vec<crate::artifacts::ArtifactEntry>) -> Artifact {
        Artifact {
            id: String::new(),
            entries: rows,
        }
    }

    #[test]
    fn composed_routes_share_only_exact_large_verified_bytes_within_one_load() {
        let directory = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(directory.path()).unwrap();
        let bytes = vec![22; SHARE_STATIC_BODY as usize];
        let id = pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap();
        let small = pool.put_blob(b"index".as_slice(), 5).unwrap();
        let size = bytes.len() as u64;
        let manifest = || {
            artifact(vec![
                entry("index.html", small, 5),
                entry("asset.bin", id, size),
            ])
        };
        let mut paths = BTreeMap::new();
        let mut verified = BTreeMap::new();
        for name in ["docs", "download"] {
            mount_files(&pool, &manifest(), name, &mut paths, Some(&mut verified)).unwrap();
        }
        assert_eq!(paths.len(), 4);
        assert_eq!(verified.len(), 1);
        for name in ["docs", "download"] {
            assert_eq!(
                paths[&format!("{name}/asset.bin")].bytes(),
                bytes.as_slice()
            );
            assert_eq!(paths[&format!("{name}/index.html")].bytes(), b"index");
        }
        let parts = paths["docs/asset.bin"].bytes();
        assert_eq!(parts.as_ptr(), paths["download/asset.bin"].bytes().as_ptr());
        assert!(
            mount_files(
                &pool,
                &artifact(vec![entry("asset.bin", id, size + 1)]),
                "wrong",
                &mut paths,
                Some(&mut verified)
            )
            .is_err()
        );
        assert!(!paths.contains_key("wrong/asset.bin"));

        let hex = id.to_string();
        let object = directory
            .path()
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        let mut damaged = std::fs::read(&object).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        std::fs::write(object, damaged).unwrap();
        let mut new_generation = BTreeMap::new();
        assert!(
            mount_files(
                &pool,
                &manifest(),
                "fresh",
                &mut BTreeMap::new(),
                Some(&mut new_generation)
            )
            .is_err()
        );
        assert!(new_generation.is_empty());
        assert_eq!(paths["docs/asset.bin"].bytes(), bytes.as_slice());
    }

    #[cfg(unix)]
    #[test]
    fn repeated_manifest_mounts_remain_independently_charged_and_generation_local() {
        let root = tempfile::tempdir().unwrap();
        let donor = root.path().join("donor");
        std::fs::create_dir(&donor).unwrap();
        let metadata = root.path().join("metadata");
        std::fs::create_dir(&metadata).unwrap();
        let pool = LoosePool::open(&donor).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let data = vec![41; 1 << 20];
        let body = pool.put_blob(data.as_slice(), data.len() as u64).unwrap();
        let rows = vec![entry("index.html", body, data.len() as u64)];
        let id = crate::artifacts::identity(&rows).unwrap();
        store
            .import_cache_artifact_from_pool(
                &pool,
                &Artifact {
                    id: id.to_string(),
                    entries: rows,
                },
            )
            .unwrap();
        let routes = |n| (0..n).map(move |i| (format!("mount-{i}"), id));
        let initial = StaticSite::compose(&store, id, routes(32)).unwrap();
        for i in 0..32 {
            assert_eq!(
                initial
                    .response_body(&format!("/mount-{i}/index.html"))
                    .unwrap()
                    .0,
                data
            );
        }
        let too_much = StaticSite::compose(&store, id, routes(33)).err().unwrap();
        assert_eq!(too_much.kind(), io::ErrorKind::InvalidInput);
        assert!(too_much.to_string().contains("memory budget"));
        let db = store.connection().unwrap();
        db.execute(
            "UPDATE artifacts SET manifest='{}' WHERE id=?1",
            [&id.0[..]],
        )
        .unwrap();
        assert!(StaticSite::compose(&store, id, routes(2)).is_err());
        assert_eq!(
            initial.response_body("/mount-0/index.html").unwrap().0,
            data
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "native SQLite and ext4 static composition A/B"]
    fn repeated_manifest_composition_holdout() {
        use std::{fs, hint::black_box, path::PathBuf};
        let scratch = PathBuf::from(std::env::var_os("RAVEL_STATIC_BENCH_DIR").unwrap());
        let root = tempfile::tempdir_in(scratch).unwrap();
        let metadata = root.path().join("metadata");
        let donor = root.path().join("donor");
        fs::create_dir(&metadata).unwrap();
        fs::create_dir(&donor).unwrap();
        let pool = LoosePool::open(&donor).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let render = |variant: usize, count: usize, size: usize| {
            let index = format!("<!doctype html><title>Build {variant}</title>");
            let page = pool.put_blob(index.as_bytes(), index.len() as u64).unwrap();
            let bytes = vec![variant as u8; size];
            let id = pool.put_blob(bytes.as_slice(), size as u64).unwrap();
            let mut rows = (0..count)
                .map(|i| {
                    entry(
                        &format!("assets/section_{i:03}/sample.bin"),
                        id,
                        size as u64,
                    )
                })
                .collect::<Vec<_>>();
            rows.push(entry("index.html", page, index.len() as u64));
            let id = crate::artifacts::identity(&rows).unwrap();
            store
                .import_cache_artifact_from_pool(
                    &pool,
                    &Artifact {
                        id: id.to_string(),
                        entries: rows,
                    },
                )
                .unwrap();
            id
        };
        for (family, count, size, services, shared) in [
            ("dense-repeated", 63, 64 << 10, 8, true),
            ("tiny-one", 1, 32, 1, true),
            ("tiny-repeated", 1, 32, 32, true),
            ("wide-distinct", 63, 32, 8, false),
            ("wide-one", 127, 32, 1, true),
        ] {
            let shared_id = render(77, count, size);
            let services = (0..services)
                .map(|i| {
                    let id = if shared {
                        shared_id
                    } else {
                        render(i, count, size)
                    };
                    (format!("route-{i}"), id)
                })
                .collect::<Vec<_>>();
            let measure = |cache: bool| {
                let start = Instant::now();
                let site = if cache {
                    StaticSite::compose(&store, ObjectId([0; 32]), services.clone())
                } else {
                    baseline_manifest_compose(&store, ObjectId([0; 32]), services.clone())
                }
                .unwrap();
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let site = black_box(site);
                let mut digest = blake3::Hasher::new();
                assert_eq!(site.files.len(), services.len() * (count + 1));
                for (i, (name, _)) in services.iter().enumerate() {
                    let v = if shared { 77 } else { i };
                    let title = format!("<!doctype html><title>Build {v}</title>");
                    let href = format!("/{name}/index.html");
                    assert_eq!(site.response_body(&href).unwrap().0, title.as_bytes());
                    for j in 0..count {
                        let href = format!("/{name}/assets/section_{j:03}/sample.bin");
                        let body = site.response_body(&href).unwrap().0;
                        assert_eq!(body.len(), size);
                        assert!(body.iter().all(|&b| b == v as u8));
                        digest.update(body);
                    }
                }
                (ms, digest.finalize())
            };
            assert_eq!(measure(false).1, measure(true).1);
            for round in 0..16 {
                let order = if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                };
                let a = measure(order[0]);
                let b = measure(order[1]);
                assert_eq!(a.1, b.1);
                for (cached, (ms, digest)) in order.into_iter().zip([a, b]) {
                    println!("manifest,{family},{round},{cached},{ms:.4},{digest}");
                }
            }
        }
    }

    #[cfg(unix)]
    fn baseline_manifest_compose(
        store: &RunStore,
        id: ObjectId,
        services: impl IntoIterator<Item = (String, ObjectId)>,
    ) -> io::Result<StaticSite> {
        let mut files = BTreeMap::new();
        let mut prefixes = std::collections::BTreeSet::new();
        let mut remaining = MAX_SITE;
        let mut manifests = Vec::new();
        for (name, artifact) in services {
            if !crate::project_manifest::valid_name(&name)
                || !prefixes.insert(name.to_ascii_lowercase())
            {
                return Err(io::Error::other(
                    "invalid or duplicate static service route",
                ));
            }
            let manifest = store.artifact(artifact)?;
            charge(
                &mut remaining,
                &manifest,
                "combined static release exceeds memory budget",
            )?;
            if !manifest
                .entries
                .iter()
                .any(|entry| entry.path == "index.html")
            {
                return Err(io::Error::other(
                    "static service artifact has no index.html",
                ));
            }
            manifests.push((name, manifest));
        }
        if manifests.is_empty() {
            return Err(io::Error::other("static release has no verified routes"));
        }
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let mut verified = BTreeMap::new();
        for (name, manifest) in manifests {
            mount_files(&pool, &manifest, &name, &mut files, Some(&mut verified))?;
        }
        Ok(StaticSite {
            artifact: id,
            files,
        })
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "warm compose A/B with an explicitly selected real static asset"]
    fn real_static_asset_composition_holdout() {
        use std::{fs, hint::black_box, path::PathBuf};
        let scratch = PathBuf::from(std::env::var_os("RAVEL_STATIC_BENCH_DIR").unwrap());
        let source_file = PathBuf::from(std::env::var_os("RAVEL_STATIC_CORPUS").unwrap());
        let source = fs::read(source_file).unwrap();
        assert!(source.len() as u64 >= SHARE_STATIC_BODY && source.len() <= 10 << 20);
        let scope = tempfile::tempdir_in(scratch).unwrap();
        let metadata = scope.path().join("metadata");
        let donor = scope.path().join("donor");
        fs::create_dir(&metadata).unwrap();
        fs::create_dir(&donor).unwrap();
        let pool = LoosePool::open(&donor).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let store_body = |value: &[u8]| pool.put_blob(value, value.len() as u64).unwrap();
        for family in ["real-shared", "real-disjoint", "small-shared"] {
            let mut services = Vec::new();
            let mut expected = Vec::new();
            let mut data = if family == "small-shared" {
                source[..8192].to_vec()
            } else {
                source.clone()
            };
            for i in 0..3 {
                let index = format!("<!doctype html><title>Service {i}</title>");
                if family == "real-disjoint" {
                    data[0] = data[0].wrapping_add(1);
                }
                let blob = store_body(&data);
                let manifest = vec![
                    entry("download.bin", blob, data.len() as u64),
                    entry(
                        "index.html",
                        store_body(index.as_bytes()),
                        index.len() as u64,
                    ),
                ];
                let id = crate::artifacts::identity(&manifest).unwrap();
                let artifact = Artifact {
                    id: id.to_string(),
                    entries: manifest,
                };
                store
                    .import_cache_artifact_from_pool(&pool, &artifact)
                    .unwrap();
                services.push((format!("service-{i}"), id));
                expected.push((blake3::hash(&data), index));
            }
            let retained = |site: &StaticSite| {
                let mut counted = std::collections::BTreeSet::new();
                site.files
                    .values()
                    .map(StaticAsset::bytes)
                    .filter(|bytes| counted.insert(bytes.as_ptr()))
                    .map(<[u8]>::len)
                    .sum::<usize>()
            };
            let verify = |site: &StaticSite| {
                for (i, (digest, title)) in expected.iter().enumerate() {
                    let (value, mime) = site
                        .response_body(&format!("/service-{i}/download.bin"))
                        .unwrap();
                    assert_eq!(blake3::hash(value), *digest);
                    assert_eq!(mime, "application/octet-stream");
                    assert_eq!(
                        site.response_body(&format!("/service-{i}/index.html"))
                            .unwrap()
                            .0,
                        title.as_bytes()
                    );
                }
            };
            let measure = |shared| {
                let start = Instant::now();
                let site = if shared {
                    StaticSite::compose(&store, ObjectId([0; 32]), services.clone())
                } else {
                    StaticSite::compose_with::<false>(&store, ObjectId([0; 32]), services.clone())
                }
                .unwrap();
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                verify(black_box(&site));
                (elapsed, retained(&site))
            };
            measure(false);
            measure(true);
            for block in 0..8 {
                for shared in if block % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let (ms, retained_bytes) = measure(shared);
                    println!("assets,{family},{block},{shared},{ms:.4},{retained_bytes}");
                }
            }
        }
    }

    #[cfg(all(feature = "backend", unix))]
    #[test]
    fn static_content_uses_the_same_local_get_and_head_contract_in_a_mixed_facade() {
        use std::thread;
        let site = StaticSite {
            artifact: ObjectId([0; 32]),
            files: BTreeMap::from([(
                "index.html".into(),
                StaticAsset {
                    id: crate::object::blob_id(b"exact page"),
                    storage: StaticBody::Inline(b"exact page".to_vec()),
                },
            )]),
        };
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let address = server.server_addr().to_ip().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                for path in ["/", "/?page=1", "/missing"] {
                    let request = server
                        .recv_timeout(Duration::from_secs(4))
                        .unwrap()
                        .unwrap();
                    crate::backend_runtime::respond_static_at(request, address.port(), path, &site);
                }
            });
            let request =
                |method: &str, path: &str| {
                    let mut connection =
                        TcpStream::connect_timeout(&address, Duration::from_secs(2)).unwrap();
                    connection
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    write!(connection,
                    "{method} {path} HTTP/1.0\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
                    address.port()).unwrap();
                    let mut data = String::new();
                    connection.read_to_string(&mut data).unwrap();
                    data
                };
            let get = request("GET", "/web/");
            let (headers, body) = get.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("HTTP/1.0 200") || headers.starts_with("HTTP/1.1 200"));
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("x-content-type-options: nosniff")
            );
            assert_eq!(body, "exact page");
            let head = request("HEAD", "/web/?page=1");
            let (headers, body) = head.split_once("\r\n\r\n").unwrap();
            assert!(headers.to_ascii_lowercase().contains("content-length: 10"));
            assert!(body.is_empty());
            assert!(
                request("GET", "/web/missing")
                    .lines()
                    .next()
                    .unwrap()
                    .contains(" 404 ")
            );
        });
    }

    #[test]
    fn parsed_local_reads_require_one_matching_host_and_no_body_framing() {
        for valid in [
            &b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"[..],
            b"HEAD /?item=1 HTTP/1.0\r\nhOsT: 127.0.0.1:8000\r\nContent-Length: 0\r\n\r\n",
            b"GET /a HTTP/1.1\r\nHost: LOCALHOST:8000\r\nX-Note: \xff\r\n\r\n",
        ] {
            assert!(parse_read_headers(valid, 8000).is_some());
        }
        for invalid in [
            "GET / HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: example.invalid\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost:8001\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\nhost: localhost\r\n\r\n",
            "GET / HTTP/1.1\r\nHost : localhost\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n",
        ] {
            assert!(parse_read_headers(invalid.as_bytes(), 8000).is_none());
        }
    }

    #[test]
    fn request_header_is_bounded_and_handles_split_terminators() {
        use std::io::Cursor;
        let request = b"HEAD / HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let mut buffer = [0; MAX_REQUEST];
        let mut source = Cursor::new(request);
        let mut reads = 0;
        let exact = read_header(&mut buffer, |chunk| {
            reads += 1;
            source.read(chunk)
        });
        assert_eq!(
            exact.unwrap(),
            Header::Complete(request.len(), request.len())
        );
        assert_eq!(reads, 1);
        for split in 1..request.len() {
            let mut source = Cursor::new(request);
            let mut first = true;
            let result = read_header(&mut buffer, |chunk| {
                let limit = if first { split } else { chunk.len() };
                first = false;
                source.read(&mut chunk[..limit])
            })
            .unwrap();
            assert_eq!(
                result,
                Header::Complete(request.len(), request.len()),
                "{split}"
            );
            assert_eq!(&buffer[..request.len()], request);
        }

        let mut edge = [b'x'; MAX_REQUEST];
        edge[MAX_REQUEST - 4..].copy_from_slice(b"\r\n\r\n");
        assert_eq!(
            read_header(&mut buffer, |chunk| Cursor::new(edge).read(chunk)).unwrap(),
            Header::Complete(MAX_REQUEST, MAX_REQUEST)
        );
        edge[MAX_REQUEST - 1] = b'x';
        assert_eq!(
            read_header(&mut buffer, |chunk| Cursor::new(edge).read(chunk)).unwrap(),
            Header::Limit
        );
        assert_eq!(
            read_header(&mut buffer, |chunk| Cursor::new([]).read(chunk)).unwrap(),
            Header::Closed
        );
    }
}

#[cfg(test)]
mod lease_tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn idle_preview_lease_expires_without_calling_the_http_handler() {
        let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
        let address = listener.local_addr().unwrap();
        let duration = Duration::from_millis(30);
        let start = Instant::now();
        let (done, completion) = channel();
        let worker = std::thread::spawn(move || {
            let mut requests = 0;
            let result = serve_connections(listener, None, Some(duration), |_| {
                requests += 1;
                Ok(())
            });
            done.send((result, requests)).unwrap();
        });
        let (result, requests) = completion.recv_timeout(Duration::from_secs(3)).unwrap();
        result.unwrap();
        worker.join().unwrap();
        assert!(start.elapsed() >= duration);
        assert_eq!(requests, 0);
        assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn request_limit_cancels_a_long_preview_lease() {
        let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
        let address = listener.local_addr().unwrap();
        let (done, completion) = channel();
        let worker = std::thread::spawn(move || {
            let result =
                serve_connections(listener, Some(1), Some(Duration::from_secs(60)), |socket| {
                    socket.write_all(b"fixture")
                });
            done.send(result).unwrap();
        });
        let mut connection = TcpStream::connect_timeout(&address, Duration::from_secs(1)).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut response = Vec::new();
        connection.read_to_end(&mut response).unwrap();
        assert_eq!(response, b"fixture");
        completion
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        worker.join().unwrap();
    }
}
