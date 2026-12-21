//! Offline container admission for complete Git bundles. Git handles its
//! bundle envelope and pack installation; the normal gix adapter verifies
//! and imports all selected logical objects from the disposable store.
use super::{GitAlgorithm, GitId, GitImport, GitImportOptions, git_err, invalid, large_stream};
use crate::refs::BranchName;
use serde::Serialize;
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::Stdio,
};

const DEFAULT_BUNDLE_BYTES: u64 = 512 << 20;
const MAX_HEADER: usize = 16 << 20;

#[derive(Debug, Serialize)]
pub struct GitBundleImport {
    pub selected_branch: String,
    pub exact_git_commit: String,
    pub bundle_bytes: u64,
    pub packed_objects: u32,
    pub native: GitImport,
}

/// Import one independently pinned branch out of a complete local bundle.
/// No state from the donor's original repository or Git configuration is used.
pub fn import_local_bundle(
    source: &Path,
    branch: &BranchName,
    expected: &str,
    into: &Path,
    bundle_bytes: Option<u64>,
    options: GitImportOptions,
) -> io::Result<GitBundleImport> {
    large_stream::supported_platform()?;
    options.limits()?;
    let pin = GitId::from_hex(expected.as_bytes()).map_err(git_err)?;
    let algorithm = GitAlgorithm::from_hash(pin.kind())?;
    let before = crate::io::open_regular_nofollow(source)?;
    let admitted = bundle_bytes.unwrap_or(DEFAULT_BUNDLE_BYTES);
    let length = before.metadata()?.len();
    if length == 0 || length > admitted || admitted == u64::MAX {
        return Err(invalid(
            "local Git bundle exceeds its stored-byte admission",
        ));
    }
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let scratch = tempfile::Builder::new()
        .prefix(".ravel-git-bundle-")
        .tempdir_in(parent)?;
    let packed = scratch.path().join("input.bundle");
    let mut file = fs::File::create_new(&packed)?;
    let copied = io::copy(&mut before.take(admitted + 1), &mut file)?;
    if copied != length {
        return Err(invalid(
            "Git bundle size changed while making a bounded private source",
        ));
    }
    file.flush()?;
    drop(file);
    let object_count = inspect_header(&packed, algorithm, options.object_budget)?;
    super::borrowed::setup_view(scratch.path(), algorithm)?;
    let executable = large_stream::absolute_git_executable()?;
    let git = || large_stream::local_git(&executable, scratch.path());
    let advertised = format!("refs/heads/{}", branch.as_str());
    let output = git()
        .args(["bundle", "list-heads", "input.bundle", &advertised])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() || output.stdout != format!("{pin} {advertised}\n").as_bytes() {
        return Err(invalid(
            "the nominated Git bundle branch does not match the expected Commit",
        ));
    }
    let check = git()
        .args(["bundle", "verify", "--quiet", "input.bundle"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !check.success() {
        return Err(invalid("Git refuses this standalone complete bundle"));
    }
    // Keep Git's pack indexing in the private repository and never install its
    // advertised refs. There is no protocol, checkout, or upstream to consult.
    let install = git()
        .args([
            "-c",
            "pack.threads=1",
            "-c",
            "core.deltaBaseCacheLimit=64m",
            "bundle",
            "unbundle",
            "input.bundle",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !install.success() {
        return Err(invalid(
            "trusted local Git could not install the verified bundle pack",
        ));
    }
    fs::remove_file(packed)?;
    let git = super::open_local(scratch.path())?;
    let native =
        super::direct_pin::import_pinned_from_open_git(git, into, pin, options, || Ok(()))?;
    Ok(GitBundleImport {
        selected_branch: branch.as_str().into(),
        exact_git_commit: pin.to_string(),
        bundle_bytes: copied,
        packed_objects: object_count,
        native,
    })
}

fn inspect_header(path: &Path, algorithm: GitAlgorithm, budget: Option<usize>) -> io::Result<u32> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut header = Vec::new();
    let mut header_bytes = 0;
    let mut format = None;
    let mut first = true;
    let mut v2 = false;
    loop {
        header.clear();
        let max = MAX_HEADER - header_bytes;
        let read = reader
            .by_ref()
            .take(max as u64 + 1)
            .read_until(b'\n', &mut header)?;
        if read == 0 || read > max || header.last() != Some(&b'\n') {
            return Err(invalid(
                "Git bundle header is incomplete or exceeds its bound",
            ));
        }
        header_bytes += read;
        if first {
            first = false;
            v2 = header == b"# v2 git bundle\n";
            if !v2 && header != b"# v3 git bundle\n" {
                return Err(invalid("unsupported standalone Git bundle version"));
            }
        } else if header == b"\n" {
            break;
        } else if header.starts_with(b"-") {
            return Err(invalid(
                "incremental Git bundle requires prerequisite history",
            ));
        } else if header.starts_with(b"@") {
            let capability = match header.as_slice() {
                b"@object-format=sha1\n" => GitAlgorithm::Sha1,
                b"@object-format=sha256\n" => GitAlgorithm::Sha256,
                _ => {
                    return Err(invalid(
                        "unsupported Git bundle capability for complete import",
                    ));
                }
            };
            if v2 || format.replace(capability).is_some() {
                return Err(invalid("duplicate or misplaced Git bundle object format"));
            }
        }
    }
    if format.unwrap_or(GitAlgorithm::Sha1) != algorithm {
        return Err(invalid(
            "Git bundle hash format differs from the expected Commit",
        ));
    }
    let mut pack = [0; 12];
    reader.read_exact(&mut pack)?;
    let (_, count) = gix::odb::pack::data::header::decode(&pack).map_err(git_err)?;
    if count == 0 || count as usize > crate::verify::graph_budget(budget)? {
        return Err(invalid(
            "Git bundle pack count exceeds the typed object budget or is empty",
        ));
    }
    Ok(count)
}
