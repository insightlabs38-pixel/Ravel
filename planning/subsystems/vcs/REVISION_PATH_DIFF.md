# Committed path-only diff

```sh
ravel --json diff --name-only --from REV_A --to REV_B
```

This read-only mode reports which portable paths differ by committed Blob
identity, mode, presence, or tree shape. It binds both selectors in one
metadata read, prunes equal subtrees, and inspects changed canonical Tree
records without opening any Blob payload. A rename appears as two literal
paths; there is no rename score, line differencing, or file-content check.
Use the existing ordinary or `--stat` diff for content analysis and
`ravel verify --deep` for payload-integrity checks. JSON explicitly reports
`payload_verified: false`. Working/staged comparisons are not affected.

## Verified path-only holdout

Twelve rotations on warm ext4 used one optimized full Ravel binary (SHA-256
`b6c974b83a835edf31857dc89e9a97fea7736ae1d22283035636f315712b9fe3`).
On the actual source history ending at `b2e5797`, sixteen commits touched
78 exact paths: ordinary Ravel stats took 21.4 ms median, path-only Ravel
5.23 ms, and Git 2.46 ms using names without rename detection. All 36
reports matched the same path set. For a one-byte committed edit in a
24 MiB binary the same native path set took 23.0 → 3.99 ms; the equal
revision control was 3.34 → 3.18 ms. The stat command still does different,
content-verifying work. No Git speed parity or faster line-stat claim.

The regression test removed a changed Blob in a disposable repository:
ordinary stats refused it, while path-only mode still reported the exact
name. Removing the changed Tree also made path-only mode refuse. Ordinary
diff, JSON semantic diff, Change review and Project Snapshot tests passed.

[Raw timings and receipts](../../research/vcs/NAME_ONLY_DIFF_RESULTS.csv).
Reproduce on a local checkout containing the source pin:
```sh
python3 scripts/name-only-diff-holdout.py . \
  b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428 \
  /path/to/ravel /ext4/scratch --rounds 12
```
