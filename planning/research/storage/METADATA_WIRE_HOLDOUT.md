# Held: combine small verified metadata envelope and payload reads

The candidate reused a 4 KiB wire buffer per exact native verification walk,
while retaining complete file length, EOF, typed frame, codec and native
object identity checks. Larger objects retained the bounded fallback.
Malformed and rechecked files, affected archive/live-pack/verify tests,
default and strict lint, and the 1 MiB main stack passed.

The exact optimized CLI comparison used base `38902e1` and its private
full archive (SHA-256 `b438771d75b86becabf872fb5c3ca63a080c8277c058ca87dead7ef199191a66`),
and a matching full-feature candidate
`4b6165b8f2fd61f7293e754d30c46688593225bed439e5df5cd90c3a6166160b`.
Two independent 10-pair cohorts produced **200 byte-identical verification
receipts**, but the candidate did not improve the overall path reliably.
The 290-commit real ripgrep input went from 20.43→19.61 ms process CPU in
the first cohort, then from 21.17→24.42 ms in the independent repeat.
Compressed model trees were only 3–4% faster by medians; the raw,
large-frame fallback and Blob-dominated controls did not justify
adoption. No production code changed.

[Raw receipt rows](METADATA_WIRE_HOLDOUT.csv).
[Runnable candidate patch](METADATA_WIRE_HOLDOUT.patch).
Use the existing `scripts/metadata-decode-holdout.py` with the pinned
ripgrep fixture in [the decoder reuse study](METADATA_WALK_DECODER.md).
