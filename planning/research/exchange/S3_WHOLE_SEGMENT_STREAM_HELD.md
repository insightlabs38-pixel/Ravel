# Whole segmented S3 receive: held at native contract

This is a separate experiment after selected-path export
`acc00a3`. It attempted to eliminate the full checked-part buffer for
non-resumable complete Repository and Project receives. The resumable
private stage was left unchanged. The trial placed the per-part digest
check at EOF, before complete native Blob publication.

It did not pass the existing S3 contract. Native gate: 27 passed, two
failed, and five dedicated ignores. One existing Project test requires
the segmented reader not to emit any bytes from an invalid part.
Another retained Repository test checks the specific part-identity
diagnostic. No assertion was changed or suppressed, no provider
benchmark was run and the whole reader is unchanged in production.

[Replayable experiment](S3_WHOLE_SEGMENT_STREAM_EXPERIMENT.patch).
The exact accepted path exports into a separate unpublished directory
and has its own boundary tests. Its RustFS memory result does not imply
an improvement for whole clones. Revisit only with independently
verified smaller units or a measured alternative that preserves the
no-unverified-part read contract and the resumable stage.
