use std::{fmt, str::FromStr};

/// A hexadecimal prefix of a 256-bit object identity, not an object reference.
/// Resolution must still check uniqueness in the selected repository or pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectPrefix(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidObjectPrefix;

impl fmt::Display for InvalidObjectPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object selector needs 4 to 64 lowercase hexadecimal digits")
    }
}

impl std::error::Error for InvalidObjectPrefix {}

impl FromStr for ObjectPrefix {
    type Err = InvalidObjectPrefix;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !(4..=64).contains(&s.len())
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(InvalidObjectPrefix);
        }
        Ok(Self(s.to_owned()))
    }
}

impl ObjectPrefix {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_full(&self) -> bool {
        self.0.len() == 64
    }
}

use crate::{
    format::Commit,
    history::load_commit,
    object::ObjectId,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    tags::{TagName, TagRef, read_tag},
    workspace::active_branch,
};
use rusqlite::Connection;
use std::io;

/// Initial shared revision syntax. Explicit branch: disambiguates a branch
/// whose name is also a full hexadecimal object ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Revision {
    Current,
    Branch(BranchName),
    Commit(ObjectId),
    Tag(TagName),
    /// A typed base followed by bounded, ordered ancestry steps.
    Relative(RelativeRevision),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelativeRevision {
    base: Box<Revision>,
    steps: Vec<AncestryStep>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AncestryStep {
    FirstParents(usize),
    Parent(usize),
}

impl RelativeRevision {
    fn parse(base: &str, mut suffix: &str) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let mut steps = Vec::new();
        let mut visits = 0usize;
        while let Some((&op, _)) = suffix.as_bytes().split_first() {
            if !matches!(op, b'~' | b'^') {
                return Err(invalid("expected ~N or ^N after a revision"));
            }
            suffix = &suffix[1..];
            let digits = suffix.bytes().take_while(u8::is_ascii_digit).count();
            let count = if digits == 0 {
                1
            } else {
                suffix[..digits]
                    .parse::<usize>()
                    .map_err(|_| invalid("invalid ancestry step count"))?
            };
            suffix = &suffix[digits..];
            let (step, cost) = match op {
                b'~' => (AncestryStep::FirstParents(count), count),
                b'^' if count != 0 => (AncestryStep::Parent(count), 1),
                _ => return Err(invalid("parent numbers start at 1")),
            };
            visits = visits
                .checked_add(cost)
                .filter(|total| *total <= crate::graph::WALK_NODES)
                .ok_or_else(|| invalid("revision exceeds the ancestry walk budget"))?;
            if steps.len() == 64 {
                return Err(invalid("too many ancestry steps"));
            }
            steps.push(step);
        }
        Ok(Self {
            base: Box::new(base.parse()?),
            steps,
        })
    }

    fn resolve(&self, repo: &Repository, db: &Connection) -> io::Result<ObjectId> {
        let mut id = resolve(repo, db, &self.base)?;
        for step in &self.steps {
            let (count, parent) = match *step {
                AncestryStep::FirstParents(count) => (count, 1),
                AncestryStep::Parent(parent) => (1, parent),
            };
            for _ in 0..count {
                let commit = load_commit(repo, id)?;
                id = *commit.parents.get(parent - 1).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("commit {id} has no parent {parent}"),
                    )
                })?;
            }
        }
        Ok(id)
    }
}

impl FromStr for Revision {
    type Err = std::io::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message);
        if let Some(at) = value.find(['~', '^']) {
            let (base, suffix) = value.split_at(at);
            return RelativeRevision::parse(base, suffix).map(Self::Relative);
        }
        if value == "@" {
            return Ok(Self::Current);
        }
        if let Some(name) = value.strip_prefix("tag:") {
            return name
                .parse()
                .map(Self::Tag)
                .map_err(|_| invalid("invalid tag name"));
        }
        if let Some(id) = value.strip_prefix("commit:") {
            return id
                .parse()
                .map(Self::Commit)
                .map_err(|_| invalid("commit: requires a full object ID"));
        }
        if let Some(name) = value.strip_prefix("branch:") {
            return name
                .parse()
                .map(Self::Branch)
                .map_err(|_| invalid("invalid branch name"));
        }
        if let Ok(id) = value.parse::<ObjectId>() {
            return Ok(Self::Commit(id));
        }
        value
            .parse()
            .map(Self::Branch)
            .map_err(|_| invalid("expected a branch or full commit ID"))
    }
}

#[derive(Debug)]
pub struct RevisionInfo {
    pub id: ObjectId,
    pub commit: Commit,
    pub tag: Option<TagRef>,
}

impl Repository {
    pub fn inspect_revision(&self, revision: &Revision) -> io::Result<RevisionInfo> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let (id, tag) = match revision {
            Revision::Tag(name) => {
                let tag = read_tag(self, &snapshot, name)?;
                (tag.commit_target()?, Some(tag))
            }
            _ => (resolve(self, &snapshot, revision)?, None),
        };
        snapshot.commit().map_err(sql_error)?;
        let commit = load_commit(self, id)?;
        Ok(RevisionInfo { id, commit, tag })
    }
}

pub(crate) fn resolve(
    repo: &Repository,
    db: &Connection,
    revision: &Revision,
) -> io::Result<ObjectId> {
    match revision {
        Revision::Commit(id) => Ok(*id),
        Revision::Tag(name) => read_tag(repo, db, name)?.commit_target(),
        Revision::Branch(name) => branch_tip(db, name),
        Revision::Current => branch_tip(db, &active_branch(db)?),
        Revision::Relative(relative) => relative.resolve(repo, db),
    }
}

fn branch_tip(db: &Connection, name: &BranchName) -> io::Result<ObjectId> {
    read_branch(db, name)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("branch {} has no commits", name.as_str()),
        )
    })
}
