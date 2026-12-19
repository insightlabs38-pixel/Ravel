//! Exact positive compiler observations can only expand an advisory decision.
use crate::path::RepoPath;
use std::{collections::BTreeSet, io};

pub(super) const MAX_DEPFILE: usize = 256 << 10;
const MAX_PATHS: usize = 8192;

/// One compiler-emitted primary rule, with optional empty dependency rules.
/// Neither arbitrary Make recipes nor independent build rules are evidence.
pub(super) fn paths(bytes: &[u8]) -> io::Result<BTreeSet<RepoPath>> {
    if bytes.is_empty() || bytes.len() > MAX_DEPFILE {
        return Err(invalid("dependency file is outside its byte budget"));
    }
    let input = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let mut start = 0;
    let mut offset = 0;
    let mut primary: Option<BTreeSet<RepoPath>> = None;
    let mut phony = BTreeSet::new();
    for line in input.split_inclusive('\n') {
        offset += line.len();
        let continuation = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .is_some_and(|end| end.ends_with('\\'));
        if continuation {
            continue;
        }
        let rule = &input[start..offset];
        start = offset;
        let ordinary = rule
            .strip_suffix("\r\n")
            .or_else(|| rule.strip_suffix('\n'))
            .unwrap_or(rule);
        if ordinary.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            continue;
        }
        if rule.starts_with('\t') {
            return Err(invalid("make recipes are not compiler dependency evidence"));
        }
        let (target, body) = rule
            .split_once(':')
            .ok_or_else(|| invalid("compiler dependency rule does not contain a target"))?;
        let targets = parse_fields(target.as_bytes())?;
        let files = parse_fields(body.as_bytes())?;
        if let Some(paths) = &primary {
            if targets.len() != 1
                || !files.is_empty()
                || !paths.contains(&targets[0])
                || !phony.insert(targets[0].clone())
            {
                return Err(invalid(
                    "extra rule is not an empty primary dependency target",
                ));
            }
        } else {
            if targets.is_empty() || targets.len() > 16 || files.is_empty() {
                return Err(invalid(
                    "primary compiler rule needs 1–16 targets and observed inputs",
                ));
            }
            if targets.iter().collect::<BTreeSet<_>>().len() != targets.len() {
                return Err(invalid("duplicate compiler dependency target"));
            }
            primary = Some(files.into_iter().collect());
        }
    }
    if start != input.len() {
        return Err(invalid(
            "compiler dependency file has an unfinished continuation",
        ));
    }
    primary.ok_or_else(|| invalid("compiler dependency file has no primary rule"))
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
    fn accepts_multiple_compiler_targets_and_empty_rules_only_for_observed_headers() {
        let got = paths(
            b"out.o out.d: main.c \\\r\n dir/header\\ space.h\r\n\r\ndir/header\\ space.h:\r\n",
        )
        .unwrap();
        assert_eq!(
            got.iter().map(RepoPath::as_str).collect::<Vec<_>>(),
            ["dir/header space.h", "main.c"]
        );
        assert!(paths(b"out.o: main.c \\\n").is_err());
        assert!(paths(b"out.o: main.c\nmain.c: other.h\n").is_err());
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
            "out.o out.o: src.c",
            "out.o: src.c\nwrong.h:\n",
            "out.o: src.c\nsrc.c:\nsrc.c:\n",
            "out.o:",
            "out.o: src.c # an ambiguous token",
        ] {
            assert!(paths(input.as_bytes()).is_err(), "{input}");
        }
    }
}
