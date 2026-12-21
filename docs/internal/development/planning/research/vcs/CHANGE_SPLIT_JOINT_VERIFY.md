# Verify both roots of one Change split together

Both derived commits in a split point at the same frozen base. The split
can prove their shared ancestry and common immutable payloads once in one
typed deep walk. The same established pair verifier retries independent
full walks only on a typed joint work-budget error. No I/O, invalid-data,
or content error is eligible for fallback. Both partition roots must pass
before either is made visible in the existing single SQLite transaction.

Native tests remove a Blob belonging only to one derived partition in a
disposable repository, for each side independently. The split refuses
without publishing either name; restoring the missing Blob allows exact
retry. The existing file and hunk subprocess cuts and typed-budget
fallback tests passed without changing journal order or assertions.

Actual CLI alternates two exact optimized builds over one immutable
355-commit Ravel source history. A file split selects one of two edits.
A same-file hunk split selects an exact text hunk and leaves the rest in
the second proposal. Each newly named partition is independently read
back with its provenance and exact parent. All paired Tree IDs, final
original heads and source bytes matched, and each resulting repository
passed deep verification.

| Fixture | Median process CPU | Faster pairs | Median wall |
|---|---:|---:|---:|
| Real file split | 202.96 → 119.81 ms | 10/12 | 467.47 → 342.88 ms |
| Real hunk split | 188.58 → 114.30 ms | 10/12 | 426.46 → 354.56 ms |
| Tiny control | 6.40 → 6.22 ms | 7/12 | 16.55 → 16.22 ms |

Linux/ext4, stock package 71018a3, candidate executable SHA-256
`6b7736935d48cd9925bfeff5fab0103e7c6d6f3445b37440305f15487e4456fc`.
The tiny control is effectively flat. Reproduce with
`python3 scripts/change-split-joint-holdout.py OLD NEW GIT_REPOSITORY SCRATCH 71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9`.
Focused file, hunk, restack, pair-fallback, default, strict lint and
format gates passed.
