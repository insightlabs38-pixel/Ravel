# Wide native S3 artifact recovery

The pinned private-item Ravel Rustdoc build produced 3,158 site files.
The artifact also includes a hash manifest and a landing page: 3,160
paths, 3,156 distinct Blobs, and 50,095,652 logical bytes. It is content
only; offline recovery installs no repository, Runtime, CI Run, or
deployment authority. All recovered bytes matched the original checked
output, not another run of Rustdoc.

The implementation queues up to 16 immutable parts or 16 MiB of local
payload to the existing conditional, exact-readback transport, then
confirms every batch before publishing the descriptor. A failed batch
cannot publish an incomplete descriptor. The metadata envelope is
derived separately from the native manifest because chunk receipts
include a second Blob-ID/length inventory. Old readers still reject
descriptors exceeding their read envelope.

The [receipt](S3_WIDE_RUSTDOC_ARTIFACT.json) records four cold pushes
under distinct prefixes on a single RustFS 1.1.0 loopback fixture. The
A/B/B/A times in seconds were 28.956, 5.734, 5.884, and 31.562 (median
30.259 → 5.809, 5.21× faster). Both use the same artifact ID and send the same unique
body bytes. Times include launch, remote object checks and descriptor
publication; they exclude compiling the website. A fresh independent
directory verifies every returned path and byte. This is a loopback
provider workload, not a production cloud latency claim. The fresh
fetch took 4.939 seconds with the original source and local export offline.

A separate 3,800-file test exceeds the old 1 MiB descriptor envelope,
recovers a selected path, and retransmits zero body bytes on retry. This
does not extend provider support: a remote must still honor conditional
writes before Ravel will publish there.

Use `scripts/artifact-tree-rustdoc-holdout.py` against the pinned
public Ravel Git history with `--spooled --rustfs --reference-binary
REFERENCE`, under a disposable local fixture whose endpoint and bucket
are explicitly supplied. See
[the native S3 exchange scope](../../subsystems/exchange/S3_REMOTE.md).
