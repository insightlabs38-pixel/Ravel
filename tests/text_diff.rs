use ravel::text_diff::{EditKind, TextKind, compare_lines};

#[test]
fn lines_keep_exact_bytes_and_stable_coordinates() {
    let value = compare_lines(
        Some(b"keep\nleft\nlast"),
        Some(b"keep\nright\nlast\n"),
        true,
    );
    assert_eq!(value.inserted, Some(2));
    assert_eq!(value.deleted, Some(2));
    assert_eq!(
        value
            .edits
            .iter()
            .map(|e| (&e.kind, e.line, e.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (&EditKind::Remove, 2, "left\n"),
            (&EditKind::Remove, 3, "last"),
            (&EditKind::Add, 2, "right\n"),
            (&EditKind::Add, 3, "last\n"),
        ]
    );
    let unchanged = compare_lines(Some(b"repeat\nrepeat\n"), Some(b"repeat\nrepeat\n"), true);
    assert_eq!(unchanged.inserted, Some(0));
    assert_eq!(unchanged.deleted, Some(0));
    assert!(unchanged.edits.is_empty());
    let stats = compare_lines(Some(b"x\ny\nx\n"), Some(b"y\nx\nz\n"), false);
    assert_eq!((stats.inserted, stats.deleted), (Some(1), Some(1)));
    assert!(stats.edits.is_empty());
}

#[test]
fn binary_and_large_edits_do_not_claim_text_statistics() {
    for bytes in [&b"abc\0def"[..], &b"\xff"[..]] {
        let report = compare_lines(Some(bytes), Some(b"new"), true);
        assert_eq!(report.kind, TextKind::Binary);
        assert_eq!(report.inserted, None);
    }
    let too_many_a = b"x\n".repeat(1010);
    let too_many_b = b"y\n".repeat(1010);
    let report = compare_lines(Some(&too_many_a), Some(&too_many_b), false);
    assert_eq!(report.kind, TextKind::Omitted);
    assert_eq!(report.deleted, None);
    assert_eq!(
        compare_lines(None, Some(b"new"), true).kind,
        TextKind::Omitted
    );
}

#[test]
fn line_output_budget_preserves_exact_counts_without_partial_edit_lists() {
    let added = b"+\n".repeat(5000);
    let report = compare_lines(Some(b""), Some(&added), true);
    assert_eq!(report.inserted, Some(5000));
    assert_eq!(report.deleted, Some(0));
    assert!(report.edits.is_empty());
    assert!(report.edits_omitted);
}
