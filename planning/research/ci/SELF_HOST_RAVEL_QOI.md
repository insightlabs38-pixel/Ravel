# Ravel builds itself with an independent QOI component

An installed Linux build drove two native repositories: exact Ravel
sources at `7482c0a` and an independent checker containing the real QOI
header. The frozen Project ran Rust 1.85.1 offline, built the native CLI,
and ran its build-info and Change tests. The second task executed that
CLI, then compiled QOI and verified a byte-identical 768-byte RGB round trip.

A coordinated Change touched only the checker. Its component branch
did not move. The second Run freshly compiled and ran the checker,
while replaying just the exact Ravel build task. It was not a full
authority Run. A separate fresh full execution produced the identical
49,699,088-byte engine artifact. Exact artifact lineage points back to
the recorded Snapshot and published Change.

The compact 1,192,892-byte source archive restored both independent
components with the original Project and native repositories offline.
The extracted engine reported the exact source revision. [Receipts](SELF_HOST_RAVEL_QOI.jsonl).

Reproduce with `scripts/ravel-self-host-roundtrip.sh` and its explicit
toolchain, Cargo cache, and dedicated disposable Cargo target directory.
Set `RAVEL_SELF_HOST_QOI_GIT` and `RAVEL_SELF_HOST_QOI_PIN` for the
real codec check. This uses the explicitly trusted local provider.
