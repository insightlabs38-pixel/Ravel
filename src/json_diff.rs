//! Bounded semantic comparison of exact committed JSON objects.
use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{collections::BTreeSet, fmt, io};

const MAX_CHANGES: usize = 2048;

#[derive(Debug, Serialize)]
pub struct JsonDiff {
    pub from: String,
    pub to: String,
    pub path: String,
    pub old_mode: u8,
    pub new_mode: u8,
    pub changes: Vec<JsonChange>,
}

#[derive(Debug, Serialize)]
pub struct JsonChange {
    pub pointer: String,
    pub operation: &'static str,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

impl Repository {
    pub fn diff_json(
        &self,
        from: &Revision,
        to: &Revision,
        path: &RepoPath,
    ) -> io::Result<JsonDiff> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let old = resolve(self, &tx, from)?;
        let new = resolve(self, &tx, to)?;
        tx.commit().map_err(sql_error)?;
        let (old_mode, a) = committed_json(self, old, path)?;
        let (new_mode, b) = committed_json(self, new, path)?;
        let mut changes = Vec::new();
        compare(Some(&a), Some(&b), "", &mut changes)?;
        Ok(JsonDiff {
            from: old.to_string(),
            to: new.to_string(),
            path: path.as_str().into(),
            old_mode: old_mode as u8,
            new_mode: new_mode as u8,
            changes,
        })
    }
}

pub(crate) fn committed_json(
    repo: &Repository,
    commit: ObjectId,
    path: &RepoPath,
) -> io::Result<(Mode, Value)> {
    let (mode, id) = lookup(repo, commit, path)?;
    if !matches!(mode, Mode::File | Mode::Executable) {
        return Err(invalid(
            "JSON comparison requires an ordinary committed file",
        ));
    }
    let length = repo.pool().blob_length(id)?;
    if length > 256 * 1024 {
        return Err(invalid("JSON input exceeds 256 KiB"));
    }
    let mut bytes = Vec::new();
    repo.pool().copy_blob_sized(id, length, &mut bytes)?;
    Ok((mode, parse(&bytes)?))
}

fn lookup(repo: &Repository, commit: ObjectId, path: &RepoPath) -> io::Result<(Mode, ObjectId)> {
    let mut root = crate::history::load_commit(repo, commit)?.root;
    let mut parts = path.as_str().split('/').peekable();
    while let Some(part) = parts.next() {
        let MetadataObject::Tree(entries) = repo.pool().get_metadata(root, Kind::Tree)? else {
            return Err(invalid("expected a committed tree"));
        };
        let index = entries
            .binary_search_by(|entry| entry.name.as_slice().cmp(part.as_bytes()))
            .map_err(|_| invalid("JSON path must exist in both revisions"))?;
        let entry = &entries[index];
        if parts.peek().is_none() {
            return Ok((entry.mode, entry.child));
        }
        if entry.mode != Mode::Directory {
            return Err(invalid("JSON path crosses a non-directory"));
        }
        root = entry.child;
    }
    Err(invalid("empty JSON path"))
}

fn compare(
    a: Option<&Value>,
    b: Option<&Value>,
    path: &str,
    out: &mut Vec<JsonChange>,
) -> io::Result<()> {
    if path.len() > 4096 {
        return Err(invalid("JSON pointer exceeds 4096 bytes"));
    }
    if a == b {
        return Ok(());
    }
    if let (Some(Value::Object(a)), Some(Value::Object(b))) = (a, b) {
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            let child = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            compare(a.get(key), b.get(key), &child, out)?;
        }
    } else {
        if out.len() >= MAX_CHANGES {
            return Err(invalid("JSON diff exceeds 2048 changes"));
        }
        out.push(JsonChange {
            pointer: path.into(),
            operation: if a.is_none() {
                "add"
            } else if b.is_none() {
                "remove"
            } else {
                "replace"
            },
            before: a.cloned(),
            after: b.cloned(),
        });
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> io::Result<Value> {
    serde_json::from_slice::<Exact>(bytes)
        .map(|v| v.0)
        .map_err(io::Error::other)
}
struct Exact(Value);
impl<'de> Deserialize<'de> for Exact {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ExactVisitor)
    }
}
struct ExactVisitor;
impl<'de> Visitor<'de> for ExactVisitor {
    type Value = Exact;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique object keys and exact integer numbers")
    }
    fn visit_bool<E: de::Error>(self, x: bool) -> Result<Exact, E> {
        Ok(Exact(x.into()))
    }
    fn visit_i64<E: de::Error>(self, x: i64) -> Result<Exact, E> {
        Ok(Exact(x.into()))
    }
    fn visit_u64<E: de::Error>(self, x: u64) -> Result<Exact, E> {
        Ok(Exact(x.into()))
    }
    fn visit_str<E: de::Error>(self, x: &str) -> Result<Exact, E> {
        Ok(Exact(x.into()))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Exact, E> {
        Ok(Exact(Value::Null))
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Exact, E> {
        Err(E::custom(
            "number is outside the exact integer profile; use text diff",
        ))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Exact, A::Error> {
        let mut xs = Vec::new();
        while let Some(x) = seq.next_element::<Exact>()? {
            xs.push(x.0);
        }
        Ok(Exact(Value::Array(xs)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Exact, A::Error> {
        let mut xs = Map::new();
        while let Some((k, x)) = map.next_entry::<String, Exact>()? {
            if xs.insert(k, x.0).is_some() {
                return Err(de::Error::custom(
                    "duplicate JSON object key; use text diff",
                ));
            }
        }
        Ok(Exact(Value::Object(xs)))
    }
}

fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
