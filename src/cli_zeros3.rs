//! Explicit ZeroS3 command adapter; all native I/O still uses the S3 contract.
use serde::Deserialize;
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use url::{Host, Url};

const PROBE_LIMIT: u64 = 8192;
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Deserialize)]
struct Provider {
    endpoint: String,
    kind: String,
    implementation: String,
    core_s3_profile: u32,
}

fn local_endpoint(endpoint: &str) -> io::Result<Url> {
    let url = Url::parse(endpoint).map_err(|_| invalid("invalid ZeroS3 endpoint"))?;
    let local = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !local
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(invalid(
            "ZeroS3 command mode requires a literal loopback endpoint without credentials or a path; use remote s3 for other endpoints",
        ));
    }
    Ok(url)
}

fn check_profile(bytes: &[u8], exact: &Url) -> io::Result<()> {
    if bytes.len() as u64 > PROBE_LIMIT {
        return Err(invalid("ZeroS3 probe response exceeds its limit"));
    }
    let result: Provider = serde_json::from_slice(bytes)
        .map_err(|_| invalid("ZeroS3 probe did not return a valid local profile"))?;
    if result.kind != "zeros3"
        || result.implementation != "zeros3"
        || result.core_s3_profile != 1
        || local_endpoint(&result.endpoint)? != *exact
    {
        return Err(invalid(
            "ZeroS3 probe does not match the requested endpoint and core profile",
        ));
    }
    Ok(())
}

pub(super) fn probe(program: &Path, endpoint: &str, region: &str) -> io::Result<()> {
    let exact = local_endpoint(endpoint)?;
    for name in ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"] {
        if std::env::var(name).map_or(true, |value| value.is_empty()) {
            return Err(invalid(
                "set explicit AWS credentials before probing ZeroS3",
            ));
        }
    }
    let program = std::fs::canonicalize(program)?;
    if !std::fs::metadata(&program)?.is_file() {
        return Err(invalid("ZeroS3 program is not an ordinary executable file"));
    }
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new(program)
        .arg("probe")
        .arg("-endpoint")
        .arg(exact.as_str().trim_end_matches('/'))
        .arg("-region")
        .arg(region)
        .arg("-json")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone()?))
        // Never echo provider diagnostics that might contain credentials.
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let observed: io::Result<()> = (|| {
        loop {
            if output.metadata()?.len() > PROBE_LIMIT {
                return Err(invalid("ZeroS3 probe response exceeds its limit"));
            }
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                return Err(invalid(
                    "ZeroS3 probe failed; check the configured executable and endpoint",
                ));
            }
            if start.elapsed() >= PROBE_TIMEOUT {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "ZeroS3 probe timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    if observed.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    observed?;
    output.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    output.take(PROBE_LIMIT + 1).read_to_end(&mut bytes)?;
    check_profile(&bytes, &exact)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_matching_explicit_loopback_zero_profile() {
        let endpoint = local_endpoint("http://127.0.0.1:9000").unwrap();
        let profile = |reported, kind, version| {
            serde_json::to_vec(&serde_json::json!({
                "endpoint": reported,
                "kind": kind,
                "implementation": "zeros3",
                "core_s3_profile": version,
                "future_detail": 123
            }))
            .unwrap()
        };
        assert!(check_profile(&profile("http://127.0.0.1:9000/", "zeros3", 1), &endpoint).is_ok());
        for bad in [
            profile("http://127.0.0.1:9001", "zeros3", 1),
            profile("http://127.0.0.1:9000", "other", 1),
            profile("http://127.0.0.1:9000", "zeros3", 2),
            vec![b' '; PROBE_LIMIT as usize + 1],
        ] {
            assert!(check_profile(&bad, &endpoint).is_err());
        }
        for bad in [
            "http://example.test",
            "http://localhost",
            "http://127.0.0.1/bucket",
            "http://user@127.0.0.1",
            "http://127.0.0.1?x=y",
        ] {
            assert!(local_endpoint(bad).is_err());
        }
    }
}
