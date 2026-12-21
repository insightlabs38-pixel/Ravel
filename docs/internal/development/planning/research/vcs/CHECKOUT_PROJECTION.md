# Verified paired checkout projection

This comparison holds verification and journal behavior constant. Legacy
checkout flattens both immutable Trees into separate path maps and then
checks their union. The paired implementation checks every Tree, uses
one typed decode when the two sides name the same Tree, and holds full
path records only for actual changes. It verifies portable names and
charges each side against the existing entry limit. Case aliases and
conservative budget-boundary cases fall back to the established full
planner. Either implementation must reject a missing or invalid
unchanged Tree and use the same journal and destination preimages.

This is intentionally stronger than a read-only [Git tree comparison](https://git-scm.com/docs/git-diff-tree),
which describes the difference between two tree objects. Ravel's
ordinary worktree transaction still verifies the complete immutable tree
inventory before writing. It does not reread every unaffected file body,
and a separate deep verification remains available for that purpose.

## Complete CLI switches

The two distinct full Rust debug executables used the same local Linux
checkout for each pair, identity, destination bytes, metadata and
verification contract. An excluded warmup preceded six alternating
pairs. The harness verified the exact active Commit, affected bytes,
clean tracked index, reverse restoration, and independent deep
verification. Profiles differ only in checkout plan implementation
among the timed commands. Times below are the median forward wall
clock, not theoretical throughput.

| Pinned source | Tracked paths | Changed | Legacy | Paired |
| --- | ---: | ---: | ---: | ---: |
| ravel | 1,565 | 1 | 126.7 ms | 51.6 ms |
| ravel | 1,565 | 96 | 367.0 ms | 339.0 ms |
| ripgrep | 231 | 1 | 59.0 ms | 52.5 ms |
| ripgrep | 231 | 43 | 159.3 ms | 148.6 ms |


## Wide metadata-only control

The separate traversal measurement used 120,000 committed paths across
120 distinct Trees. Both implementations produced identical ordered
rows in each trial. This isolates planning and is not a timed end-to-end
switch; process timing and RSS are recorded separately in the CLI rows.

| Changed paths | Legacy | Paired |
| ---: | ---: | ---: |
| 1 | 1389.4 ms | 296.1 ms |
| 40,081 | 1590.5 ms | 877.9 ms |


The released architecture does not ship either an experimental selector
or an on-disk representation change. These are observed debug results
on the pinned inputs, not optimized-build, filesystem, or operating
system guarantees. Raw evidence: [CLI pairs](CHECKOUT_PROJECTION_REAL.jsonl)
and [planner pairs](CHECKOUT_PROJECTION_PLANNER.csv).

Reproduce the planner comparison with
`cargo test --locked --all-features --lib compare_wide_verified_checkout_paths -- --ignored --nocapture`.
The matching CLI harness is `scripts/checkout-projection-holdout.py`.
The baseline source is
`094a5876a06eec36ec556a132671a4e3b9eca297914b693bcff73cc8343f6fbc`.

- Baseline executable SHA-256: `8d2c34340aea213e1a9d402b9de9e8b8846670bc06aa3e06a0220c763f4d3051`
- Paired executable SHA-256: `1eb36ef8ae27f17facac1d74dfdc1fca6d537fd0c76260a7f053da33973d17a9`
