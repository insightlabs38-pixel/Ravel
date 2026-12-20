//! HTTP validators and a single bounded byte range over verified static data.
use super::*;

#[derive(Default)]
pub(super) struct EntityHeaders<'a> {
    range: Option<&'a [u8]>,
    if_range: Option<&'a [u8]>,
    if_match: Vec<&'a [u8]>,
    if_none_match: Vec<&'a [u8]>,
}

impl<'a> EntityHeaders<'a> {
    pub(super) fn observe(&mut self, name: &str, value: &'a [u8]) {
        let value = value.trim_ascii();
        // A repeated Range/If-Range is not an unambiguous single range.
        // Preserve normal GET instead of silently picking one field.
        if name.eq_ignore_ascii_case("range") {
            self.range = Some(self.range.map_or(value, |_| b""));
        } else if name.eq_ignore_ascii_case("if-range") {
            self.if_range = Some(self.if_range.map_or(value, |_| b""));
        } else if name.eq_ignore_ascii_case("if-match") {
            self.if_match.push(value);
        } else if name.eq_ignore_ascii_case("if-none-match") {
            self.if_none_match.push(value);
        }
    }

    /// Return the interval to write once the appropriate HTTP headers
    /// are sent. A bodyless result needs neither a slice nor a file seek.
    pub(super) fn respond(
        &self,
        stream: &mut TcpStream,
        head: bool,
        mime: &str,
        length: u64,
        id: ObjectId,
    ) -> io::Result<Option<(u64, u64)>> {
        let etag = format!("\"ravel-{id}\"");
        let matches = |fields: &[&[u8]], strong| {
            fields
                .iter()
                .any(|&value| value == b"*" || entity_match(value, etag.as_bytes(), strong))
        };
        let response = if !self.if_match.is_empty() && !matches(&self.if_match, true) {
            Transfer::PreconditionFailed
        } else if matches(&self.if_none_match, false) {
            Transfer::NotModified
        } else if !head && self.if_range.is_none_or(|value| value == etag.as_bytes()) {
            self.range
                .map_or(Transfer::Full, |value| resolve(value, length))
        } else {
            Transfer::Full
        };
        let (code, status, span) = match response {
            Transfer::Full => (200, "OK", Some((0, length))),
            Transfer::Partial { start, bytes } => (206, "Partial Content", Some((start, bytes))),
            Transfer::Unsatisfiable => (416, "Range Not Satisfiable", None),
            Transfer::PreconditionFailed => (412, "Precondition Failed", None),
            Transfer::NotModified => (304, "Not Modified", None),
        };
        write!(
            stream,
            "HTTP/1.1 {code} {status}\r\nETag: {etag}\r\nAccept-Ranges: bytes\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n"
        )?;
        if let Some((start, bytes)) = span {
            write!(
                stream,
                "Content-Type: {mime}\r\nContent-Length: {bytes}\r\n"
            )?;
            if code == 206 {
                write!(
                    stream,
                    "Content-Range: bytes {start}-{}/{length}\r\n",
                    start + bytes - 1
                )?;
            }
        } else if code != 304 {
            stream.write_all(b"Content-Length: 0\r\n")?;
            if code == 416 {
                write!(stream, "Content-Range: bytes */{length}\r\n")?;
            }
        }
        stream.write_all(b"\r\n")?;
        Ok(span.filter(|_| !head))
    }
}

fn entity_match(mut input: &[u8], target: &[u8], strong: bool) -> bool {
    let mut matched = false;
    loop {
        input = input.trim_ascii_start();
        if input.is_empty() {
            return matched;
        }
        if let Some(after) = input.strip_prefix(b",") {
            input = after;
            continue;
        }
        let (weak, token) = input
            .strip_prefix(b"W/")
            .map_or((false, input), |tail| (true, tail));
        let Some(body) = token.strip_prefix(b"\"") else {
            return false;
        };
        let Some(close) = body.iter().position(|&byte| byte == b'"') else {
            return false;
        };
        let width = close + 2;
        matched |= (!weak || !strong) && &token[..width] == target;
        let tail = token[width..].trim_ascii_start();
        if tail.is_empty() {
            return matched;
        }
        let Some(next) = tail.strip_prefix(b",") else {
            return false;
        };
        input = next;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Transfer {
    Full,
    Partial { start: u64, bytes: u64 },
    Unsatisfiable,
    PreconditionFailed,
    NotModified,
}

fn decimal(text: &[u8]) -> Option<u64> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(text.iter().fold(0u64, |n, digit| {
        n.saturating_mul(10)
            .saturating_add(u64::from(*digit - b'0'))
    }))
}

fn resolve(field: &[u8], length: u64) -> Transfer {
    let Some(separator) = field.iter().position(|&byte| byte == b'=') else {
        return Transfer::Full;
    };
    if length == 0 || !field[..separator].eq_ignore_ascii_case(b"bytes") {
        return Transfer::Full;
    }
    let value = &field[separator + 1..];
    let Some(dash) = value.iter().position(|&byte| byte == b'-') else {
        return Transfer::Full;
    };
    let (first, last) = (&value[..dash], &value[dash + 1..]);
    if first.is_empty() {
        let Some(suffix) = decimal(last) else {
            return Transfer::Full;
        };
        let bytes = suffix.min(length);
        if bytes == 0 {
            return Transfer::Unsatisfiable;
        }
        return Transfer::Partial {
            start: length - bytes,
            bytes,
        };
    }
    let Some(start) = decimal(first) else {
        return Transfer::Full;
    };
    let end = if last.is_empty() {
        length - 1
    } else {
        let Some(end) = decimal(last) else {
            return Transfer::Full;
        };
        if end < start {
            return Transfer::Full;
        }
        end.min(length - 1)
    };
    if start >= length {
        return Transfer::Unsatisfiable;
    }
    Transfer::Partial {
        start,
        bytes: end - start + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_parse_without_overflow_and_never_cross_the_asset() {
        use Transfer::*;
        for (name, expected) in [
            ("bytes=0-0", Partial { start: 0, bytes: 1 }),
            ("BYTES=5-", Partial { start: 5, bytes: 4 }),
            ("bytes=-3", Partial { start: 6, bytes: 3 }),
            (
                "bytes=6-9999999999999999999999999",
                Partial { start: 6, bytes: 3 },
            ),
            (
                "bytes=-9999999999999999999999999",
                Partial { start: 0, bytes: 9 },
            ),
            ("bytes=9999999999999999999999999-", Unsatisfiable),
            ("bytes=9-9", Unsatisfiable),
            ("bytes=-0", Unsatisfiable),
            ("bytes=6-5", Full),
            ("items=0-1", Full),
            ("bytes=0-1,3-4", Full),
            ("bytes=garbage", Full),
        ] {
            assert_eq!(resolve(name.as_bytes(), 9), expected, "{name}");
        }
        assert_eq!(resolve(b"bytes=0-1", 0), Full);
    }

    #[test]
    fn entity_lists_honor_quotes_and_strong_comparison() {
        assert!(entity_match(
            b" W/\"one,two\", \"current\"",
            b"\"current\"",
            true
        ));
        assert!(entity_match(b"W/\"current\"", b"\"current\"", false));
        assert!(!entity_match(b"W/\"current\"", b"\"current\"", true));
        assert!(!entity_match(
            b"\"not current, current\"",
            b"\"current\"",
            false
        ));
        assert!(!entity_match(
            b"\"current\" malformed",
            b"\"current\"",
            false
        ));
    }
}

#[cfg(test)]
mod protocol {
    use super::*;
    use std::thread;

    fn exchange(mut serve: impl FnMut(&mut TcpStream) -> io::Result<()> + Send) {
        let listener = StaticSite::listen("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let current = format!("\"ravel-{}\"", crate::object::blob_id(b"abcdefghij"));
        let mut requests = vec![
            (
                "GET",
                "Range: bytes=3-6\r\n".into(),
                206,
                b"defg".as_slice(),
                Some("bytes 3-6/10"),
            ),
            (
                "GET",
                "Range: bytes=-2\r\n".into(),
                206,
                b"ij".as_slice(),
                Some("bytes 8-9/10"),
            ),
            (
                "GET",
                "Range: bytes=8-99999\r\n".into(),
                206,
                b"ij".as_slice(),
                Some("bytes 8-9/10"),
            ),
            (
                "GET",
                "Range: bytes=10-\r\n".into(),
                416,
                b"".as_slice(),
                Some("bytes */10"),
            ),
            (
                "HEAD",
                "Range: bytes=3-6\r\n".into(),
                200,
                b"".as_slice(),
                None,
            ),
            (
                "GET",
                "Range: bytes=0-1,3-4\r\n".into(),
                200,
                b"abcdefghij".as_slice(),
                None,
            ),
            (
                "GET",
                "Range: bytes=3-6\r\nRange: bytes=1-2\r\n".into(),
                200,
                b"abcdefghij".as_slice(),
                None,
            ),
            (
                "GET",
                format!("Range: bytes=3-6\r\nIf-Range: {current}\r\n"),
                206,
                b"defg".as_slice(),
                Some("bytes 3-6/10"),
            ),
            (
                "GET",
                format!("Range: bytes=3-6\r\nIf-Range: W/{current}\r\n"),
                200,
                b"abcdefghij".as_slice(),
                None,
            ),
            (
                "GET",
                "Range: bytes=3-6\r\nIf-Range: \"older\"\r\n".into(),
                200,
                b"abcdefghij".as_slice(),
                None,
            ),
            (
                "GET",
                format!("Range: bytes=3-6\r\nIf-None-Match: \"older\", W/{current}\r\n"),
                304,
                b"".as_slice(),
                None,
            ),
            (
                "GET",
                "Range: bytes=3-6\r\nIf-Match: \"older\"\r\n".into(),
                412,
                b"".as_slice(),
                None,
            ),
            (
                "GET",
                format!("If-Match: {current}\r\nRange: bytes=3-6\r\n"),
                206,
                b"defg".as_slice(),
                Some("bytes 3-6/10"),
            ),
        ];
        thread::scope(|scope| {
            let total = requests.len();
            scope.spawn(move || {
                for _ in 0..total {
                    let until = Instant::now() + Duration::from_secs(6);
                    let mut socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error)
                                if error.kind() == io::ErrorKind::WouldBlock
                                    && Instant::now() < until =>
                            {
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!(
                                "conditional static fixture did not accept a request: {error}"
                            ),
                        }
                    };
                    socket.set_nonblocking(false).unwrap();
                    serve(&mut socket).unwrap();
                }
            });
            for (method, fields, code, expected, content_range) in requests.drain(..) {
                let mut socket = TcpStream::connect(address).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                write!(
                    socket,
                    "{method} /site/one.mp4 HTTP/1.1\r\nHost: {address}\r\n{fields}\r\n"
                )
                .unwrap();
                let mut message = Vec::new();
                socket.read_to_end(&mut message).unwrap();
                let boundary = message.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let headers = std::str::from_utf8(&message[..boundary]).unwrap();
                assert!(
                    headers.starts_with(&format!("HTTP/1.1 {code} ")),
                    "{fields}: {headers}"
                );
                assert!(headers.contains(&format!("ETag: {current}\r\n")));
                assert_eq!(&message[boundary..], expected);
                if let Some(value) = content_range {
                    assert!(headers.contains(&format!("Content-Range: {value}\r\n")));
                } else {
                    assert!(!headers.contains("Content-Range: "));
                }
                if method == "HEAD" {
                    assert!(headers.contains("Content-Length: 10\r\n"));
                }
                if code == 206 {
                    assert!(headers.contains("Content-Type: video/mp4\r\n"));
                }
                if code == 304 {
                    assert!(!headers.contains("Content-Length:"));
                }
            }
        });
    }

    #[test]
    fn memory_and_spool_serve_the_same_exact_conditional_http_ranges() {
        let bodies = BTreeMap::from([
            ("index.html", b"portable preview fixture".as_slice()),
            ("one.mp4", b"abcdefghij".as_slice()),
            ("two.mp4", b"adjacent fixture".as_slice()),
        ]);
        let entries = bodies
            .iter()
            .map(|(&path, &bytes)| crate::artifacts::ArtifactEntry {
                path: path.to_owned(),
                blob: crate::object::blob_id(bytes).to_string(),
                bytes: bytes.len() as u64,
                mode: 1,
            })
            .collect::<Vec<_>>();
        let id = crate::artifacts::identity(&entries).unwrap();
        let artifact = Artifact {
            id: id.to_string(),
            entries,
        };
        let memory = StaticSite {
            artifact: id,
            files: bodies
                .iter()
                .map(|(&path, &bytes)| {
                    (
                        format!("site/{path}"),
                        StaticAsset {
                            id: crate::object::blob_id(bytes),
                            storage: StaticBody::Inline(bytes.to_vec()),
                        },
                    )
                })
                .collect(),
        };
        exchange(|stream| memory.respond(stream));
        let (mut spool, _, _) = SpooledStaticSite::compose_archived(
            [("site".to_owned(), id)],
            128,
            |_| Ok(artifact.clone()),
            |_, entry, writer| {
                let bytes = bodies[entry.path.as_str()];
                assert_eq!(crate::object::blob_id(bytes).to_string(), entry.blob);
                writer.write_all(bytes)
            },
        )
        .unwrap();
        exchange(|stream| spool.respond(stream));
    }
}
