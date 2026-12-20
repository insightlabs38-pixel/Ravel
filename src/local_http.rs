//! The same origin and bounded bodyless request policy for all loopback routes.

#[derive(Default)]
pub(crate) struct LocalHeaders {
    seen_host: bool,
    seen_length: bool,
}

impl LocalHeaders {
    pub(crate) fn observe(&mut self, name: &str, value: &[u8], port: u16) -> bool {
        if !field_name(name)
            || value
                .iter()
                .copied()
                .any(|c| c < 32 && c != b'\t' || c == 127)
        {
            return false;
        }
        let value = value.trim_ascii();
        if name.eq_ignore_ascii_case("host") {
            if self.seen_host
                || !std::str::from_utf8(value).is_ok_and(|host| loopback_host(host, port))
            {
                return false;
            }
            self.seen_host = true;
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return false;
        } else if name.eq_ignore_ascii_case("content-length") {
            if self.seen_length || value.is_empty() || !value.iter().all(|&byte| byte == b'0') {
                return false;
            }
            self.seen_length = true;
        }
        true
    }

    pub(crate) fn finish(self) -> bool {
        self.seen_host
    }
}

fn loopback_host(authority: &str, port: u16) -> bool {
    let (host, suffix) = authority
        .split_once(':')
        .map_or((authority, None), |(host, suffix)| (host, Some(suffix)));
    (host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1")
        && suffix.is_none_or(|text| {
            !text.is_empty()
                && text.bytes().all(|byte| byte.is_ascii_digit())
                && text.parse::<u16>().ok() == Some(port)
        })
}

pub(crate) fn field_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

pub(crate) fn is_origin_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= 4096
        && !path
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b'\\' | b'#' | b' '))
}
