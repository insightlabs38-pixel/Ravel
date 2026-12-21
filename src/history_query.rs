//! A bounded repository commit-set language over the existing typed selectors.
use crate::{
    change_trace::ChangeTracer,
    changes::{load_change, read_revision},
    format::Mode,
    history::load_commit,
    object::ObjectId,
    patch_identity::Relation,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    io,
};

const MAX_NODES: usize = 64;
const MAX_DEPTH: u8 = 16;
const MAX_COMMITS: usize = 50_000;
const MAX_WORK: usize = 1_000_000;

enum Expr {
    Anchor(Revision),
    Change(String),
    ChangeBase(String),
    ChangeRevision(ObjectId),
    Ancestors(Box<Expr>),
    Parents(Box<Expr>),
    Union(Box<Expr>, Box<Expr>),
    Intersect(Box<Expr>, Box<Expr>),
    Minus(Box<Expr>, Box<Expr>),
    Range(Box<Expr>, Box<Expr>),
    Bases(Box<Expr>, Box<Expr>),
    Touches(RepoPath, Box<Expr>),
    /// Members whose own change relates to one singleton change exactly.
    Carries(Box<Expr>, Box<Expr>, CarryKind),
}

#[derive(Clone, Copy)]
enum CarryKind {
    /// The target itself, an exact copy, or a larger change containing it.
    Carries,
    /// An exact copy under another Commit ID (excluding the target).
    Equivalent,
    /// An exact inverse, alone or within a larger change.
    Reverts,
}
pub(crate) struct Parser<'a> {
    rest: &'a str,
    nodes: usize,
}
impl<'a> Parser<'a> {
    pub(crate) fn new(text: &'a str) -> io::Result<Self> {
        if text.len() > 8192 {
            return Err(invalid("history expression exceeds 8192 bytes"));
        }
        Ok(Self {
            rest: text,
            nodes: 0,
        })
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        if self.rest.trim().is_empty() {
            Ok(())
        } else {
            Err(invalid("trailing terms in history query"))
        }
    }

    pub(crate) fn head(&mut self, depth: u8) -> io::Result<String> {
        self.nodes += 1;
        if self.nodes > MAX_NODES || depth >= MAX_DEPTH {
            return Err(invalid("history expression exceeds its complexity limit"));
        }
        self.token()
    }

    fn expr(&mut self, depth: u8) -> io::Result<Expr> {
        let symbol = self.head(depth)?;
        if !self.consume('(') {
            return Ok(Expr::Anchor(symbol.parse()?));
        }
        let expression = match symbol.as_str() {
            "ancestors" => Expr::Ancestors(Box::new(self.expr(depth + 1)?)),
            "parents" => Expr::Parents(Box::new(self.expr(depth + 1)?)),
            "change" => Expr::Change(self.token()?),
            "change_base" => Expr::ChangeBase(self.token()?),
            "change_revision" => Expr::ChangeRevision(
                self.token()?
                    .parse()
                    .map_err(|_| invalid("change_revision needs an exact Change Revision ID"))?,
            ),
            "touches" => {
                let path: RepoPath = self.token()?.parse().map_err(io::Error::other)?;
                self.expect(',')?;
                Expr::Touches(path, Box::new(self.expr(depth + 1)?))
            }
            "carries" | "equivalent" | "reverts" => {
                let target = Box::new(self.expr(depth + 1)?);
                self.expect(',')?;
                let within = Box::new(self.expr(depth + 1)?);
                let kind = match symbol.as_str() {
                    "carries" => CarryKind::Carries,
                    "equivalent" => CarryKind::Equivalent,
                    _ => CarryKind::Reverts,
                };
                Expr::Carries(target, within, kind)
            }
            "union" | "intersect" | "minus" | "range" | "bases" => {
                let a = Box::new(self.expr(depth + 1)?);
                self.expect(',')?;
                let b = Box::new(self.expr(depth + 1)?);
                match symbol.as_str() {
                    "union" => Expr::Union(a, b),
                    "intersect" => Expr::Intersect(a, b),
                    "minus" => Expr::Minus(a, b),
                    "range" => Expr::Range(a, b),
                    _ => Expr::Bases(a, b),
                }
            }
            _ => return Err(invalid("unknown history query operation")),
        };
        self.expect(')')?;
        Ok(expression)
    }
    pub(crate) fn token(&mut self) -> io::Result<String> {
        self.rest = self.rest.trim_start();
        if self.rest.starts_with('"') {
            let mut escape = false;
            for (i, b) in self.rest.bytes().enumerate().skip(1) {
                if escape {
                    escape = false;
                    continue;
                }
                if b == b'\\' {
                    escape = true;
                    continue;
                }
                if b == b'"' {
                    let token = serde_json::from_str(&self.rest[..=i]).map_err(io::Error::other)?;
                    self.rest = &self.rest[i + 1..];
                    return Ok(token);
                }
            }
            return Err(invalid("unterminated history query string"));
        }
        let end = self
            .rest
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || ['(', ')', ',', '"'].contains(c))
            .map_or(self.rest.len(), |(i, _)| i);
        if end == 0 {
            return Err(invalid("expected a history query term"));
        }
        let word = self.rest[..end].to_owned();
        self.rest = &self.rest[end..];
        Ok(word)
    }
    pub(crate) fn consume(&mut self, want: char) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(want) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    pub(crate) fn expect(&mut self, want: char) -> io::Result<()> {
        if self.consume(want) {
            Ok(())
        } else {
            Err(invalid(
                "history query delimiters do not match operation arguments",
            ))
        }
    }
}

type Set = BTreeSet<ObjectId>;
struct Node {
    root: ObjectId,
    parents: Vec<ObjectId>,
    seconds: i64,
    subject: String,
}
struct Eval<'a> {
    repo: &'a Repository,
    snapshot: &'a Connection,
    cache: BTreeMap<ObjectId, Node>,
    work: usize,
}

#[derive(Debug, Serialize)]
pub struct HistoryQueryResult {
    pub total: usize,
    pub commits: Vec<HistoryRow>,
}
#[derive(Debug, Serialize)]
pub struct HistoryRow {
    pub id: String,
    pub seconds: i64,
    pub subject: String,
}

impl Repository {
    pub fn query_history(&self, text: &str, limit: usize) -> io::Result<HistoryQueryResult> {
        if text.len() > 8192 || !(1..=1000).contains(&limit) {
            return Err(invalid(
                "history query needs at most 8192 bytes and a result limit of 1–1000",
            ));
        }
        let mut parser = Parser::new(text)?;
        let expression = parser.expr(0)?;
        parser.finish()?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let mut eval = Eval {
            repo: self,
            snapshot: &snapshot,
            cache: BTreeMap::new(),
            work: 0,
        };
        let matches = eval.run(&expression)?;
        let total = matches.len();
        let mut order = matches
            .into_iter()
            .map(|id| Ok((Reverse(eval.node(id)?.seconds), id)))
            .collect::<io::Result<Vec<_>>>()?;
        order.sort_unstable();
        let mut rows = Vec::new();
        for (Reverse(seconds), id) in order.into_iter().take(limit) {
            rows.push(HistoryRow {
                id: id.to_string(),
                seconds,
                subject: eval.node(id)?.subject.clone(),
            });
        }
        snapshot.commit().map_err(sql_error)?;
        Ok(HistoryQueryResult {
            total,
            commits: rows,
        })
    }
}
impl Eval<'_> {
    fn run(&mut self, expression: &Expr) -> io::Result<Set> {
        match expression {
            Expr::Anchor(revision) => {
                let id = resolve(self.repo, self.snapshot, revision)?;
                self.select(id)
            }
            Expr::Change(name) | Expr::ChangeBase(name) => {
                let current = load_change(self.snapshot, self.repo.info().id, name)?.current;
                self.select(if matches!(expression, Expr::ChangeBase(_)) {
                    current.base
                } else {
                    current.proposed
                })
            }
            Expr::ChangeRevision(id) => {
                let exact = read_revision(self.snapshot, self.repo.info().id, *id)?;
                self.select(exact.proposed)
            }
            Expr::Parents(input) => {
                let input = self.run(input)?;
                let mut set = Set::new();
                for id in input {
                    let before = self.node(id)?.parents.clone();
                    self.charge(before.len())?;
                    set.extend(before);
                    if set.len() > MAX_COMMITS {
                        return Err(invalid("history query exceeds its parent set budget"));
                    }
                }
                Ok(set)
            }
            Expr::Ancestors(input) => {
                let input = self.run(input)?;
                self.ancestors(input)
            }
            Expr::Union(a, b) => {
                let mut a = self.run(a)?;
                let b = self.run(b)?;
                self.charge(a.len() + b.len())?;
                a.extend(b);
                if a.len() > MAX_COMMITS {
                    return Err(invalid("history query result exceeds its set budget"));
                }
                Ok(a)
            }
            Expr::Intersect(a, b) => {
                let a = self.run(a)?;
                let b = self.run(b)?;
                self.charge(a.len() + b.len())?;
                Ok(a.intersection(&b).copied().collect())
            }
            Expr::Minus(a, b) => {
                let a = self.run(a)?;
                let b = self.run(b)?;
                self.charge(a.len() + b.len())?;
                Ok(a.difference(&b).copied().collect())
            }
            Expr::Range(a, b) => {
                let from = self.run(a)?;
                let into = self.run(b)?;
                let from = self.ancestors(from)?;
                let into = self.ancestors(into)?;
                self.charge(from.len() + into.len())?;
                Ok(into.difference(&from).copied().collect())
            }
            Expr::Bases(a, b) => {
                let a = self.run(a)?;
                let b = self.run(b)?;
                if a.len() != 1 || b.len() != 1 {
                    return Err(invalid("bases needs two singleton commit sets"));
                }
                let a = self.ancestors(a)?;
                let b = self.ancestors(b)?;
                self.charge(a.len() + b.len())?;
                let common: Set = a.intersection(&b).copied().collect();
                let mut best = common.clone();
                // The common set contains every parent of every common node.
                // Removing direct parents removes exactly the dominated bases.
                for &id in &common {
                    let parents = self.node(id)?.parents.clone();
                    self.charge(parents.len())?;
                    for parent in parents {
                        best.remove(&parent);
                    }
                }
                Ok(best)
            }
            Expr::Carries(target, within, kind) => {
                let target = self.run(target)?;
                let within = self.run(within)?;
                self.carries(target, within, *kind)
            }
            Expr::Touches(path, input) => {
                let input = self.run(input)?;
                let path_depth = path.as_str().split('/').count();
                self.charge(input.len() * path_depth * 2)?;
                let mut values = BTreeMap::new();
                let mut selected = Set::new();
                for id in input {
                    let row = self.node(id)?;
                    let tree = row.root;
                    let first = row.parents.first().copied();
                    let current = entry(self.repo, &mut values, tree, path)?;
                    let previous = match first {
                        Some(parent) => {
                            let root = self.node(parent)?.root;
                            entry(self.repo, &mut values, root, path)?
                        }
                        None => None,
                    };
                    if current != previous {
                        selected.insert(id);
                    }
                }
                Ok(selected)
            }
        }
    }
    fn carries(&mut self, target: Set, within: Set, kind: CarryKind) -> io::Result<Set> {
        let [target] = target.into_iter().collect::<Vec<_>>()[..] else {
            return Err(invalid(
                "carries, equivalent and reverts need a singleton change",
            ));
        };
        // Each member costs at most one exact path check or one identity.
        self.charge(within.len() * 8)?;
        let mut tracer = ChangeTracer::new(self.repo, target, false, MAX_COMMITS + 1)?;
        let mut selected = Set::new();
        for id in within {
            let Some(found) = tracer.effect(id)? else {
                continue;
            };
            let keep = match kind {
                CarryKind::Carries => found.relation.carries(),
                CarryKind::Equivalent => found.relation == Relation::Equivalent,
                CarryKind::Reverts => found.relation.reverts(),
            };
            if keep {
                selected.insert(id);
            }
        }
        Ok(selected)
    }
    fn select(&mut self, id: ObjectId) -> io::Result<Set> {
        self.node(id)?;
        Ok(Set::from([id]))
    }

    fn ancestors(&mut self, mut set: Set) -> io::Result<Set> {
        let mut pending: Vec<_> = set.iter().copied().collect();
        while let Some(id) = pending.pop() {
            let parents = self.node(id)?.parents.clone();
            self.charge(parents.len() + 1)?;
            for parent in parents {
                if set.insert(parent) {
                    pending.push(parent);
                }
                if set.len() > MAX_COMMITS {
                    return Err(invalid("history query exceeds its ancestor set budget"));
                }
            }
        }
        Ok(set)
    }
    fn node(&mut self, id: ObjectId) -> io::Result<&Node> {
        if !self.cache.contains_key(&id) {
            if self.cache.len() >= MAX_COMMITS {
                return Err(invalid("history query exceeds its commit budget"));
            }
            let c = load_commit(self.repo, id)?;
            self.charge(c.parents.len() + 1)?;
            let line = c
                .message
                .iter()
                .take(240)
                .position(|b| *b == b'\n')
                .unwrap_or(c.message.len().min(240));
            self.cache.insert(
                id,
                Node {
                    root: c.root,
                    parents: c.parents,
                    seconds: c.committer.seconds,
                    subject: String::from_utf8_lossy(&c.message[..line]).into_owned(),
                },
            );
        }
        self.cache
            .get(&id)
            .ok_or_else(|| invalid("history query cache lost a commit"))
    }
    fn charge(&mut self, n: usize) -> io::Result<()> {
        self.work = self
            .work
            .checked_add(n)
            .filter(|x| *x <= MAX_WORK)
            .ok_or_else(|| invalid("history query exceeds its work budget"))?;
        Ok(())
    }
}

fn entry(
    repo: &Repository,
    memo: &mut BTreeMap<ObjectId, Option<(Mode, ObjectId)>>,
    root: ObjectId,
    path: &RepoPath,
) -> io::Result<Option<(Mode, ObjectId)>> {
    if let std::collections::btree_map::Entry::Vacant(slot) = memo.entry(root) {
        slot.insert(crate::restore::tree_entry(repo, root, path)?);
    }
    Ok(memo[&root])
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
