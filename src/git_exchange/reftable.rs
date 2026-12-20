//! Authoritative ref capture for an explicitly approved Git reftable.
//! Git is used only to enumerate refs; Gitoxide still reads sealed objects.
use super::*;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, ChildStdout, Stdio},
};

pub(super) fn uses_reftable(repo: &gix::Repository) -> bool {
    repo.config_snapshot()
        .string("extensions.refStorage")
        .as_deref()
        == Some(gix::bstr::BStr::new("reftable"))
}

pub fn import_reftable(
    directory: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    let git = open_local(directory)?;
    import_reftable_with(directory, git, into, branch, options, None, || Ok(()))
}

pub(super) fn import_reftable_with(
    directory: &Path,
    git: gix::Repository,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
    partial_bodies: Option<PartialBodies<'_>>,
    verify_context: impl FnOnce() -> io::Result<()>,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let limits = options.limits()?;
    let admin = git_directory(directory)?;
    let config = check_admin(&admin)?;
    if git.git_dir() != admin || !uses_reftable(&git) {
        return Err(invalid(
            "expected the approved local Git reftable directory",
        ));
    }
    let exe = large_stream::absolute_git_executable()?;
    let algorithm = GitAlgorithm::from_hash(git.object_hash())?;
    let format = scalar(&exe, &admin, &["rev-parse", "--show-ref-format"])?;
    if format != "reftable" {
        return Err(invalid(
            "trusted Git cannot read this reftable reference format",
        ));
    }
    crate::bundle::restore_new(
        into,
        |target| {
            Ok(import_resolved(
                git,
                target,
                ImportSettings {
                    limits,
                    checkout: options.checkout,
                    precreated: true,
                    partial_bodies,
                },
                |_| {
                    // The explicit repository and config must be stable before
                    // reading refs, including for the pre-publication reread.
                    if check_admin(&admin)? != config {
                        return Err(changed("reftable configuration changed"));
                    }
                    select_refs(capture_refs(&exe, &admin, algorithm, branch)?, branch)
                },
                || {
                    if check_admin(&admin)? != config {
                        return Err(changed("reftable configuration changed before publication"));
                    }
                    verify_context()
                },
                || {},
            )?
            .0)
        },
        || {},
    )
}

pub(super) fn migrate_fresh_export(bare: &Path, expected: &SourceRefs) -> io::Result<()> {
    let exe = large_stream::absolute_git_executable()?;
    let status = large_stream::local_git(&exe, bare)
        .args(["refs", "migrate", "--ref-format=reftable", "--no-reflog"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(invalid(
            "trusted Git could not publish the private reftable layout",
        ));
    }
    check_admin(bare)?;
    if scalar(&exe, bare, &["rev-parse", "--show-ref-format"])? != "reftable"
        || capture_refs(&exe, bare, expected.algorithm, None)? != *expected
    {
        return Err(invalid(
            "reftable export did not preserve the exact Git refs",
        ));
    }
    Ok(())
}

fn check_admin(admin: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(admin)?.is_dir() {
        return Err(invalid("reftable administrative directory is not ordinary"));
    }
    match fs::symlink_metadata(admin.join("config.worktree")) {
        Ok(_) => return Err(invalid("reftable worktree configuration is unsupported")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    check_git_nodes(admin.join("reftable"), false)?;
    if !admin.join("reftable").is_dir() {
        return Err(invalid("approved Git repository has no reftable directory"));
    }
    let config = crate::io::read_bounded(
        crate::io::open_regular_nofollow(&admin.join("config"))?,
        1 << 20,
    )?;
    let parsed = gix::config::File::from_bytes_no_includes(
        &config,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(git_err)?;
    if parsed.sections_by_name("include").is_some()
        || parsed.sections_by_name("includeIf").is_some()
    {
        return Err(invalid(
            "reftable import does not open Git configuration includes",
        ));
    }
    if parsed.raw_value("extensions.refStorage").ok().as_deref()
        != Some(gix::bstr::BStr::new("reftable"))
    {
        return Err(invalid(
            "approved Git repository is not configured for reftable",
        ));
    }
    drop(parsed);
    Ok(config)
}

fn changed(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

struct Capture {
    child: Child,
    pipe: BufReader<ChildStdout>,
}

impl Capture {
    fn open(exe: &Path, dir: &Path, args: &[&str]) -> io::Result<Self> {
        let mut child = large_stream::local_git(exe, dir)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("missing Git reference stream"))?;
        Ok(Self {
            child,
            pipe: BufReader::new(stdout),
        })
    }

    fn finish(&mut self) -> io::Result<()> {
        let status = self.child.wait()?;
        if status.success() {
            Ok(())
        } else {
            Err(invalid(
                "trusted Git could not read the selected local refs",
            ))
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

const MAX_RECORD_BYTES: u64 = 16 << 10;

fn scalar(exe: &Path, dir: &Path, args: &[&str]) -> io::Result<String> {
    let mut capture = Capture::open(exe, dir, args)?;
    let mut raw = Vec::new();
    (&mut capture.pipe)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid("Git reference metadata exceeds its parsing budget"));
    }
    capture.finish()?;
    let raw = raw
        .strip_suffix(b"\n")
        .ok_or_else(|| invalid("missing Git reference metadata"))?;
    if raw.contains(&b'\n') || raw.contains(&0) {
        return Err(invalid("unexpected multiline Git reference metadata"));
    }
    utf8(raw.strip_suffix(b"\n").unwrap_or(raw)).map(ToOwned::to_owned)
}

fn attached(exe: &Path, dir: &Path) -> io::Result<BranchName> {
    scalar(
        exe,
        dir,
        &["symbolic-ref", "--no-recurse", "--quiet", "HEAD"],
    )?
    .strip_prefix("refs/heads/")
    .ok_or_else(|| invalid("reftable Git HEAD must select a local branch"))?
    .parse()
    .map_err(io::Error::other)
}

fn capture_refs(
    exe: &Path,
    dir: &Path,
    algorithm: GitAlgorithm,
    selected: Option<&BranchName>,
) -> io::Result<SourceRefs> {
    let head = selected.cloned().map_or_else(|| attached(exe, dir), Ok)?;
    let limit = format!("--count={}", MAX_REFS + 1);
    let mut capture = Capture::open(
        exe,
        dir,
        &[
            "for-each-ref",
            &limit,
            "--format=%(refname)%00%(objectname)%00%(symref)",
        ],
    )?;
    let mut result = SourceRefs {
        algorithm,
        head,
        branch: BTreeMap::new(),
        tag: BTreeMap::new(),
        ignored: 0,
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut capture.pipe)
            .take(MAX_RECORD_BYTES + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > MAX_RECORD_BYTES
            || result.branch.len() + result.tag.len() + result.ignored >= MAX_REFS
        {
            return Err(invalid(
                "Git reftable exceeds the reference count or parsing budget",
            ));
        }
        let record = line
            .strip_suffix(b"\n")
            .ok_or_else(|| invalid("truncated Git reftable record"))?;
        let mut fields = record
            .strip_suffix(b"\n")
            .unwrap_or(record)
            .split(|byte| *byte == 0);
        let (Some(name), Some(object), Some(symref), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid("invalid Git reftable record"));
        };
        let name = utf8(name)?;
        let (name, map) = if let Some(name) = name.strip_prefix("refs/heads/") {
            name.parse::<BranchName>().map_err(io::Error::other)?;
            (name, &mut result.branch)
        } else if let Some(name) = name.strip_prefix("refs/tags/") {
            name.parse::<TagName>().map_err(io::Error::other)?;
            (name, &mut result.tag)
        } else if name.starts_with("refs/replace/") {
            return Err(invalid("Git history replacement refs are unsupported"));
        } else {
            result.ignored += 1;
            continue;
        };
        let id = GitId::from_hex(object).map_err(git_err)?;
        if !symref.is_empty()
            || id.is_null()
            || GitAlgorithm::from_hash(id.kind())? != algorithm
            || map.insert(name.to_owned(), id).is_some()
        {
            return Err(invalid("symbolic, duplicate or invalid Git reftable ref"));
        }
    }
    capture.finish()?;
    if selected.is_none() {
        if attached(exe, dir)? != result.head {
            return Err(changed("reftable HEAD moved during capture"));
        }
        if !result.branch.contains_key(result.head.as_str()) {
            return Err(invalid("attached reftable HEAD is not a retained branch"));
        }
    }
    Ok(result)
}
