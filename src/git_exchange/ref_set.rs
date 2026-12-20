//! Restore a reviewed set of Git roots without discovering current source refs.
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefSet {
    schema: u8,
    algorithm: String,
    head: String,
    branches: Vec<NamedPin>,
    #[serde(default)]
    tags: Vec<NamedPin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedPin {
    name: String,
    oid: String,
}

// A complete set of normal-sized names plus SHA-256 IDs fits this envelope.
// The object walk keeps its independent ordinary import budgets.
const MAX_REF_SET_BYTES: u64 = 16 << 20;

/// Import exactly the branches and tags named in an explicit local manifest.
/// Neither HEAD nor any currently advertised source ref is consulted.
pub fn import_pinned_ref_set(
    source: &Path,
    into: &Path,
    manifest: &Path,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    large_stream::supported_platform()?;
    let limits = options.limits()?;
    let git = open_local(source)?;
    let algorithm = GitAlgorithm::from_hash(git.object_hash())?;
    let selected = read_pins(manifest, algorithm)?;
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
                    partial_bodies: None,
                },
                |_| Ok((selected.clone(), 0)),
                || Ok(()),
                || {},
            )?
            .0)
        },
        || {},
    )
}

pub(super) fn read_pins(manifest: &Path, algorithm: GitAlgorithm) -> io::Result<SourceRefs> {
    let input = crate::io::open_regular_nofollow(manifest)?;
    let bytes = crate::io::read_bounded(input, MAX_REF_SET_BYTES)?;
    let pins: RefSet = serde_json::from_slice(&bytes).map_err(git_err)?;
    if pins.schema != 1 || pins.algorithm != algorithm.name() {
        return Err(invalid(
            "Git ref-set schema or source algorithm does not match",
        ));
    }
    if pins.branches.len() + pins.tags.len() > MAX_REFS {
        return Err(invalid("Git ref-set exceeds the selected ref budget"));
    }
    let pin = |value: &str| {
        let id = GitId::from_hex(value.as_bytes()).map_err(git_err)?;
        if id.is_null() || id.kind() != algorithm.hash() || id.to_string() != value {
            return Err(invalid("Git ref-set requires a full canonical object ID"));
        }
        Ok(id)
    };
    let head: BranchName = pins.head.parse().map_err(io::Error::other)?;
    let mut branch = BTreeMap::new();
    let mut tag = BTreeMap::new();
    for item in pins.branches {
        item.name.parse::<BranchName>().map_err(io::Error::other)?;
        if branch.insert(item.name, pin(&item.oid)?).is_some() {
            return Err(invalid("duplicate branch in Git ref-set"));
        }
    }
    for item in pins.tags {
        item.name.parse::<TagName>().map_err(io::Error::other)?;
        if tag.insert(item.name, pin(&item.oid)?).is_some() {
            return Err(invalid("duplicate tag in Git ref-set"));
        }
    }
    check_portable_names(&branch)?;
    check_portable_names(&tag)?;
    if !branch.contains_key(head.as_str()) {
        return Err(invalid("Git ref-set HEAD must name one of its branches"));
    }
    Ok(SourceRefs {
        algorithm,
        head,
        branch,
        tag,
        ignored: 0,
    })
}

// A snapshot must be publishable on case-insensitive filesystems and cannot
// encode both a loose ref and a directory at the same path.
fn check_portable_names(names: &BTreeMap<String, GitId>) -> io::Result<()> {
    // Compare sorted component paths so sibling names such as "a-1" do not
    // separate a file "a" from a descendant "a/z". Adjacent pairs suffice
    // because every shared case-folded directory is contiguous in this order.
    let mut sorted: Vec<_> = names
        .keys()
        .map(|name| (name.to_ascii_lowercase(), name.as_str()))
        .collect();
    sorted.sort_unstable_by(|a, b| a.0.split('/').cmp(b.0.split('/')));
    for pair in sorted.windows(2) {
        let mut shares_all = true;
        for (left, right) in pair[0].1.split('/').zip(pair[1].1.split('/')) {
            if !left.eq_ignore_ascii_case(right) {
                shares_all = false;
                break;
            }
            if left != right {
                return Err(invalid(
                    "Git ref-set contains conflicting portable ref paths",
                ));
            }
        }
        if shares_all {
            return Err(invalid(
                "Git ref-set contains conflicting portable ref paths",
            ));
        }
    }
    Ok(())
}
