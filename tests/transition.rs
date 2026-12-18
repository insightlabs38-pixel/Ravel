use ravel::{
    format::Mode,
    object::blob_id,
    transition::{Files, Transition, between},
};

fn tree(entries: &[(&str, Mode, &[u8])]) -> Files {
    entries
        .iter()
        .map(|(path, mode, bytes)| (path.parse().unwrap(), (*mode, blob_id(bytes))))
        .collect()
}

#[test]
fn plan_is_exact_ordered_and_ignores_identical_files() {
    let old = tree(&[
        ("keep", Mode::File, b"k"),
        ("remove", Mode::File, b"r"),
        ("mode", Mode::File, b"m"),
    ]);
    let new = tree(&[
        ("keep", Mode::File, b"k"),
        ("add", Mode::File, b"a"),
        ("mode", Mode::Executable, b"m"),
    ]);
    let plan = between(&old, &new).unwrap();
    assert_eq!(
        plan.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
        vec!["add", "mode", "remove"]
    );
    assert!(matches!(plan[0].1, Transition::Add { .. }));
    assert!(matches!(
        plan[1].1,
        Transition::Replace {
            old: (Mode::File, _),
            new: (Mode::Executable, _)
        }
    ));
    assert!(matches!(plan[2].1, Transition::Remove { .. }));
}

#[test]
fn transition_refuses_directory_aliases_file_directory_changes_and_links() {
    let previous = tree(&[("Foo/a", Mode::File, b"x")]);
    let alias = tree(&[("foo/b", Mode::File, b"y")]);
    assert!(between(&previous, &alias).is_err());
    let file = tree(&[("Foo", Mode::File, b"y")]);
    assert!(between(&previous, &file).is_err());
    let link = tree(&[("outside", Mode::Symlink, b"opaque")]);
    assert!(between(&previous, &link).is_err());
    assert!(between(&link, &link).unwrap().is_empty());
}
