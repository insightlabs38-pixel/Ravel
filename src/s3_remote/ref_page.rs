//! Keyset pages over a named reference namespace. S3-compatible listings
//! need not arrive in lexical order; retain only the lowest k+1 names.
use super::*;
use std::collections::BTreeSet;

pub struct S3RefPage {
    pub heads: Vec<(BranchName, ObjectId)>,
    pub next_after: Option<BranchName>,
}

impl S3Remote {
    /// Page through repository branches, or through the branches of one
    /// named Project. A scope selects descendants of a branch prefix (as
    /// complete slash-separated components). It never selects siblings.
    pub fn ref_page(
        &self,
        project: Option<Uuid>,
        scope: Option<&BranchName>,
        after: Option<&BranchName>,
        limit: usize,
    ) -> io::Result<S3RefPage> {
        if !(1..=1024).contains(&limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "S3 ref page size must be in 1..=1024",
            ));
        }
        if project.is_some_and(|id| id.is_nil()) {
            return Err(invalid("S3 Project listing requires a non-nil Project ID"));
        }
        let base = self.transport.key(&match project {
            Some(id) => format!("projects/{id}/refs"),
            None => "refs".into(),
        })?;
        let listing = match scope {
            Some(scope) => {
                Key::parse(format!("{base}/{}", scope.as_str())).map_err(io::Error::other)?
            }
            None => base.clone(),
        };
        let under_scope = |name: &str| {
            scope.is_none_or(|scope| {
                name.strip_prefix(scope.as_str())
                    .is_some_and(|suffix| suffix.starts_with('/'))
            })
        };
        if after.is_some_and(|name| !under_scope(name.as_str())) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cursor is outside S3 ref scope",
            ));
        }

        let mut names = self.transport.runtime.block_on(async {
            let mut found = BTreeSet::new();
            let mut stream = self.transport.store.list(Some(&listing));
            while let Some(record) = stream.next().await {
                let key = record.map_err(provider)?.location;
                let name = key
                    .as_ref()
                    .strip_prefix(base.as_ref())
                    .and_then(|value| value.strip_prefix('/'))
                    .ok_or_else(|| invalid("S3 listed ref outside its namespace"))?;
                // Some providers can include the prefix key itself. An exact
                // branch named 'release' is not in the 'release/' partition.
                if scope.is_some_and(|scope| name == scope.as_str()) {
                    continue;
                }
                if !under_scope(name) {
                    return Err(invalid("S3 listed ref outside its requested scope"));
                }
                let name = name.parse::<BranchName>().map_err(io::Error::other)?;
                if after.is_none_or(|cursor| name.as_str() > cursor.as_str()) {
                    keep_smallest(&mut found, name.as_str(), limit + 1);
                }
            }
            found
                .into_iter()
                .map(|name| name.parse::<BranchName>().map_err(io::Error::other))
                .collect::<io::Result<Vec<_>>>()
        })?;
        let next_after = if names.len() > limit {
            names.pop();
            names.last().cloned()
        } else {
            None
        };
        // The continuation follows candidate names, not the returned rows:
        // concurrent removal of the very last candidate must not stall it.
        let heads = match project {
            Some(project) => self.resolve_project_refs(project, &names)?,
            None => self.resolve_listed_refs(names, TRANSFER_BATCH_OBJECTS)?,
        };
        Ok(S3RefPage { heads, next_after })
    }
}

fn keep_smallest(retained: &mut BTreeSet<String>, name: &str, capacity: usize) {
    if retained.len() < capacity || retained.last().is_some_and(|last| name < last.as_str()) {
        retained.insert(name.to_owned());
        if retained.len() > capacity {
            retained.pop_last();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lexicographic_window_is_bounded_even_with_unordered_duplicate_listing() {
        use super::*;
        let mut window = BTreeSet::new();
        for item in ["g", "d/f", "d-foo", "d", "a", "d-foo", "a", "b", "k"] {
            keep_smallest(&mut window, item, 4);
            assert!(window.len() <= 4);
        }
        assert_eq!(
            window.into_iter().collect::<Vec<_>>(),
            ["a", "b", "d", "d-foo"]
        );
    }
}
