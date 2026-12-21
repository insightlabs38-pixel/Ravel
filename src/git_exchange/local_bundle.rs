//! Offline admission for complete and incremental Git bundles. Git installs
//! explicitly received packs into an isolated repository; the normal adapter
//! independently verifies and imports the selected exact logical graph.
use super::{
    GitAlgorithm, GitId, GitImport, GitImportOptions, ImportSettings, SourceRefs, git_err, invalid,
    large_stream,
};
use crate::refs::BranchName;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};

const DEFAULT_BUNDLE_BYTES: u64 = 512 << 20;
const MAX_HEADER: usize = 16 << 20;

#[derive(Debug, Serialize)]
pub struct GitBundleImport {
    pub selected_branch: String,
    pub exact_git_commit: String,
    pub bundle_bytes: u64,
    pub packed_objects: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prerequisites: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub base_bundles: Vec<GitBundleBase>,
    pub native: GitImport,
}

#[derive(Debug, Serialize)]
pub struct GitBundleRefSetImport {
    pub active_branch: String,
    pub branches: usize,
    pub tags: usize,
    pub bundle_bytes: u64,
    pub packed_objects: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prerequisites: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub base_bundles: Vec<GitBundleBase>,
    pub native: GitImport,
}

#[derive(Debug, Serialize)]
pub struct GitBundleBase {
    pub stored_bytes: u64,
    pub packed_objects: u32,
    pub prerequisites: Vec<String>,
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
    import_local_bundle_chain(source, &[], branch, expected, into, bundle_bytes, options)
}

/// Install explicitly supplied base bundles, oldest first, to fulfill an
/// incremental bundle's prerequisite history. Bases only supply objects;
/// their advertised refs never select roots or reach the native receiver.
pub fn import_local_bundle_chain(
    source: &Path,
    base_bundles: &[&Path],
    branch: &BranchName,
    expected: &str,
    into: &Path,
    bundle_bytes: Option<u64>,
    options: GitImportOptions,
) -> io::Result<GitBundleImport> {
    large_stream::supported_platform()?;
    let limits = options.limits()?;
    let pin = GitId::from_hex(expected.as_bytes()).map_err(git_err)?;
    let algorithm = GitAlgorithm::from_hash(pin.kind())?;
    if pin.is_null() || pin.to_string() != expected {
        return Err(invalid(
            "the expected Git bundle Commit must be a complete nonzero ID",
        ));
    }
    let advertised = format!("refs/heads/{}", branch.as_str());
    let prepared = prepare_chain(
        source,
        base_bundles,
        into,
        bundle_bytes,
        algorithm,
        limits.objects,
        |mut git| {
            let output = git
                .args(["bundle", "list-heads", "input.bundle", &advertised])
                .stdin(Stdio::null())
                .output()?;
            if !output.status.success()
                || output.stdout != format!("{pin} {advertised}\n").as_bytes()
            {
                return Err(invalid(
                    "the nominated Git bundle branch does not match the expected Commit",
                ));
            }
            Ok(())
        },
    )?;
    let git = super::open_local(prepared.scratch.path())?;
    let native =
        super::direct_pin::import_pinned_from_open_git(git, into, pin, options, || Ok(()))?;
    Ok(GitBundleImport {
        selected_branch: branch.as_str().into(),
        exact_git_commit: pin.to_string(),
        bundle_bytes: prepared.stored_bytes,
        packed_objects: prepared.envelope.objects,
        prerequisites: prepared.envelope.prerequisite_strings(),
        base_bundles: prepared.bases,
        native,
    })
}

/// Restore exactly the independently reviewed head, branches, and tags
/// advertised by the final offline capsule. Base refs never choose roots.
pub fn import_local_bundle_ref_set(
    source: &Path,
    base_bundles: &[&Path],
    manifest: &Path,
    into: &Path,
    bundle_bytes: Option<u64>,
    options: GitImportOptions,
) -> io::Result<GitBundleRefSetImport> {
    large_stream::supported_platform()?;
    let limits = options.limits()?;
    let roots = super::ref_set::read_pins_without_config(manifest, limits.refs)?;
    let prepared = prepare_chain(
        source,
        base_bundles,
        into,
        bundle_bytes,
        roots.algorithm,
        limits.objects,
        |git| verify_advertised_ref_set(git, &roots),
    )?;
    let git = super::open_local(prepared.scratch.path())?;
    let active_branch = roots.head.as_str().to_owned();
    let branches = roots.branch.len();
    let tags = roots.tag.len();
    let native = crate::bundle::restore_new(
        into,
        |target| {
            Ok(super::import_resolved(
                git,
                target,
                ImportSettings {
                    limits,
                    checkout: options.checkout,
                    precreated: true,
                    partial_bodies: None,
                },
                |_| Ok((roots.clone(), 0)),
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )?;
    Ok(GitBundleRefSetImport {
        active_branch,
        branches,
        tags,
        bundle_bytes: prepared.stored_bytes,
        packed_objects: prepared.envelope.objects,
        prerequisites: prepared.envelope.prerequisite_strings(),
        base_bundles: prepared.bases,
        native,
    })
}

fn verify_advertised_ref_set(mut git: Command, roots: &SourceRefs) -> io::Result<()> {
    let expected: BTreeMap<_, _> = roots
        .branch
        .iter()
        .map(|(name, id)| (format!("refs/heads/{name}"), *id))
        .chain(
            roots
                .tag
                .iter()
                .map(|(name, id)| (format!("refs/tags/{name}"), *id)),
        )
        .collect();
    // The file is a bounded, already checked private capsule. Asking for
    // all advertised names keeps this independent of an OS argument limit.
    let listed = git
        .args(["bundle", "list-heads", "input.bundle"])
        .stdin(Stdio::null())
        .output()?;
    if !listed.status.success() || listed.stdout.len() > MAX_HEADER {
        return Err(invalid(
            "could not read the final Git bundle advertisements",
        ));
    }
    let mut found = BTreeSet::new();
    for line in listed
        .stdout
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let (hex, raw_name) = line.split_at(
            line.iter()
                .position(|&b| b == b' ')
                .ok_or_else(|| invalid("Git bundle advertisement lacks a ref name"))?,
        );
        let Some(name) = std::str::from_utf8(&raw_name[1..]).ok() else {
            continue;
        };
        let Some(id) = expected.get(name) else {
            continue;
        };
        if hex != id.to_string().as_bytes() || !found.insert(name) {
            return Err(invalid(
                "selected Git bundle ref disagrees with its exact reviewed object",
            ));
        }
    }
    if found.len() != expected.len() {
        return Err(invalid(
            "one or more reviewed Git refs are absent from the final bundle",
        ));
    }
    Ok(())
}

struct PreparedChain {
    scratch: tempfile::TempDir,
    stored_bytes: u64,
    envelope: Envelope,
    bases: Vec<GitBundleBase>,
}

fn prepare_chain(
    source: &Path,
    base_bundles: &[&Path],
    into: &Path,
    bundle_bytes: Option<u64>,
    algorithm: GitAlgorithm,
    object_budget: usize,
    check_advertisements: impl FnOnce(Command) -> io::Result<()>,
) -> io::Result<PreparedChain> {
    if base_bundles.len() > 64 {
        return Err(invalid(
            "local Git bundle import supports at most 64 explicit bases",
        ));
    }
    let mut stored_left = bundle_bytes.unwrap_or(DEFAULT_BUNDLE_BYTES);
    if stored_left == u64::MAX {
        return Err(invalid(
            "local Git bundle exceeds its stored-byte admission",
        ));
    }
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if fs::symlink_metadata(into).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Git bundle import destination already exists",
        ));
    }
    // Admit the aggregate stored size using no-follow open handles before
    // copying or asking Git to index any of the supplied packs.
    let incoming_file = BundleInput::open(source, &mut stored_left)?;
    let base_inputs = base_bundles
        .iter()
        .map(|source| BundleInput::open(source, &mut stored_left))
        .collect::<io::Result<Vec<_>>>()?;
    let scratch = tempfile::Builder::new()
        .prefix(".ravel-git-bundle-")
        .tempdir_in(parent)?;
    let packed = scratch.path().join("input.bundle");
    let copied = incoming_file.copy_into(&packed)?;
    let incoming = inspect_header(&packed, algorithm, object_budget)?;
    if base_bundles.is_empty() && !incoming.prerequisites.is_empty() {
        return Err(invalid(
            "incremental Git bundle requires prerequisite history from explicit --base-bundle files",
        ));
    }
    super::borrowed::setup_view(scratch.path(), algorithm)?;
    let executable = large_stream::absolute_git_executable()?;
    let git = || large_stream::local_git(&executable, scratch.path());
    check_advertisements(git())?;
    let mut remaining_objects = object_budget - incoming.objects as usize;
    let mut supplied = Vec::with_capacity(base_bundles.len());
    let base = scratch.path().join("base.bundle");
    for input in base_inputs {
        let stored_bytes = input.copy_into(&base)?;
        let envelope = inspect_header(&base, algorithm, remaining_objects)?;
        install_bundle(&git, scratch.path(), "base.bundle", &envelope)?;
        remaining_objects -= envelope.objects as usize;
        supplied.push(GitBundleBase {
            stored_bytes,
            packed_objects: envelope.objects,
            prerequisites: envelope.prerequisite_strings(),
        });
        fs::remove_file(&base)?;
    }
    install_bundle(&git, scratch.path(), "input.bundle", &incoming)?;
    fs::remove_file(packed)?;
    Ok(PreparedChain {
        scratch,
        stored_bytes: copied,
        envelope: incoming,
        bases: supplied,
    })
}

struct BundleInput {
    file: fs::File,
    length: u64,
}

impl BundleInput {
    fn open(path: &Path, remaining: &mut u64) -> io::Result<Self> {
        let file = crate::io::open_regular_nofollow(path)?;
        let length = file.metadata()?.len();
        if length == 0 || length > *remaining {
            return Err(invalid(
                "local Git bundle chain exceeds its stored-byte admission",
            ));
        }
        *remaining -= length;
        Ok(Self { file, length })
    }

    fn copy_into(mut self, destination: &Path) -> io::Result<u64> {
        let mut output = fs::File::create_new(destination)?;
        let copied = io::copy(&mut (&mut self.file).take(self.length), &mut output)?;
        if copied != self.length || self.file.read(&mut [0])? != 0 {
            return Err(invalid(
                "Git bundle size changed while making a bounded private source",
            ));
        }
        output.flush()?;
        Ok(copied)
    }
}

struct Envelope {
    objects: u32,
    prerequisites: BTreeSet<GitId>,
}

impl Envelope {
    fn prerequisite_strings(&self) -> Vec<String> {
        self.prerequisites.iter().map(ToString::to_string).collect()
    }
}

fn install_bundle(
    git: &impl Fn() -> Command,
    scratch: &Path,
    filename: &str,
    envelope: &Envelope,
) -> io::Result<()> {
    if !envelope.prerequisites.is_empty() {
        // Git receives only private refs over exactly the prerequisite IDs
        // explicitly verified to exist as Commits; never donor ref names.
        let repo = super::open_local(scratch)?;
        let anchors = scratch.join("refs/heads/bundle-prerequisites");
        fs::create_dir(&anchors)?;
        for (i, pin) in envelope.prerequisites.iter().enumerate() {
            let header = repo.find_header(*pin).map_err(|_| {
                invalid("Git bundle prerequisite history is absent from the supplied bases")
            })?;
            if header.kind() != super::GitKind::Commit {
                return Err(invalid("Git bundle prerequisite is not a Commit"));
            }
            fs::write(anchors.join(i.to_string()), format!("{pin}\n"))?;
        }
    }
    let check = git()
        .args(["bundle", "verify", "--quiet", filename])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !check.success() {
        return Err(invalid(
            "Git refuses the bundle or its supplied prerequisite history",
        ));
    }
    let install = git()
        .args([
            "-c",
            "pack.threads=1",
            "-c",
            "core.deltaBaseCacheLimit=64m",
            "bundle",
            "unbundle",
            filename,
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
    if !envelope.prerequisites.is_empty() {
        fs::remove_dir_all(scratch.join("refs/heads/bundle-prerequisites"))?;
    }
    Ok(())
}

fn inspect_header(path: &Path, algorithm: GitAlgorithm, budget: usize) -> io::Result<Envelope> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut header = Vec::new();
    let mut header_bytes = 0;
    let mut format = None;
    let mut prerequisites = BTreeSet::new();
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
            let end = header[1..]
                .iter()
                .position(|b| matches!(*b, b' ' | b'\n'))
                .ok_or_else(|| invalid("Git bundle prerequisite has no exact object ID"))?;
            let id = &header[1..1 + end];
            let parsed = GitId::from_hex(id).map_err(git_err)?;
            if parsed.is_null()
                || parsed.kind() != algorithm.hash()
                || parsed.to_string().as_bytes() != id
                || !prerequisites.insert(parsed)
                || prerequisites.len() > budget
            {
                return Err(invalid(
                    "Git bundle prerequisite is invalid or exceeds its object budget",
                ));
            }
        } else if header.starts_with(b"@") {
            let capability = match header.as_slice() {
                b"@object-format=sha1\n" => GitAlgorithm::Sha1,
                b"@object-format=sha256\n" => GitAlgorithm::Sha256,
                _ => {
                    return Err(invalid(
                        "unsupported Git bundle capability for local import",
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
    if count == 0 || count as usize > budget {
        return Err(invalid(
            "Git bundle pack count exceeds the typed object budget or is empty",
        ));
    }
    Ok(Envelope {
        objects: count,
        prerequisites,
    })
}
