use ravel::{
    format::{Commit, Identity, Kind, MetadataObject, Mode, Tag, TreeEntry},
    object::blob_id,
};

fn person() -> Identity {
    Identity {
        name: b"Example".to_vec(),
        email: b"example@example.test".to_vec(),
        seconds: -3,
        offset_minutes: -300,
    }
}

#[test]
fn golden_tree_encoding_keeps_byte_names_and_modes() {
    let id = blob_id(b"abc");
    let tree = MetadataObject::Tree(vec![TreeEntry {
        name: vec![0xfe],
        mode: Mode::Executable,
        child: id,
    }]);
    let mut expected = vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0xfe, 2];
    let digest = id.to_string();
    for i in (0..digest.len()).step_by(2) {
        expected.push(u8::from_str_radix(&digest[i..i + 2], 16).unwrap());
    }
    assert_eq!(tree.canonical().unwrap(), expected);
    assert_eq!(MetadataObject::decode(Kind::Tree, &expected).unwrap(), tree);
    assert_ne!(tree.id().unwrap(), blob_id(&expected));
}

#[test]
fn commit_order_is_semantic_and_duplicate_parents_are_rejected() {
    let a = blob_id(b"parent-a");
    let b = blob_id(b"parent-b");
    let mut commit = Commit {
        root: a,
        parents: vec![a, b],
        author: person(),
        committer: person(),
        message: b"message".to_vec(),
    };
    let original = MetadataObject::Commit(commit.clone());
    assert_eq!(
        MetadataObject::decode(Kind::Commit, &original.canonical().unwrap()).unwrap(),
        original
    );
    commit.parents.reverse();
    assert_ne!(
        MetadataObject::Commit(commit.clone()).id().unwrap(),
        original.id().unwrap()
    );
    commit.parents.push(a);
    assert!(MetadataObject::Commit(commit).canonical().is_err());
}

#[test]
fn tag_and_tree_decoders_refuse_trailing_data_and_unknown_modes() {
    let id = blob_id(b"abc");
    let tag = MetadataObject::Tag(Tag {
        target_kind: Kind::Blob,
        target: id,
        name: b"tip".to_vec(),
        tagger: person(),
        message: vec![],
    });
    let mut bytes = tag.canonical().unwrap();
    assert_eq!(MetadataObject::decode(Kind::Tag, &bytes).unwrap(), tag);
    bytes.push(0);
    assert!(MetadataObject::decode(Kind::Tag, &bytes).is_err());
    let tree = MetadataObject::Tree(vec![TreeEntry {
        name: b"a".to_vec(),
        mode: Mode::File,
        child: id,
    }]);
    let mut bytes = tree.canonical().unwrap();
    assert!(MetadataObject::decode(Kind::Tree, &bytes[..bytes.len() - 1]).is_err());
    bytes[13] = 9;
    assert!(MetadataObject::decode(Kind::Tree, &bytes).is_err());
    assert!(MetadataObject::decode(Kind::Tree, &u32::MAX.to_le_bytes()).is_err());
}

#[test]
fn canonical_decoder_requires_tree_order_and_complete_fields() {
    let make = |name: &[u8]| TreeEntry {
        name: name.to_vec(),
        mode: Mode::Directory,
        child: blob_id(b"entry"),
    };
    for names in [
        [b"b".as_slice(), b"a".as_slice()],
        [b"a".as_slice(), b"a".as_slice()],
        [b".".as_slice(), b"a".as_slice()],
    ] {
        let tree = MetadataObject::Tree(names.into_iter().map(make).collect());
        assert!(tree.canonical().is_err());
    }
    let tree = MetadataObject::Tree(vec![make(b"a"), make(b"b")]);
    let bytes = tree.canonical().unwrap();
    for end in 0..bytes.len() {
        assert!(MetadataObject::decode(Kind::Tree, &bytes[..end]).is_err());
    }
    let mut duplicate = bytes;
    duplicate[4 + 42 + 8] = b'a';
    assert!(MetadataObject::decode(Kind::Tree, &duplicate).is_err());
}
