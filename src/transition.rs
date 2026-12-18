//! Pure, conservative file transition plans. These plans are not permission
//! to write; a future journal must bind and recheck actual worktree state.
use crate::{format::Mode, object::ObjectId, path::RepoPath};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub type Files = BTreeMap<RepoPath, (Mode, ObjectId)>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transition {
    Add {
        new: (Mode, ObjectId),
    },
    Remove {
        old: (Mode, ObjectId),
    },
    Replace {
        old: (Mode, ObjectId),
        new: (Mode, ObjectId),
    },
}

pub fn between(old: &Files, new: &Files) -> io::Result<Vec<(RepoPath, Transition)>> {
    let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    let mut folded = BTreeMap::new();
    let mut folded_bytes = 0usize;
    for path in &paths {
        let full = path.as_str();
        // Check directory component spellings too, not just complete paths.
        for end in full
            .match_indices('/')
            .map(|(n, _)| n)
            .chain(std::iter::once(full.len()))
        {
            let spelling = &full[..end];
            let key = crate::path::portable_spelling(spelling);
            match folded.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) if *entry.get() != spelling => {
                    return invalid("case-aliased worktree paths require explicit handling");
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    folded_bytes += entry.key().len() + 64;
                    if folded_bytes > 64 << 20 {
                        return invalid("worktree plan exceeds its path budget");
                    }
                    entry.insert(spelling);
                }
                _ => (),
            }
            if end != full.len() {
                let ancestor: RepoPath = spelling.parse().map_err(io::Error::other)?;
                if old.contains_key(&ancestor) || new.contains_key(&ancestor) {
                    return invalid("file/directory transitions require explicit handling");
                }
            }
        }
    }
    let mut output = Vec::new();
    for path in paths {
        let change = match (old.get(path).copied(), new.get(path).copied()) {
            (None, Some(new)) => {
                supported(new.0)?;
                Transition::Add { new }
            }
            (Some(old), None) => {
                supported(old.0)?;
                Transition::Remove { old }
            }
            (Some(old), Some(new)) if old != new => {
                supported(old.0)?;
                supported(new.0)?;
                Transition::Replace { old, new }
            }
            _ => continue,
        };
        output.push((path.clone(), change));
    }
    Ok(output)
}

fn supported(mode: Mode) -> io::Result<()> {
    if matches!(mode, Mode::File | Mode::Executable) {
        Ok(())
    } else {
        invalid("the initial transition planner supports regular-file changes only")
    }
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, why))
}

/// A conservative observation of one journal endpoint. "New" is only valid
/// for a verified entry linked to the operation's staged file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Missing,
    Old,
    New,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Forward {
    BackUpOld,
    InstallNew,
    Verified,
    Conflict,
}

/// Determine the only legal next step. A wrong type, unknown bytes, or
/// unexpected backup is never permission to overwrite or delete an entry.
pub fn roll_forward(step: &Transition, working: Endpoint, backup: Endpoint) -> Forward {
    use Endpoint::{Missing, New, Old};
    match (step, working, backup) {
        (Transition::Add { .. }, Missing, Missing) => Forward::InstallNew,
        (Transition::Add { .. }, New, Missing) => Forward::Verified,
        (Transition::Remove { .. } | Transition::Replace { .. }, Old, Missing) => {
            Forward::BackUpOld
        }
        (Transition::Remove { .. }, Missing, Old) | (Transition::Replace { .. }, New, Old) => {
            Forward::Verified
        }
        (Transition::Replace { .. }, Missing, Old) => Forward::InstallNew,
        _ => Forward::Conflict,
    }
}
