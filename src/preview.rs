//! Loopback-only static preview of an immutable verified artifact.
use crate::{object::ObjectId, path::RepoPath, pool::LoosePool, run_store::RunStore};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::Duration,
};
const MAX_SITE: u64 = 32 << 20;
const MAX_REQUEST: usize = 8192;

pub struct StaticSite {
    pub artifact: ObjectId,
    files: BTreeMap<String, Vec<u8>>,
}
impl StaticSite {
    pub fn load(store: &RunStore, id: ObjectId) -> io::Result<Self> {
        let artifact = store.artifact(id)?;
        if artifact.entries.iter().map(|e| e.bytes).sum::<u64>() > MAX_SITE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "static preview exceeds the memory budget",
            ));
        }
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let mut files = BTreeMap::new();
        for entry in artifact.entries {
            let digest = entry.blob.parse().map_err(io::Error::other)?;
            if pool.blob_length(digest)? != entry.bytes {
                return Err(io::Error::other("static artifact length mismatch"));
            }
            let mut bytes = Vec::with_capacity(entry.bytes as usize);
            pool.copy_blob(digest, &mut bytes)?;
            files.insert(entry.path, bytes);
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
        let mut files = BTreeMap::new();
        let mut prefixes = std::collections::BTreeSet::new();
        let mut bytes = 0u64;
        for (name, artifact) in services {
            if !crate::project_manifest::valid_name(&name)
                || !prefixes.insert(name.to_ascii_lowercase())
            {
                return Err(io::Error::other(
                    "invalid or duplicate static service route",
                ));
            }
            for file in store.artifact(artifact)?.entries {
                bytes = bytes
                    .checked_add(file.bytes)
                    .filter(|total| *total <= MAX_SITE)
                    .ok_or_else(|| {
                        io::Error::other("combined static release exceeds memory budget")
                    })?;
            }
            let site = Self::load(store, artifact)?;
            if !site.has_index() {
                return Err(io::Error::other(
                    "static service artifact has no index.html",
                ));
            }
            for (path, data) in site.files {
                let mounted = format!("{name}/{path}");
                let _: RepoPath = mounted.parse().map_err(io::Error::other)?;
                files.insert(mounted, data);
            }
        }
        if files.is_empty() {
            return Err(io::Error::other("static release has no verified routes"));
        }
        Ok(Self {
            artifact: id,
            files,
        })
    }

    pub(crate) fn has_index(&self) -> bool {
        self.files.contains_key("index.html")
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
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "listener must be loopback",
            ));
        }
        if limit == Some(0) {
            return Ok(());
        }
        let mut served = 0;
        for connection in listener.incoming() {
            match connection {
                Ok(mut stream) => {
                    let _ = self.respond(&mut stream);
                    served += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            if limit.is_some_and(|max| served >= max) {
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn respond(&self, stream: &mut TcpStream) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut raw = Vec::new();
        let start = std::time::Instant::now();
        while !raw.ends_with(b"\r\n\r\n") {
            if raw.len() >= MAX_REQUEST || start.elapsed() >= Duration::from_secs(2) {
                return reply(
                    stream,
                    431,
                    "Request Header Fields Too Large",
                    "text/plain",
                    b"request too long\n",
                    false,
                );
            }
            let mut byte = [0];
            if stream.read(&mut byte)? == 0 {
                return Ok(());
            }
            raw.push(byte[0]);
        }
        let first = raw.split(|b| *b == b'\r').next().unwrap_or_default();
        let Ok(line) = std::str::from_utf8(first) else {
            return reply(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"bad request\n",
                false,
            );
        };
        let mut parts = line.split(' ');
        let (Some(method), Some(url), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return reply(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"bad request\n",
                false,
            );
        };
        if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
            return reply(
                stream,
                400,
                "Bad Request",
                "text/plain",
                b"unsupported HTTP request\n",
                false,
            );
        }
        let head = method == "HEAD";
        if method != "GET" && !head {
            return reply(
                stream,
                405,
                "Method Not Allowed",
                "text/plain",
                b"only GET and HEAD\n",
                false,
            );
        }
        let Some(path) = request_path(url) else {
            return reply(stream, 404, "Not Found", "text/plain", b"not found\n", head);
        };
        match self.files.get(&path) {
            Some(bytes) => reply(stream, 200, "OK", mime(&path), bytes, head),
            None => reply(stream, 404, "Not Found", "text/plain", b"not found\n", head),
        }
    }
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
    write!(
        stream,
        "HTTP/1.1 {code} {label}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        data.len()
    )?;
    if !head {
        stream.write_all(data)?;
    }
    stream.flush()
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
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
