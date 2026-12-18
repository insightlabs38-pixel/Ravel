# Ravel execution state

- 2026-12-18 22:40 UTC: recovered the empty repository following a delayed start. This foundation is the first implementation; no missed kickoff progress is being claimed.
- F00 checkpoint: locked Rust 2024 workspace with a library and one CLI, architecture baseline and GitHub CI definition. F01 has independent repository/Project discovery, versioned JSON, typed object-prefix and portable path syntax, bounded reads, and no-clobber file publication. Configuration and cancellation contracts remain open.
- Verified locally on Linux x86_64: locked workspace tests (16), rustfmt, strict Clippy. Hosted CI fired but checkout could not resolve the event SHA. The workflow now sets the SHA-256 Git object format and fetches history; the changed checkout still needs hosted verification. Other platforms are unverified.
- Next: advance canonical objects and private-pool storage on the tested primitives, and finish F01 configuration when its first real consumer lands. No public release or submission.
- Implement on develop; main remains the initial recovery note until a verified milestone.

- C02 raw Blob lane implemented: versioned canonical identity, streaming raw loose storage, verified exclusive publication, and an actual process-exit test. Canonical Tree, Commit, and Tag payload codecs also pass byte-level and negative tests. The verified loose pool now stores typed metadata using raw or smaller single-frame Zstd. Blob writes stream raw. Remaining: blob compression policy and broader cross-platform format/checkout qualification. Next C03 work can use the verified object API. No CLI repository writes, remote, or GC yet.
