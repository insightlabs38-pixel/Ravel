# Inherited archive Blob reads (held)

The private backup-chain prototype avoids rehashing base payloads before
ingesting each increment. It still checks the typed base inventory,
requires the exact strict ancestor, deeply verifies both inherited and
new payloads at every disposable ref publication, and runs the final
independent deep verification. Ordinary receiving was not changed.
The native corruption fixture damaged an inherited-only Blob without
changing its readable envelope. The checked publication rejected it and
created no ref. Restoring the exact bytes allowed full retry.

Real ext4: 355 Git-derived Ravel commits, a 9.92 MB already compressed
opaque file and 10 small alternating raw/compact increments. Six AB/BA
pairs compared complete CLI receipts and verified archive bytes did not
change. Both executables independently refused out-of-order inputs and
a damaged final record. The tiny control used two increments.

| Fixture | Wall median | Wall wins | CPU median | CPU wins |
|---|---:|---:|---:|---:|
| Actual history | 6.744 → 7.202 s | 1/6 | 3.948 → 3.888 s | 3/6 |
| Tiny | 70.12 → 66.71 ms | 4/6 | 14.93 → 14.16 ms | 3/6 |

**No native change.** Isolating a redundant payload read did not yield
a repeatable reduction in end-to-end work. Measure how much time spent
reopening historical metadata and syncing the receiver can actually
be removed before trying another private-chain policy. Keep each archive
fully checked before treating its tip as valid.

The patch replays on exact 71018a3 and passed compact bundle, individual
bundle/restore, strict, minimal-feature, and format gates. Candidate
executable SHA-256:
`4de3b186c3c8439a4af4789828331c24cf1dab8edd494ae76cfca6b998cd8bce`.
Reproduce with
`python3 scripts/archive-chain-holdout.py OLD NEW GIT SCRATCH OPAQUE SOURCE_PIN --rounds 6 --increments 10`.
