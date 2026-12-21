//! Bounded commit-DAG queries. Parent order is semantic; timestamps never
//! determine ancestry or which common ancestor is best.
use crate::{
    format::{Commit, Kind, MetadataObject},
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    refs::read_branch,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    workspace::active_branch,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
};

pub(crate) const WALK_NODES: usize = 100_000;
const WALK_EDGES: usize = 1_000_000;

/// Direction of a current checkout head relative to an exact pinned Commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadRelation {
    Pinned,
    Ahead,
    Behind,
    Diverged,
    Unborn,
}

impl HeadRelation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pinned => "at the pin",
            Self::Ahead => "ahead of the pin",
            Self::Behind => "behind the pin",
            Self::Diverged => "diverged from the pin",
            Self::Unborn => "no checkout Commit",
        }
    }
}

#[derive(Clone, Copy)]
pub struct HistoryQuery<'a> {
    pub start: Option<&'a Revision>,
    pub path: Option<&'a RepoPath>,
    pub all_parents: bool,
    pub limit: usize,
}

/// First-parent window: the next exact Commit is independent of ref movement.
pub struct HistoryPage {
    pub anchor: Option<ObjectId>,
    pub examined: usize,
    pub next_anchor: Option<ObjectId>,
    pub rows: Vec<(ObjectId, Commit)>,
}

impl Repository {
    pub fn history(&self, query: HistoryQuery<'_>) -> io::Result<Vec<(ObjectId, Commit)>> {
        let start = self.resolve_history_start(query.start)?;
        self.walk_history(start, query.path, query.all_parents, query.limit)
    }

    /// Bound examined first-parent Commits independently of matching rows.
    /// An empty filtered window can still return a continuation.
    pub fn history_page(
        &self,
        query: HistoryQuery<'_>,
        scan_limit: usize,
    ) -> io::Result<HistoryPage> {
        if query.all_parents || query.limit == 0 || !(1..WALK_NODES).contains(&scan_limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "history pages require first-parent mode and positive page limits below 100000",
            ));
        }
        let start = self.resolve_history_start(query.start)?;
        self.walk_history_window::<true>(start, query.path, false, query.limit, Some(scan_limit))
    }

    fn resolve_history_start(&self, start: Option<&Revision>) -> io::Result<Option<ObjectId>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let start = match start {
            Some(revision) => Some(resolve(self, &tx, revision)?),
            None => read_branch(&tx, &active_branch(&tx)?)?,
        };
        tx.commit().map_err(sql_error)?;
        Ok(start)
    }

    pub(crate) fn walk_history(
        &self,
        start: Option<ObjectId>,
        path: Option<&RepoPath>,
        all_parents: bool,
        limit: usize,
    ) -> io::Result<Vec<(ObjectId, Commit)>> {
        self.walk_history_impl::<true>(start, path, all_parents, limit)
    }

    fn walk_history_impl<const PREFETCH: bool>(
        &self,
        start: Option<ObjectId>,
        path: Option<&RepoPath>,
        all_parents: bool,
        limit: usize,
    ) -> io::Result<Vec<(ObjectId, Commit)>> {
        Ok(self
            .walk_history_window::<PREFETCH>(start, path, all_parents, limit, None)?
            .rows)
    }

    fn walk_history_window<const PREFETCH: bool>(
        &self,
        start: Option<ObjectId>,
        path: Option<&RepoPath>,
        all_parents: bool,
        limit: usize,
        scan_limit: Option<usize>,
    ) -> io::Result<HistoryPage> {
        if limit > 10_000 {
            return Err(limit_exceeded("log limit cannot exceed 10000"));
        }
        let mut pending: Vec<_> = start.into_iter().collect();
        let mut seen: HashSet<_> = pending.iter().copied().collect();
        let mut roots = HashMap::new();
        let mut paths = HashMap::new();
        let mut history = Vec::new();
        let mut prefetched = None;
        let mut edges = 0;
        let mut output = 0;
        let mut examined = 0;
        while history.len() < limit && scan_limit.is_none_or(|limit| examined < limit) {
            let Some(id) = pending.pop() else {
                break;
            };
            examined += 1;
            let commit = match prefetched.take() {
                Some((cached, commit)) if cached == id => commit,
                _ => load_commit(self, id)?,
            };
            let parents = if all_parents {
                &commit.parents[..]
            } else {
                commit.parents.get(..1).unwrap_or(&[])
            };
            edges += parents.len();
            if edges > WALK_EDGES {
                return Err(limit_exceeded("history exceeds parent edge budget"));
            }
            let include = if let Some(path) = path {
                let here = lookup(self, &mut paths, commit.root, path)?;
                if parents.is_empty() {
                    here.is_some()
                } else {
                    let mut differs = false;
                    // Only the first unseen parent will be visited next in
                    // this DFS. Keep that already verified Commit, not every
                    // parent message or an additional graph-wide cache.
                    let next = if PREFETCH {
                        parents.iter().find(|&p| !seen.contains(p))
                    } else {
                        None
                    };
                    for parent in parents {
                        let root = if let Some(root) = roots.get(parent) {
                            *root
                        } else {
                            if roots.len() >= WALK_NODES {
                                return Err(limit_exceeded("path history exceeds tree budget"));
                            }
                            let previous = load_commit(self, *parent)?;
                            let root = previous.root;
                            if Some(parent) == next {
                                prefetched = Some((*parent, previous));
                            }
                            roots.insert(*parent, root);
                            root
                        };
                        if here != lookup(self, &mut paths, root, path)? {
                            differs = true;
                            break;
                        }
                    }
                    differs
                }
            } else {
                true
            };
            if include {
                output += commit.message.len()
                    + commit.author.name.len()
                    + commit.author.email.len()
                    + commit.committer.name.len()
                    + commit.committer.email.len()
                    + commit.parents.len() * 32
                    + 64;
                if output > 64 << 20 {
                    return Err(limit_exceeded(
                        "log exceeds output limit; choose a smaller --limit",
                    ));
                }
            }
            for &parent in parents.iter().rev() {
                if !seen.contains(&parent) {
                    if seen.len() >= WALK_NODES {
                        return Err(limit_exceeded("history exceeds commit budget"));
                    }
                    seen.insert(parent);
                    pending.push(parent);
                }
            }
            if include {
                history.push((id, commit));
            }
        }
        Ok(HistoryPage {
            anchor: start,
            examined,
            next_anchor: pending.last().copied(),
            rows: history,
        })
    }

    /// Direction needs reachability, not a complete merge-base search.
    /// Alternate breadth-first frontiers so small movements are cheap in
    /// either direction. Every unique opened Commit is verified as metadata.
    pub(crate) fn head_relation(
        &self,
        pinned: ObjectId,
        head: Option<ObjectId>,
    ) -> io::Result<HeadRelation> {
        let Some(head) = head else {
            return Ok(HeadRelation::Unborn);
        };
        if head == pinned {
            return Ok(HeadRelation::Pinned);
        }
        let mut frontiers = [
            (
                VecDeque::from([head]),
                HashSet::from([head]),
                pinned,
                HeadRelation::Ahead,
            ),
            (
                VecDeque::from([pinned]),
                HashSet::from([pinned]),
                head,
                HeadRelation::Behind,
            ),
        ];
        let pinned_parents = load_commit(self, pinned)?.parents;
        let mut edges = pinned_parents.len();
        let mut parents = HashMap::from([(pinned, pinned_parents)]);
        let mut decoder = crate::pool::MetadataWalkDecoder::default();
        loop {
            let mut progressed = false;
            for (pending, seen, target, relation) in &mut frontiers {
                let Some(id) = pending.pop_front() else {
                    continue;
                };
                progressed = true;
                let capacity = parents.len() < WALK_NODES;
                let next = match parents.entry(id) {
                    std::collections::hash_map::Entry::Occupied(row) => row.into_mut(),
                    std::collections::hash_map::Entry::Vacant(row) => {
                        if !capacity {
                            return Err(limit_exceeded(
                                "checkout ancestry exceeds the Commit budget",
                            ));
                        }
                        let MetadataObject::Commit(commit) =
                            self.pool()
                                .get_walk_metadata(id, Kind::Commit, &mut decoder)?
                        else {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "expected a Commit object",
                            ));
                        };
                        edges += commit.parents.len();
                        if edges > WALK_EDGES {
                            return Err(limit_exceeded(
                                "checkout ancestry exceeds the edge budget",
                            ));
                        }
                        row.insert(commit.parents)
                    }
                };
                if next.contains(target) {
                    return Ok(*relation);
                }
                pending.extend(next.iter().copied().filter(|parent| seen.insert(*parent)));
                if seen.len() > WALK_NODES {
                    return Err(limit_exceeded(
                        "checkout ancestry exceeds the Commit budget",
                    ));
                }
            }
            if !progressed {
                return Ok(HeadRelation::Diverged);
            }
        }
    }

    /// Return every maximal shared ancestor. Multiple bases are not silently
    /// collapsed to an arbitrary one.
    pub fn merge_bases(&self, left: &Revision, right: &Revision) -> io::Result<Vec<ObjectId>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let left = resolve(self, &tx, left)?;
        let right = resolve(self, &tx, right)?;
        tx.commit().map_err(sql_error)?;
        self.commit_merge_bases(left, right)
    }

    pub(crate) fn commit_merge_bases(
        &self,
        left: ObjectId,
        right: ObjectId,
    ) -> io::Result<Vec<ObjectId>> {
        self.commit_set_merge_bases(&[left], &[right])
    }

    /// Maximal common ancestors of two commit sets. A set stands for the
    /// union of its members' ancestry, which is exactly the ancestry of a
    /// virtual merge of those members; no virtual Commit needs to exist.
    pub(crate) fn commit_set_merge_bases(
        &self,
        left: &[ObjectId],
        right: &[ObjectId],
    ) -> io::Result<Vec<ObjectId>> {
        let mut graph = HashMap::new();
        let mut edges = 0;
        let mut first = HashSet::new();
        for &id in left {
            first.extend(reachable(self, id, &mut graph, &mut edges)?);
        }
        let mut second = HashSet::new();
        for &id in right {
            second.extend(reachable(self, id, &mut graph, &mut edges)?);
        }
        Ok(maximal_shared(&first, &second, &graph))
    }
}

pub(crate) struct HistoryComparison {
    pub(crate) left_only: usize,
    pub(crate) right_only: usize,
    pub(crate) bases: Vec<ObjectId>,
}

pub(crate) fn compare_independent_histories(
    left_repo: &Repository,
    left: ObjectId,
    right_repo: &Repository,
    right: ObjectId,
) -> io::Result<HistoryComparison> {
    let mut left_graph = HashMap::new();
    let mut right_graph = HashMap::new();
    let mut edges = 0;
    // Each owner must independently verify every visited Commit. Using one
    // graph cache would let one healthy copy mask the other's corruption.
    let first = reachable(left_repo, left, &mut left_graph, &mut edges)?;
    let second = reachable(right_repo, right, &mut right_graph, &mut edges)?;
    let shared = first.intersection(&second).count();
    Ok(HistoryComparison {
        left_only: first.len() - shared,
        right_only: second.len() - shared,
        bases: maximal_shared(&first, &second, &left_graph),
    })
}

fn maximal_shared(
    first: &HashSet<ObjectId>,
    second: &HashSet<ObjectId>,
    graph: &HashMap<ObjectId, Vec<ObjectId>>,
) -> Vec<ObjectId> {
    let mut shared: HashSet<_> = first.intersection(second).copied().collect();
    // The shared set is ancestor-closed. Marking direct parents of all
    // its members suffices to remove every non-maximal common ancestor.
    let covered: HashSet<_> = shared
        .iter()
        .flat_map(|id| graph[id].iter().copied())
        .collect();
    shared.retain(|id| !covered.contains(id));
    let mut result: Vec<_> = shared.into_iter().collect();
    result.sort_unstable();
    result
}

type Entry = Option<(crate::format::Mode, ObjectId)>;

fn lookup(
    repo: &Repository,
    paths: &mut HashMap<ObjectId, Entry>,
    root: ObjectId,
    path: &RepoPath,
) -> io::Result<Entry> {
    if let Some(&value) = paths.get(&root) {
        return Ok(value);
    }
    if paths.len() >= WALK_NODES {
        return Err(limit_exceeded("path history exceeds tree budget"));
    }
    let found = crate::restore::tree_entry(repo, root, path)?;
    paths.insert(root, found);
    Ok(found)
}

fn reachable(
    repo: &Repository,
    start: ObjectId,
    graph: &mut HashMap<ObjectId, Vec<ObjectId>>,
    edges: &mut usize,
) -> io::Result<HashSet<ObjectId>> {
    let mut pending = vec![start];
    let mut reached = HashSet::from([start]);
    // Each native history still verifies its own Commit bytes. Only its
    // bounded codec context, not verification success, is reused here.
    let mut decoder = crate::pool::MetadataWalkDecoder::default();
    while let Some(id) = pending.pop() {
        let capacity = graph.len() < WALK_NODES;
        if let std::collections::hash_map::Entry::Vacant(entry) = graph.entry(id) {
            if !capacity {
                return Err(limit_exceeded("ancestry exceeds commit budget"));
            }
            let parents = match repo
                .pool()
                .get_walk_metadata(id, Kind::Commit, &mut decoder)?
            {
                MetadataObject::Commit(commit) => commit.parents,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "expected a Commit object",
                    ));
                }
            };
            *edges += parents.len();
            if *edges > WALK_EDGES {
                return Err(limit_exceeded("ancestry exceeds edge budget"));
            }
            entry.insert(parents);
        }
        for &parent in &graph[&id] {
            if reached.insert(parent) {
                if reached.len() > WALK_NODES {
                    return Err(limit_exceeded("ancestry exceeds commit budget"));
                }
                pending.push(parent);
            }
        }
    }
    Ok(reached)
}

fn limit_exceeded(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod prefetch_tests {
    use super::*;
    use crate::format::{Identity, MetadataObject, Mode, TreeEntry};
    use std::{hint::black_box, time::Instant};

    fn tree(repo: &Repository, data: &[u8]) -> ObjectId {
        let blob = repo.pool().put_blob(data, data.len() as u64).unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"tracked".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap()
    }

    fn commit(
        repo: &Repository,
        root: ObjectId,
        parents: Vec<ObjectId>,
        sequence: usize,
    ) -> ObjectId {
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: sequence as i64,
            offset_minutes: 0,
        };
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents,
                author: who.clone(),
                committer: who,
                message: format!("revision {sequence}").into_bytes(),
            }))
            .unwrap()
    }

    #[test]
    fn deferred_parent_commit_matches_first_parent_and_full_dag_results() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let old = tree(&repo, b"start");
        let new = tree(&repo, b"changed");
        let base = commit(&repo, old, vec![], 0);
        let ours = commit(&repo, old, vec![base], 1);
        let theirs = commit(&repo, new, vec![base], 2);
        let combined = commit(&repo, old, vec![ours, theirs], 3);
        let tail = commit(&repo, new, vec![combined], 4);
        let path: RepoPath = "tracked".parse().unwrap();
        let absent: RepoPath = "missing".parse().unwrap();
        for filter in [Some(&path), Some(&absent), None] {
            for all in [false, true] {
                for limit in [0, 1, 3, 10] {
                    assert_eq!(
                        repo.walk_history_impl::<false>(Some(tail), filter, all, limit)
                            .unwrap(),
                        repo.walk_history(Some(tail), filter, all, limit).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "warm native commit metadata A/B measurement"]
    fn parent_metadata_handoff_comparison() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let roots = [tree(&repo, b"track-a"), tree(&repo, b"track-b")];
        let mut previous = None;
        for n in 0..2048 {
            previous = Some(commit(
                &repo,
                roots[(n / 127) % 2],
                previous.into_iter().collect(),
                n,
            ));
        }
        for filter in [Some("tracked".parse::<RepoPath>().unwrap()), None] {
            let path = filter.as_ref();
            let expected = repo
                .walk_history_impl::<false>(previous, path, false, 2048)
                .unwrap();
            for round in 0..8 {
                let measure = |prefetch| {
                    let t = Instant::now();
                    let value = black_box(if prefetch {
                        repo.walk_history(previous, path, false, 2048)
                    } else {
                        repo.walk_history_impl::<false>(previous, path, false, 2048)
                    })
                    .unwrap();
                    let us = t.elapsed().as_micros();
                    assert_eq!(value, expected);
                    us
                };
                let (a, b) = if round % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let b = measure(true);
                    (measure(false), b)
                };
                println!("{},{round},{},{a},{b}", path.is_some(), expected.len());
            }
        }
    }
}

#[cfg(test)]
mod workspace_relation_tests {
    use super::*;
    use crate::format::Identity;

    #[test]
    fn direction_depends_on_verified_all_parent_paths_not_timestamps() {
        let region = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(region.path()).unwrap();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(Vec::new()))
            .unwrap();
        let identity = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 42,
            offset_minutes: 0,
        };
        let put = |parents: Vec<_>, message: &[u8]| {
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents,
                    committer: identity.clone(),
                    author: identity.clone(),
                    message: message.to_vec(),
                }))
                .unwrap()
        };
        let base = put(vec![], b"base");
        let left = put(vec![base], b"left");
        let right = put(vec![base], b"right");
        let merge = put(vec![left, right], b"merge");
        let unrelated = put(vec![], b"other");
        for (pin, head, expected) in [
            (base, Some(base), HeadRelation::Pinned),
            (base, None, HeadRelation::Unborn),
            (base, Some(merge), HeadRelation::Ahead),
            (right, Some(merge), HeadRelation::Ahead),
            (merge, Some(right), HeadRelation::Behind),
            (right, Some(left), HeadRelation::Diverged),
            (unrelated, Some(left), HeadRelation::Diverged),
        ] {
            assert_eq!(repo.head_relation(pin, head).unwrap(), expected);
        }
        let missing = ObjectId([42; 32]);
        let broken = put(vec![missing], b"missing parent");
        assert!(repo.head_relation(missing, Some(broken)).is_err());
    }
}
