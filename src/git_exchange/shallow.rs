//! Complete an admitted shallow branch without fetching or approximating
//! missing parents. The donor must contain the exact Git object graph.

use super::*;
use std::io::{BufReader, Read};

pub fn import_shallow_from_donor(
    shallow: &Path,
    donor: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    checkout: bool,
    preserve_signed: bool,
    large_blob_budget: Option<u64>,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let source = open_local_for(shallow, true)?;
    let donor = open_local(donor)?;
    if donor.object_hash() != source.object_hash() {
        return Err(invalid(
            "shallow source and complete donor use different Git object formats",
        ));
    }
    let boundary = boundary_seal(&source)?;
    // With no explicit branch, select the shallow worktree's own attached
    // HEAD, not the donor's active branch or a guessed replacement ref.
    let selected = match branch {
        Some(branch) => branch.clone(),
        None => attached(&source)?,
    };
    let limits = ImportLimits {
        preserve_signed,
        large_blob_budget,
        ..NORMAL_IMPORT
    };
    crate::bundle::restore_new(
        into,
        |target| {
            let report = import_resolved(
                donor,
                target,
                ImportSettings {
                    limits,
                    checkout,
                    precreated: true,
                },
                |_| read_selected_source_refs(&source, Some(&selected)),
                || {
                    let head_unchanged = branch.is_some() || attached(&source)? == selected;
                    if !head_unchanged || boundary_seal(&source)? != boundary {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Git shallow boundary or HEAD changed during import",
                        ));
                    }
                    Ok(())
                },
                || {},
            )?;
            Ok(report.0)
        },
        || {},
    )
}

fn attached(source: &gix::Repository) -> io::Result<BranchName> {
    let head = source
        .head_name()
        .map_err(git_err)?
        .ok_or_else(|| invalid("detached shallow Git HEAD requires an explicit branch"))?;
    utf8(head.as_bstr())?
        .strip_prefix("refs/heads/")
        .ok_or_else(|| invalid("shallow Git HEAD must select a local branch"))?
        .parse()
        .map_err(io::Error::other)
}

fn boundary_seal(repo: &gix::Repository) -> io::Result<ObjectId> {
    let mut input = BufReader::new(crate::io::open_regular_nofollow(
        &repo.git_dir().join("shallow"),
    )?);
    let mut sealed = blake3::Hasher::new_derive_key("ravel shallow Git boundary v1");
    let mut count = 0;
    let bytes = repo.object_hash().len_in_hex();
    let mut record = [0u8; 65];
    loop {
        if input.read(&mut record[..1])? == 0 {
            break;
        }
        input.read_exact(&mut record[1..=bytes])?;
        let raw = &record[..bytes];
        let id = GitId::from_hex(raw).map_err(git_err)?;
        if record[bytes] != b'\n' || id.to_string().as_bytes() != raw || count >= MAX_OBJECTS {
            return Err(invalid("invalid or oversized Git shallow boundary"));
        }
        sealed.update(&record[..=bytes]);
        count += 1;
    }
    if count == 0 {
        return Err(invalid("the provided source has no Git shallow boundary"));
    }
    Ok(ObjectId(*sealed.finalize().as_bytes()))
}
