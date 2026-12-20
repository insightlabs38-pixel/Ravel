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

## Limit a diff to literal paths

Repeat `--path PATH` with up to 32 literal files or directory prefixes.
Working diff opens only selected tracked paths. Committed and staged
diffs still determine exact renames across the entire change set, so a
rename that enters or leaves the selected scope remains one rename and
duplicate-content moves remain ambiguous. Payload checks are done for
reported rows, not arbitrary out-of-scope paths. Committed `--name-only`
keeps its metadata-only semantics and lists selected changed names
without inferring renames. None of these results is a full content audit.

Nine rotated optimized Linux/ext4 pairs per case matched each scoped
result to the filtered original report and both full reports byte for
byte. Working scope median went from 10.34 to 6.08 ms on actual Ravel
source, 29.11 to 4.80 ms with 3,072 paths, and 13.34 to 5.81 ms on the
2 MiB-file control (9/9 faster for each). Scoped staged/committed gains
were smaller for ordinary files; large edited payloads were the
strongest case. Full-comparison timings were mixed (the largest
difference was 13.73 to 14.40 ms for unchanged-scope large committed
diff). This is a narrower-operation speedup, not a full-report speedup.
[Paired receipts](../../research/vcs/DIFF_PATHS_EXT4.csv). Reproduce with
`python3 scripts/diff-path-holdout.py OLD NEW RAVEL_GIT EXT4_SCRATCH GIT_REV`.
