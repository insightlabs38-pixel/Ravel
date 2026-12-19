//! Loopback-only static preview of an immutable verified artifact.
use crate::{
    artifacts::Artifact, object::ObjectId, path::RepoPath, pool::LoosePool, run_store::RunStore,
};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant},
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
        let mut remaining = MAX_SITE;
        charge(
            &mut remaining,
            &artifact,
            "static preview exceeds the memory budget",
        )?;
        let pool = LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let mut files = BTreeMap::new();
        copy_files(&pool, artifact, None, &mut files)?;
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
        for (name, manifest) in manifests {
            copy_files(&pool, manifest, Some(&name), &mut files)?;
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
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut raw = [0; MAX_REQUEST];
        let len = match read_header(&mut raw, |chunk| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            stream.set_read_timeout(Some(remaining))?;
            stream.read(chunk)
        })? {
            Header::Complete(len) => len,
            Header::Closed => return Ok(()),
            Header::Limit => {
                return reply(
                    stream,
                    431,
                    "Request Header Fields Too Large",
                    "text/plain",
                    b"request too long\n",
                    false,
                );
            }
        };
        let first = raw[..len].split(|b| *b == b'\r').next().unwrap_or_default();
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

#[derive(Debug, PartialEq, Eq)]
enum Header {
    Complete(usize),
    Closed,
    Limit,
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
            return Ok(Header::Complete(start + end + 4));
        }
    }
    Ok(Header::Limit)
}

fn charge(remaining: &mut u64, artifact: &Artifact, message: &'static str) -> io::Result<()> {
    for entry in &artifact.entries {
        *remaining = remaining
            .checked_sub(entry.bytes)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    }
    Ok(())
}

fn copy_files(
    pool: &LoosePool,
    artifact: Artifact,
    mount: Option<&str>,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> io::Result<()> {
    for entry in artifact.entries {
        let path = if let Some(name) = mount {
            let path = format!("{name}/{}", entry.path);
            let _: RepoPath = path.parse().map_err(io::Error::other)?;
            path
        } else {
            entry.path
        };
        let digest = entry.blob.parse().map_err(io::Error::other)?;
        let mut bytes = Vec::with_capacity(entry.bytes as usize);
        pool.copy_blob_sized(digest, entry.bytes, &mut bytes)?;
        files.insert(path, bytes);
    }
    Ok(())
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
        assert_eq!(exact.unwrap(), Header::Complete(request.len()));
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
            assert_eq!(result, Header::Complete(request.len()), "{split}");
            assert_eq!(&buffer[..request.len()], request);
        }

        let mut edge = [b'x'; MAX_REQUEST];
        edge[MAX_REQUEST - 4..].copy_from_slice(b"\r\n\r\n");
        assert_eq!(
            read_header(&mut buffer, |chunk| Cursor::new(edge).read(chunk)).unwrap(),
            Header::Complete(MAX_REQUEST)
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
