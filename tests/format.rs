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
        git_witness: None,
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
        git_signature: None,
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

#[test]
fn opaque_git_witness_is_bounded_unique_and_keeps_ordinary_commit_bytes() {
    use ravel::format::{GitCommitHeader, GitCommitWitness};
    let mut commit = Commit {
        git_witness: None,
        root: blob_id(b"root"),
        parents: vec![],
        author: person(),
        committer: person(),
        message: b"same message".to_vec(),
    };
    let ordinary = MetadataObject::Commit(commit.clone()).canonical().unwrap();
    let signed = GitCommitWitness {
        source_id: vec![11; 20],
        encoding: None,
        headers: vec![GitCommitHeader::Signature {
            sha256: false,
            body: b"opaque\nfixture".to_vec(),
        }],
    };
    commit.git_witness = Some(Box::new(signed.clone()));
    let native = MetadataObject::Commit(commit.clone());
    let bytes = native.canonical().unwrap();
    assert!(bytes.starts_with(&ordinary));
    assert_eq!(
        MetadataObject::decode(Kind::Commit, &ordinary)
            .unwrap()
            .canonical()
            .unwrap(),
        ordinary
    );
    assert_eq!(
        MetadataObject::decode(Kind::Commit, &bytes).unwrap(),
        native
    );
    assert!(MetadataObject::decode(Kind::Commit, &bytes[..bytes.len() - 1]).is_err());
    let mut malformed = bytes.clone();
    malformed.push(0);
    assert!(MetadataObject::decode(Kind::Commit, &malformed).is_err());
    let mut duplicate = signed.clone();
    duplicate.headers.extend(signed.headers.clone());
    commit.git_witness = Some(Box::new(duplicate));
    assert!(MetadataObject::Commit(commit.clone()).canonical().is_err());
    let mut large = signed;
    large.headers[0] = GitCommitHeader::Signature {
        sha256: false,
        body: vec![b'x'; (64 << 10) + 1],
    };
    commit.git_witness = Some(Box::new(large));
    assert!(MetadataObject::Commit(commit).canonical().is_err());
}

#[test]
fn embedded_git_merge_tag_preserves_its_ordered_native_parent() {
    use ravel::format::{GitCommitHeader, GitCommitWitness};
    let mut commit = Commit {
        git_witness: None,
        root: blob_id(b"root"),
        parents: vec![blob_id(b"left"), blob_id(b"right")],
        author: person(),
        committer: person(),
        message: b"merge".to_vec(),
    };
    let ordinary = MetadataObject::Commit(commit.clone()).canonical().unwrap();
    let target = "ab".repeat(20);
    let body = format!("object {target}\ntype commit\ntag review-tip\ntagger Fixture <fixture@example.test> 1 +0000\n\nannotation\n").into_bytes();
    commit.git_witness = Some(Box::new(GitCommitWitness {
        source_id: vec![11; 20],
        encoding: Some(b"ISO-8859-1".to_vec()),
        headers: vec![
            GitCommitHeader::MergeTag {
                parent_index: 1,
                body,
            },
            GitCommitHeader::Signature {
                sha256: false,
                body: b"opaque fixture".to_vec(),
            },
        ],
    }));
    let native = MetadataObject::Commit(commit.clone());
    let raw = native.canonical().unwrap();
    assert_eq!(&raw[ordinary.len()..ordinary.len() + 5], b"RGIT\x03");
    assert_eq!(MetadataObject::decode(Kind::Commit, &raw).unwrap(), native);
    assert!(MetadataObject::decode(Kind::Commit, &raw[..raw.len() - 1]).is_err());
    let tags = commit.source_merge_tags().unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].name, b"review-tip");
    assert_eq!(tags[0].git_target, target);
    assert_eq!(tags[0].parent_number, 2);
    assert_eq!(tags[0].native_parent, commit.parents[1]);
    commit.parents.pop();
    assert!(MetadataObject::Commit(commit).canonical().is_err());
}

#[test]
fn tag_signature_extension_is_distinct_canonical_and_limited() {
    use ravel::format::GitTagSignature;
    let mut tag = Tag {
        target_kind: Kind::Commit,
        target: blob_id(b"target"),
        name: b"tip".to_vec(),
        tagger: person(),
        message: b"visible release notes\n\n".to_vec(),
        git_signature: None,
    };
    let ordinary = MetadataObject::Tag(tag.clone()).canonical().unwrap();
    for label in [
        "SSH SIGNATURE",
        "PGP SIGNATURE",
        "PGP MESSAGE",
        "SIGNED MESSAGE",
    ] {
        tag.git_signature = Some(Box::new(GitTagSignature {
            source_id: vec![7; 20],
            armor: format!("-----BEGIN {label}-----\nsynthetic armor\n-----END {label}-----\n")
                .into_bytes(),
        }));
        let tagged = MetadataObject::Tag(tag.clone());
        let encoded = tagged.canonical().unwrap();
        assert_ne!(encoded, ordinary);
        assert!(encoded.starts_with(&ordinary));
        assert_eq!(MetadataObject::decode(Kind::Tag, &encoded).unwrap(), tagged);
        assert!(MetadataObject::decode(Kind::Tag, &encoded[..encoded.len() - 2]).is_err());
    }
    let mut invalid = tag.clone();
    invalid.message.pop();
    invalid.message.pop();
    assert!(MetadataObject::Tag(invalid).canonical().is_err());
    let mut invalid = tag.clone();
    invalid.git_signature.as_mut().unwrap().source_id.fill(0);
    assert!(MetadataObject::Tag(invalid).canonical().is_err());
    let mut invalid = tag.clone();
    invalid
        .git_signature
        .as_mut()
        .unwrap()
        .armor
        .resize(65_537, b'X');
    assert!(MetadataObject::Tag(invalid).canonical().is_err());
    tag.git_signature = None;
    assert_eq!(MetadataObject::Tag(tag).canonical().unwrap(), ordinary);
}

#[test]
fn git_encoding_witness_retains_original_bytes_and_safe_display_independently_of_signatures() {
    use ravel::format::{GitCommitHeader, GitCommitWitness};
    let mut commit = Commit {
        root: blob_id(b"root"),
        parents: vec![],
        author: person(),
        committer: person(),
        message: b"Caf\xE9 with \x80 exact Latin-1 bytes\n".to_vec(),
        git_witness: None,
    };
    let ordinary = MetadataObject::Commit(commit.clone()).canonical().unwrap();
    for signatures in [
        Vec::new(),
        vec![GitCommitHeader::Signature {
            sha256: false,
            body: b"fixture".to_vec(),
        }],
    ] {
        commit.git_witness = Some(Box::new(GitCommitWitness {
            source_id: vec![7; 20],
            headers: signatures,
            encoding: Some(b"ISO-8859-1".to_vec()),
        }));
        let value = MetadataObject::Commit(commit.clone());
        let encoded = value.canonical().unwrap();
        assert_eq!(&encoded[ordinary.len()..ordinary.len() + 5], b"RGIT\x02");
        assert_eq!(
            MetadataObject::decode(Kind::Commit, &encoded).unwrap(),
            value
        );
        assert!(MetadataObject::decode(Kind::Commit, &encoded[..encoded.len() - 1]).is_err());
        assert!(commit.display_message().starts_with("Café with \u{80}"));
    }
    commit.git_witness.as_mut().unwrap().encoding = Some(b"ISO\nunsafe".to_vec());
    assert!(MetadataObject::Commit(commit).canonical().is_err());
}
