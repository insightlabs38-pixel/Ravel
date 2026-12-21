//! A file-backed Git repository may use one sorted packed ref file. This
//! output is only used in a freshly created, private bare repository.
use super::{GitId, NativeRef, git_err};
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};

const PACK_REFS_AT: usize = 1_024;

/// Preserve ordinary loose-ref namespace semantics. Ambiguous geometry
/// goes through the existing loose backend instead of gaining permission
/// from a representation that can physically record conflicting names.
pub(super) fn admits_packed_refs(refs: &[NativeRef]) -> bool {
    refs.len() >= PACK_REFS_AT && portable_sorted_names(refs.iter().map(|r| r.name.as_str()))
}

fn portable_sorted_names<'a, T>(names: T) -> bool
where
    T: IntoIterator<Item = &'a str>,
    T::IntoIter: Clone,
{
    let names = names.into_iter();
    let mut previous = "";
    for name in names.clone() {
        if name <= previous || gix::refs::FullName::try_from(name).is_err() {
            return false;
        }
        previous = name;
    }
    super::ref_set::validate_portable_ref_paths(names).is_ok()
}

pub(super) struct PackedRefOutput(BufWriter<fs::File>);

impl PackedRefOutput {
    pub(super) fn create(root: &Path) -> io::Result<Self> {
        let mut out = BufWriter::new(fs::File::create_new(root.join("packed-refs"))?);
        // Git permits readers to peel annotated tag objects when no
        // peeled or fully-peeled trait is advertised.
        out.write_all(b"# pack-refs with: sorted \n")?;
        Ok(Self(out))
    }

    pub(super) fn write(&mut self, name: &str, target: GitId) -> io::Result<()> {
        let _ = gix::refs::FullName::try_from(name).map_err(git_err)?;
        writeln!(self.0, "{target} {name}")
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_output_does_not_admit_conflicting_loose_namespaces() {
        assert!(portable_sorted_names([
            "refs/heads/a-one",
            "refs/heads/a/two",
            "refs/tags/a",
        ]));
        for names in [
            ["refs/heads/a", "refs/heads/a-one", "refs/heads/a/two"],
            ["refs/heads/A/x", "refs/heads/a-one", "refs/heads/a/y"],
            ["refs/heads/A", "refs/heads/a-one", "refs/heads/a"],
            ["refs/heads/a", "refs/heads/a", "refs/heads/a-one"],
        ] {
            assert!(!portable_sorted_names(names), "{names:?}");
        }
        assert!(!portable_sorted_names(["refs/heads/b", "refs/heads/a"]));
    }
}
