//! Capture named Git refs and restore pinned roots without following mutable names.
use super::*;
use serde::Deserialize;

#[derive(Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RefSet {
    schema: u8,
    algorithm: String,
    head: String,
    branches: Vec<NamedPin>,
    #[serde(default)]
    tags: Vec<NamedPin>,
}

#[derive(Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct NamedPin {
    name: String,
    oid: String,
}

// A complete set of normal-sized names plus SHA-256 IDs fits this envelope.
// The object walk keeps its independent ordinary import budgets.
const MAX_REF_SET_BYTES: u64 = 16 << 20;

/// Read explicit branch/tag targets without loading their object bodies.
pub fn capture_ref_set(
    source: &Path,
    head: &BranchName,
    branches: &[BranchName],
    tags: &[TagName],
) -> io::Result<RefSet> {
    capture_ref_set_with_reftable(source, head, branches, tags, false)
}

pub fn capture_ref_set_with_reftable(
    source: &Path,
    head: &BranchName,
    branches: &[BranchName],
    tags: &[TagName],
    approved_reftable: bool,
) -> io::Result<RefSet> {
    let git = open_local_layout(source, shallow::Layout::Optional, true)?;
    let table = reftable::uses_reftable(&git);
    if table != approved_reftable {
        return Err(invalid(if table {
            "capturing a Git reftable requires explicit --reftable approval"
        } else {
            "--reftable requires a Git reftable ref store"
        }));
    }
    let branch_names: BTreeSet<_> = branches.iter().map(BranchName::as_str).collect();
    let tag_names: BTreeSet<_> = tags.iter().map(TagName::as_str).collect();
    if branch_names.len() != branches.len() || tag_names.len() != tags.len() {
        return Err(invalid("duplicate requested Git branch or tag"));
    }
    let mut branch_names = branch_names;
    branch_names.insert(head.as_str());
    if branch_names.len() + tag_names.len() > MAX_REFS {
        return Err(invalid("Git ref-set exceeds the selected ref budget"));
    }
    let algorithm = GitAlgorithm::from_hash(git.object_hash())?;
    let table = if table {
        Some(reftable::SelectedRefs::open(source, &git)?)
    } else {
        None
    };
    let observe = || {
        let observed = table
            .as_ref()
            .map(|table| table.observe(algorithm, head, &branch_names, &tag_names))
            .transpose()?;
        let lookup = |namespace: &str, names: &BTreeSet<&str>| {
            let mut selected = BTreeMap::new();
            for name in names {
                let exact = format!("refs/{namespace}/{name}");
                let absent = || {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("selected local Git ref {exact} is absent"),
                    )
                };
                if let Some(observed) = &observed {
                    let map = if namespace == "heads" {
                        &observed.branch
                    } else {
                        &observed.tag
                    };
                    selected.insert((*name).to_owned(), *map.get(*name).ok_or_else(absent)?);
                } else {
                    let reference = git
                        .try_find_reference(exact.as_str())
                        .map_err(git_err)?
                        .ok_or_else(absent)?;
                    insert_ref(&mut selected, name, &reference)?;
                }
            }
            check_portable_names(&selected)?;
            Ok::<_, io::Error>(
                selected
                    .into_iter()
                    .map(|(name, id)| NamedPin {
                        name,
                        oid: id.to_string(),
                    })
                    .collect(),
            )
        };
        Ok::<_, io::Error>(RefSet {
            schema: 1,
            algorithm: algorithm.name().to_owned(),
            head: head.as_str().to_owned(),
            branches: lookup("heads", &branch_names)?,
            tags: lookup("tags", &tag_names)?,
        })
    };
    let snapshot = observe()?;
    if snapshot != observe()? {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "selected Git refs changed during manifest capture",
        ));
    }
    Ok(snapshot)
}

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
    let selected = read_pins(manifest, algorithm, limits.refs)?;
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

pub(super) fn read_pins(
    manifest: &Path,
    algorithm: GitAlgorithm,
    budget: usize,
) -> io::Result<SourceRefs> {
    validate_pins(read_manifest(manifest)?, algorithm, budget)
}

/// A reviewed manifest can select the algorithm for an isolated object view
/// without reading the shared clone's original configuration or refs.
pub(super) fn read_pins_without_config(manifest: &Path, budget: usize) -> io::Result<SourceRefs> {
    let pins = read_manifest(manifest)?;
    let algorithm = pins.algorithm.parse::<GitAlgorithm>()?;
    validate_pins(pins, algorithm, budget)
}

fn read_manifest(path: &Path) -> io::Result<RefSet> {
    let input = crate::io::open_regular_nofollow(path)?;
    let bytes = crate::io::read_bounded(input, MAX_REF_SET_BYTES)?;
    serde_json::from_slice(&bytes).map_err(git_err)
}

fn validate_pins(pins: RefSet, algorithm: GitAlgorithm, budget: usize) -> io::Result<SourceRefs> {
    if pins.schema != 1 || pins.algorithm != algorithm.name() {
        return Err(invalid(
            "Git ref-set schema or source algorithm does not match",
        ));
    }
    if pins.branches.len() + pins.tags.len() > budget {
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
    validate_portable_ref_paths(names.keys().map(String::as_str))
}

pub(super) fn validate_portable_ref_paths<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> io::Result<()> {
    // Compare sorted component paths so sibling names such as "a-1" do not
    // separate a file "a" from a descendant "a/z". Adjacent pairs suffice
    // because every shared case-folded directory is contiguous in this order.
    let mut sorted: Vec<_> = names
        .into_iter()
        .map(|name| (name.to_ascii_lowercase(), name))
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
