//! Exact positive compiler observations can only expand an advisory decision.
use crate::path::RepoPath;
use std::{collections::BTreeSet, io};

pub(super) const MAX_DEPFILE: usize = 256 << 10;
const MAX_PATHS: usize = 8192;

/// One ordinary relative Make dependency rule, as emitted by C -MMD without
/// phony-target generation. Reject a grammar we cannot interpret completely.
pub(super) fn paths(bytes: &[u8]) -> io::Result<BTreeSet<RepoPath>> {
    if bytes.is_empty() || bytes.len() > MAX_DEPFILE {
        return Err(invalid("dependency file is outside its byte budget"));
    }
    let input = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let (target, body) = input
        .split_once(':')
        .ok_or_else(|| invalid("dependency file does not contain one target"))?;
    let target = parse_fields(target.as_bytes())?;
    if target.len() != 1 {
        return Err(invalid("dependency file must describe one output target"));
    }
    let paths = parse_fields(body.as_bytes())?;
    if paths.is_empty() {
        return Err(invalid("dependency file has no observed inputs"));
    }
    Ok(paths.into_iter().collect())
}

fn parse_fields(input: &[u8]) -> io::Result<Vec<RepoPath>> {
    let mut tokens = Vec::new();
    let mut token = Vec::new();
    let mut bytes = input.iter().copied().peekable();
    let mut finished_line = false;
    let mut flush = |token: &mut Vec<u8>| -> io::Result<()> {
        if !token.is_empty() {
            if tokens.len() == MAX_PATHS {
                return Err(invalid("observed dependency count exceeds its bound"));
            }
            let path = std::str::from_utf8(token).map_err(io::Error::other)?;
            let path = path.strip_prefix("./").unwrap_or(path);
            tokens.push(path.parse().map_err(io::Error::other)?);
            token.clear();
        }
        Ok(())
    };
    while let Some(byte) = bytes.next() {
        if finished_line && !matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            return Err(invalid("extra rules cannot be used as dependency evidence"));
        }
        match byte {
            b' ' | b'\t' => flush(&mut token)?,
            b'\r' if bytes.peek() == Some(&b'\n') => (),
            b'\n' => {
                flush(&mut token)?;
                finished_line = true;
            }
            b'\\' => match bytes.next() {
                Some(b'\n') => flush(&mut token)?,
                Some(b'\r') if bytes.next() == Some(b'\n') => flush(&mut token)?,
                Some(escaped @ (b' ' | b'#')) => token.push(escaped),
                _ => return Err(invalid("unsupported Make dependency escape")),
            },
            b'$' if bytes.next() == Some(b'$') => token.push(b'$'),
            b':' | b'$' | b'#' | b'|' | 0..=31 | 127 => {
                return Err(invalid("unsupported Make dependency syntax"));
            }
            value => token.push(value),
        }
        if token.len() > 4098 {
            return Err(invalid("observed dependency path exceeds its bound"));
        }
    }
    flush(&mut token)?;
    Ok(tokens)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_relative_make_rule_with_escaped_spaces_and_continuations() {
        let got = paths(b"out.o: source.c ./shared/header\\ with\\ space.h \\\r\n  include/more.h escaped\\#name.h escaped$$dollar.h\r\n")
            .unwrap();
        assert_eq!(
            got.iter().map(RepoPath::as_str).collect::<Vec<_>>(),
            [
                "escaped#name.h",
                "escaped$dollar.h",
                "include/more.h",
                "shared/header with space.h",
                "source.c"
            ]
        );
    }

    #[test]
    fn unknown_grammars_cannot_authorize_a_partial_plan() {
        for input in [
            "out.o: src.c\nother.o: else.c\n",
            "out.o: ../other.c",
            "out.o: /absolute.c",
            "out.o: order.h | blocked.h",
            "out.o: bad$macro.h",
            "out.o: dir\\bad.h",
            "out.o headers.o: src.c",
            "out.o:",
            "out.o: src.c # an ambiguous token",
        ] {
            assert!(paths(input.as_bytes()).is_err(), "{input}");
        }
    }
}
