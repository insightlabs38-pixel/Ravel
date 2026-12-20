# Reuse the verified metadata decoder within a Commit ancestry walk

Each reachability walk reuses the existing bounded decoder for native
metadata. Independent histories still independently verify every
visited Commit. Nothing caches an object proof, shares decoder state
across repositories, opens Blob payloads, alters graph ordering or
changes the ancestry limits or storage format.

Whole optimized Linux/ext4 CLI process CPU medians in two interleaved
ten-pair acquisitions (old → new, milliseconds). Every pair returned
byte-identical JSON. These are warm local commands, not WAN or generic
storage claims.

| History | Command/layout | First CPU | Repeat CPU |
| --- | --- | ---: | ---: |
| Ravel | merge-base, loose | 8.59 → 5.74 | 9.13 → 5.75 |
| Ravel | merge-base, grouped metadata | 8.02 → 4.99 | 7.56 → 4.67 |
| Ravel | local remote compare, mixed layouts | 14.95 → 8.50 | 13.97 → 8.16 |
| ripgrep | merge-base, loose | 6.40 → 5.56 | 6.03 → 5.41 |
| ripgrep | merge-base, grouped metadata | 5.00 → 4.24 | 5.02 → 4.26 |
| ripgrep | local remote compare, mixed layouts | 8.45 → 6.75 | 8.71 → 6.76 |

The first ripgrep fixture stopped before timing because the working
tip retains an unsupported symlink. Both measured acquisitions used
the same deterministic private child without that one link, retaining
its full original ancestry. This does not add symlink support.

[First pairs](ANCESTRY_CODEC_EXT4.csv) and [reverse-start repeat](ANCESTRY_CODEC_EXT4_REPEAT.csv).
Run `python3 scripts/ancestry-codec-holdout.py BASELINE CANDIDATE RAVEL_GIT RIPGREP_GIT EXT4_SCRATCH`
and repeat with `--reverse-first`. The baseline is `e294333`.
Executable SHA-256: baseline
`108d404df21f8c6df47c36f5bd7ff463f527a5109402726971a79ce5f2542ac1`,
candidate
`5556d38cac82936782f258ae9146120c4bd4fa63f39b800007a2890384f33704`.
