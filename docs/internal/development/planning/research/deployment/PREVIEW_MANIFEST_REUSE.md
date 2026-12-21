# Reuse exact artifact manifests during a static rollout

During one composition, Ravel now decodes a given verified Artifact
manifest once. The cache key is the full native Artifact ID. Another
mount still pays its full logical route byte charge, checks every
mounted path and verifies selected Blob data under the existing
body-sharing rule. Another attempt or generation reads the native
manifest again. Standalone preview still takes ownership of its exact
unmounted paths and does not create a mount cache.

A 1 MiB fixture permits exactly 32 aliases and rejects a 33rd before
building responses, despite physical sharing. Mutating the disposable
manifest after that load causes the next generation to refuse while the
already verified site keeps its original bytes.

The real fixture records source, commits an explicit Project pipeline,
attests the exact Snapshot with the full fresh Run, then separately
promotes a native Project rollout and checks HTTP bytes for every
route. Every matched pair has the same release identity and response
hash. The dense case mounts 63 actual 64 KiB outputs plus an index under
8 aliases; the other cases mount 1 small output plus the index.

| Actual loopback case | Median promotion CPU (before → after) | Faster |
|---|---:|---:|
| 8 wide aliases | 11.73 → 8.57 ms | 6/8 |
| 32 tiny aliases | 14.03 → 9.10 ms | 8/8 |
| One tiny route | 7.49 → 6.94 ms | 6/8 |

Workload scope: Linux/ext4 process CPU, ordinary tools, quiet alternating
pairs. HTTP validation is outside timed promotion. These results do not
infer external hosting or arbitrary service-latency gains. An independent
A/B composition holdout confirms the effect on repeated manifests,
with one wide route and eight distinct wide routes as controls.

Reproduce with `python3 scripts/project-static-manifest-holdout.py OLD NEW SCRATCH`.
The native decomposition is
`RAVEL_STATIC_BENCH_DIR=SCRATCH cargo test --locked --release --all-features --lib repeated_manifest_composition_holdout -- --ignored --nocapture`.
Stock was exact full package 71018a3; the candidate build reports its
preview source hash. Focused all-features preview, deployment (4),
Snapshot (19), strict Clippy, minimal features and formatting passed.

The separately acquired repeat (ten pairs per case) strengthened the
small-artifact alias result: **11.16 → 6.69 ms CPU**, 10/10 faster, and
**13.81 → 9.23 ms wall**, 10/10. The wider repeated case was only
9.44 → 9.18 ms CPU (6/10) and one tiny mount was flat. Claim the repeatable
many-alias win, not a general wide-release speedup. The separate
[repeat receipts](PREVIEW_MANIFEST_CLI_REPEAT.csv) record every pair.
