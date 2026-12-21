//! Bounded set queries over published Project Snapshots, not repository commits.
use super::{SourceProjection, component, invalid, native_pins::PinAncestry};
use crate::{
    change_sets,
    change_trace::{ChangeTracer, DEFAULT_TRACE_BUDGET, Presence, RepoRef},
    history_query::Parser,
    object::ObjectId,
    path::RepoPath,
    project::{Project, bindings},
    repository::sql_error,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotQueryReader, SnapshotSelector},
};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

const MAX_SNAPSHOTS: usize = 4096;
const MAX_PINS: usize = 65_536;
const MAX_WORK: usize = 1_000_000;
type Set = BTreeSet<ObjectId>;

enum Projection {
    Content,
    Component(String),
    Pinned(String, ObjectId),
    ContainsCommit(String, ObjectId),
    /// The component pin carries the Commit's exact change: by ancestry or
    /// an exact copy (cherry-pick, squash), and not reverted afterwards.
    CarriesChange(String, ObjectId),
    Path(RepoPath),
}
enum Binary {
    Union,
    Intersect,
    Minus,
    Range,
}
enum Expr {
    Anchor(SnapshotSelector),
    ChangeSetAnchor { selector: String, published: bool },
    Ancestors(Box<Expr>),
    Parents(Box<Expr>),
    Combine(Binary, Box<Expr>, Box<Expr>),
    Filter(Projection, Box<Expr>),
}
impl Expr {
    fn parse(p: &mut Parser<'_>, depth: u8) -> io::Result<Self> {
        let name = p.head(depth)?;
        if !p.consume('(') {
            return Ok(Self::Anchor(name.parse()?));
        }
        let next = depth + 1;
        let expr = match name.as_str() {
            "ancestors" => Self::Ancestors(Box::new(Self::parse(p, next)?)),
            "parents" => Self::Parents(Box::new(Self::parse(p, next)?)),
            "union" | "intersect" | "minus" | "range" => {
                let left = Box::new(Self::parse(p, next)?);
                p.expect(',')?;
                let right = Box::new(Self::parse(p, next)?);
                let op = match name.as_str() {
                    "union" => Binary::Union,
                    "intersect" => Binary::Intersect,
                    "minus" => Binary::Minus,
                    _ => Binary::Range,
                };
                Self::Combine(op, left, right)
            }
            "change_set_base" | "change_set_result" => {
                let selector = p.token()?;
                if Uuid::parse_str(&selector).is_err()
                    && !crate::project_manifest::valid_name(&selector)
                {
                    return Err(invalid("expected a Change Set name or UUID"));
                }
                Self::ChangeSetAnchor {
                    selector,
                    published: name == "change_set_result",
                }
            }
            "content" => Self::Filter(Projection::Content, Box::new(Self::parse(p, next)?)),
            "component" | "pinned" | "contains_commit" | "carries_change" => {
                let selector = p.token()?;
                if Uuid::parse_str(&selector).is_err()
                    && !crate::project_manifest::valid_name(&selector)
                {
                    return Err(invalid("expected a Project component name or UUID"));
                }
                p.expect(',')?;
                let projection = if name != "component" {
                    let commit = p.token()?.parse().map_err(io::Error::other)?;
                    p.expect(',')?;
                    if name == "pinned" {
                        Projection::Pinned(selector, commit)
                    } else if name == "carries_change" {
                        Projection::CarriesChange(selector, commit)
                    } else {
                        Projection::ContainsCommit(selector, commit)
                    }
                } else {
                    Projection::Component(selector)
                };
                Self::Filter(projection, Box::new(Self::parse(p, next)?))
            }
            "touches" => {
                let path = p.token()?.parse().map_err(io::Error::other)?;
                p.expect(',')?;
                Self::Filter(Projection::Path(path), Box::new(Self::parse(p, next)?))
            }
            _ => return Err(invalid("unknown Project snapshot query operation")),
        };
        p.expect(')')?;
        Ok(expr)
    }

    fn reads_owners(&self) -> bool {
        match self {
            Self::Anchor(_) | Self::ChangeSetAnchor { .. } => false,
            Self::Combine(_, a, b) => a.reads_owners() || b.reads_owners(),
            Self::Filter(
                Projection::Path(_)
                | Projection::ContainsCommit(_, _)
                | Projection::CarriesChange(_, _),
                _,
            ) => true,
            Self::Ancestors(e) | Self::Parents(e) | Self::Filter(_, e) => e.reads_owners(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SnapshotSetResult {
    pub total: usize,
    pub snapshots: Vec<SnapshotSetRow>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotSetRow {
    pub id: String,
    pub parent: Option<String>,
    pub content: String,
    pub manifest: String,
}

impl Project {
    pub fn query_snapshot_set(&self, text: &str, limit: usize) -> io::Result<SnapshotSetResult> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid(
                "Project snapshot query display limit must be 1–1000",
            ));
        }
        let mut parser = Parser::new(text)?;
        let expr = Expr::parse(&mut parser, 0)?;
        parser.finish()?;
        let mut connection = self.connection()?;
        let tx = connection.transaction().map_err(sql_error)?;
        let local = if expr.reads_owners() {
            bindings(&tx)?
        } else {
            BTreeMap::new()
        };
        let mut eval = Eval {
            project: self.info().id,
            connection: &tx,
            reader: SnapshotQueryReader::new(&tx),
            snapshots: BTreeMap::new(),
            sources: SourceProjection {
                bindings: &local,
                repositories: BTreeMap::new(),
                entries: BTreeMap::new(),
            },
            ancestry: PinAncestry::new(&local),
            bindings: &local,
            tracers: BTreeMap::new(),
            work: 0,
            pins: 0,
        };
        let result = eval.run(&expr)?;
        let total = result.len();
        let snapshots = result
            .into_iter()
            .take(limit)
            .map(|id| {
                let row = &eval.snapshots[&id];
                SnapshotSetRow {
                    id: id.to_string(),
                    parent: row.parents.first().map(ToString::to_string),
                    content: row.content.to_string(),
                    manifest: row.manifest.to_string(),
                }
            })
            .collect();
        Ok(SnapshotSetResult { total, snapshots })
    }
}

struct Eval<'a> {
    project: Uuid,
    connection: &'a Connection,
    reader: SnapshotQueryReader<'a>,
    snapshots: BTreeMap<ObjectId, Snapshot>,
    sources: SourceProjection<'a>,
    ancestry: PinAncestry<'a>,
    bindings: &'a BTreeMap<Uuid, (Uuid, std::path::PathBuf)>,
    /// One memoized tracer per (component, repository, target) in this query.
    tracers: BTreeMap<(Uuid, Uuid, ObjectId), ChangeTracer<'static>>,
    work: usize,
    pins: usize,
}
impl Eval<'_> {
    fn run(&mut self, expr: &Expr) -> io::Result<Set> {
        Ok(match expr {
            Expr::Anchor(s) => {
                let id = self.reader.select(s)?;
                self.ensure(id)?;
                Set::from([id])
            }
            Expr::ChangeSetAnchor {
                selector,
                published,
            } => Set::from([self.change_set_anchor(selector, *published)?]),
            Expr::Ancestors(input) => {
                let input = self.run(input)?;
                self.ancestors(input)?
            }
            Expr::Parents(input) => {
                let input = self.run(input)?;
                self.charge(input.len())?;
                let mut out = Set::new();
                for current in input {
                    if let Some(&id) = self.snapshots[&current].parents.first() {
                        self.ensure(id)?;
                        out.insert(id);
                    }
                }
                out
            }
            Expr::Combine(op, a, b) => {
                let mut a = self.run(a)?;
                let mut b = self.run(b)?;
                if matches!(op, Binary::Range) {
                    a = self.ancestors(a)?;
                    b = self.ancestors(b)?;
                }
                self.charge(a.len() + b.len())?;
                match op {
                    Binary::Union => {
                        a.append(&mut b);
                        a
                    }
                    Binary::Intersect => a.intersection(&b).copied().collect(),
                    Binary::Minus => a.difference(&b).copied().collect(),
                    Binary::Range => b.difference(&a).copied().collect(),
                }
            }
            Expr::Filter(projection, input) => {
                let input = self.run(input)?;
                let mut out = Set::new();
                for id in input {
                    if self.matches(id, projection)? {
                        out.insert(id);
                    }
                }
                out
            }
        })
    }

    fn change_set_anchor(&mut self, selector: &str, published: bool) -> io::Result<ObjectId> {
        let set = change_sets::read(self.connection, self.project, selector)?;
        self.charge(1 + set.members.len() * 16)?;
        self.ensure(set.base)?;
        let base = &self.snapshots[&set.base];
        for member in &set.members {
            let pin = base
                .pins
                .binary_search_by_key(&member.component, |pin| pin.component)
                .ok()
                .map(|index| &base.pins[index]);
            if !pin.is_some_and(|pin| {
                pin.repository == member.repository && pin.commit == member.old_commit
            }) {
                return Err(invalid("Change Set does not match its exact base pins"));
            }
        }
        if !published {
            return Ok(set.base);
        }
        let (Some(operation), Some(result)) = (set.operation, set.published) else {
            return Err(invalid("Change Set has no published Snapshot"));
        };
        self.ensure(result)?;
        self.charge(self.snapshots[&result].pins.len() * 3)?;
        let base = &self.snapshots[&set.base];
        let target = &self.snapshots[&result];
        self.reader
            .verify_published_operation(operation, set.base, target)?;
        if target.parents.as_slice() != [set.base]
            || target.manifest != base.manifest
            || target.pins.len() != base.pins.len()
        {
            return Err(invalid(
                "published Change Set Snapshot has a different base or manifest",
            ));
        }
        let mut members = set.members.iter().peekable();
        for (old, new) in base.pins.iter().zip(&target.pins) {
            if members
                .peek()
                .is_some_and(|member| member.component == old.component)
            {
                let member = members.next().expect("Change Set member was peeked");
                if new.component != member.component
                    || new.repository != member.repository
                    || new.commit != member.proposed_commit
                {
                    return Err(invalid(
                        "published Change Set pin differs from its selection",
                    ));
                }
            } else if old != new {
                return Err(invalid("published Change Set changed an unselected pin"));
            }
        }
        if members.next().is_some() {
            return Err(invalid(
                "published Change Set did not account for every selected pin",
            ));
        }
        Ok(result)
    }

    fn ensure(&mut self, id: ObjectId) -> io::Result<()> {
        if !self.snapshots.contains_key(&id) {
            if self.snapshots.len() >= MAX_SNAPSHOTS {
                return Err(invalid(
                    "Project snapshot query exceeds its Snapshot budget",
                ));
            }
            let row = self.reader.row(id, MAX_PINS - self.pins)?;
            if row.project != self.project {
                return Err(invalid("Project snapshot query crossed a Project identity"));
            }
            self.pins += row.pins.len();
            self.charge(1 + row.pins.len())?;
            self.snapshots.insert(id, row);
        }
        Ok(())
    }

    fn ancestors(&mut self, mut set: Set) -> io::Result<Set> {
        let mut pending: Vec<_> = set.iter().copied().collect();
        while let Some(id) = pending.pop() {
            self.charge(1)?;
            if let Some(&parent) = self.snapshots[&id].parents.first() {
                if set.insert(parent) {
                    self.ensure(parent)?;
                    pending.push(parent);
                }
            }
        }
        Ok(set)
    }

    fn matches(&mut self, id: ObjectId, filter: &Projection) -> io::Result<bool> {
        let pin_count = self.snapshots[&id].pins.len();
        if let Projection::Pinned(selector, commit) = filter {
            self.charge(1 + pin_count)?;
            let here = &self.snapshots[&id];
            let manifest = self.reader.manifest(here.manifest)?;
            return Ok(component(here, manifest, selector)
                .is_some_and(|(_, current, _)| current == *commit));
        }
        if let Projection::ContainsCommit(selector, commit) = filter {
            self.charge(1 + pin_count)?;
            let here = &self.snapshots[&id];
            let manifest = self.reader.manifest(here.manifest)?;
            let Some(pin) = super::native_pins::component_pin(here, manifest, selector) else {
                return Ok(false);
            };
            let (result, used) = self.ancestry.contains(pin, *commit, MAX_WORK - self.work)?;
            self.charge(used)?;
            return Ok(result);
        }
        if let Projection::CarriesChange(selector, commit) = filter {
            self.charge(1 + pin_count)?;
            let here = &self.snapshots[&id];
            let manifest = self.reader.manifest(here.manifest)?;
            let Some(pin) = super::native_pins::component_pin(here, manifest, selector) else {
                return Ok(false);
            };
            let key = (pin.component, pin.repository, *commit);
            let tracer = match self.tracers.entry(key) {
                std::collections::btree_map::Entry::Occupied(found) => found.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let repo = crate::snapshots::bound_repository(
                        self.bindings,
                        pin.component,
                        pin.repository,
                    )?;
                    slot.insert(ChangeTracer::with_repository(
                        RepoRef::Owned(Box::new(repo)),
                        *commit,
                        false,
                        DEFAULT_TRACE_BUDGET,
                    )?)
                }
            };
            tracer.verify_pin(pin.commit, pin.tree)?;
            let before = tracer.stats.commits;
            let state = tracer.state(pin.commit)?;
            let used = tracer.stats.commits - before;
            self.charge(used)?;
            return Ok(matches!(
                state.presence,
                Presence::Carried | Presence::PartiallyReverted | Presence::Ambiguous
            ));
        }
        let parent_id = self.snapshots[&id].parents.first().copied();
        if let Some(parent) = parent_id {
            self.ensure(parent)?;
        }
        let pin_sum = pin_count + parent_id.map_or(0, |prior| self.snapshots[&prior].pins.len());
        let depth = match filter {
            Projection::Path(path) => path.as_str().split('/').count(),
            _ => 1,
        };
        self.charge(1 + pin_sum * depth)?;
        let here = &self.snapshots[&id];
        let before = parent_id.map(|prior| &self.snapshots[&prior]);
        Ok(match filter {
            Projection::Pinned(_, _)
            | Projection::ContainsCommit(_, _)
            | Projection::CarriesChange(_, _) => {
                unreachable!("handled pin predicate")
            }
            Projection::Content => before.is_none_or(|old| old.content != here.content),
            Projection::Component(name) => {
                let new = component(here, self.reader.manifest(here.manifest)?, name);
                let old = before
                    .map(|row| {
                        self.reader
                            .manifest(row.manifest)
                            .map(|m| component(row, m, name))
                    })
                    .transpose()?
                    .flatten();
                old != new
            }
            Projection::Path(path) => {
                let new = self
                    .sources
                    .project(here, self.reader.manifest(here.manifest)?, path)?;
                let old = before
                    .map(|row| {
                        self.sources
                            .project(row, self.reader.manifest(row.manifest)?, path)
                    })
                    .transpose()?
                    .unwrap_or_default();
                old != new
            }
        })
    }

    fn charge(&mut self, n: usize) -> io::Result<()> {
        self.work = self
            .work
            .checked_add(n)
            .filter(|&n| n <= MAX_WORK)
            .ok_or_else(|| invalid("Project snapshot query exceeds its work budget"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_are_resolved_against_one_transaction_even_when_a_writer_advances() {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::initialize(temp.path(), "snapshot-set-anchor").unwrap();
        let main = "main".parse().unwrap();
        let selector = "ref:main".parse().unwrap();
        let first = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(first.operation).unwrap();
        let second = project
            .prepare_snapshot(&main, Some(first.id), &BTreeMap::new())
            .unwrap();
        let mut c = project.connection().unwrap();
        let tx = c.transaction().unwrap();
        let mut observed = SnapshotQueryReader::new(&tx);
        assert_eq!(observed.select(&selector).unwrap(), first.id);
        let second = project.resume_snapshot(second.operation).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(observed.select(&selector).unwrap(), first.id);
        assert_eq!(observed.row(first.id, 0).unwrap(), first);
        assert!(observed.row(second.id, 0).is_err());
        tx.commit().unwrap();
        assert_eq!(
            project
                .query_snapshot_set("ref:main", 10)
                .unwrap()
                .snapshots[0]
                .id,
            second.id.to_string()
        );
    }
}
