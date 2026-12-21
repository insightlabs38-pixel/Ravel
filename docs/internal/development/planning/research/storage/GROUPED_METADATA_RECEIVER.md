# Grouped metadata in fresh packed filesystem clones

The already explicit `remote clone --packed` now groups 512–65,536
distinct native metadata records in one private immutable file. Each
record keeps its existing logical ID and wire codec; the typed reader
checks its extent and canonical ID before returning it. Small packed
clones retain their prior layout. Ordinary clone, bundle restore,
shared pools, remote history semantics and live migration are unchanged.
Subsequent new commits are ordinary loose records. A grouped receiver
declares schema 18 before READY; older readers refuse the repository.
Export a normal native archive if an older reader must consume it.

Two fresh-receiver process cuts left no destination. Native tests also
refused a missing declared file, reopened with the original exact head,
wrote a new loose Commit on the packed parent, and verified an ordinary
clone of the updated history. The ext4 CLI test independently verified
all working paths, bytes, modes, transfer receipts and typed object
counts; the pre-group reader refused both reading and staging in the new
receiver, but verified the newly emitted ordinary bundle. This is not
an online migration or old-reader fencing mechanism for an existing pool.

| Alternating full CLI pairs | Existing packed clone | Grouped clone | Allocated repository metadata |
| --- | ---: | ---: | ---: |
| Ravel, 355 commits, six first-trial pairs | 2.240 s | 1.103 s (6/6) | 24,920,064 → 16,252,928 B |
| Ravel, same history, two final confirmation pairs | 2.416 s | 0.990 s (2/2) | 24,920,064 → 16,252,928 B |
| ripgrep, 291 commits, six final pairs | 557.23 ms | 192.12 ms (6/6) | 6,914,048 → 2,842,624 B |
| Tiny, six final pairs | 25.21 ms | 25.87 ms (2/6) | 196,608 B unchanged |

The full clone cost includes closure checking, metadata/Blob placement,
a working checkout, and publication. Peak process RSS on the first
Ravel cohort was 18,928→17,982 KiB; for ripgrep 18,700→18,172 KiB.
Ravel point and deep CLI readings were mixed. The faster isolated
[native graph experiment](METADATA_LAYOUT.md) is a distinct measurement.
There is no generic latency, WAN, or Windows performance claim.

The first ripgrep working-tip attempt stopped before measurement: its
`HomebrewFormula` symlink is not supported by the normal native
materializer. Both arms instead use the same deterministic private
child `6b919103802a95c56393c260df1288fdc51ca893` removing that one link,
retaining the complete original 290-commit ancestry. This is not new
symlink support.

Reproduce with `python3 scripts/grouped-metadata-clone-holdout.py OLD NEW RAVEL_GIT RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 6`;
optional case names are `ravel ripgrep tiny`. Both binaries were
independently rebuilt with the same release features and a native C
child meter. The baseline source is `56dc52c`. First-pair-cohort
executables were `5518c65f…` and `60b42b5e…`; the
[original framing-bound patch](GROUPED_CLONE_FIRST_TRIAL_BOUND.patch)
reconstructs the original timed code from the final source. Final
executables have SHA-256
`f3c6d31d3bc92ae8ff4e8857158b3699d66d6d5ea0ada416d38eb3547316495d`
and `ed3fc792168a010dc943f5fcdaca179a6c38f293deaa2fdfe7be24a0ec5ea7b8`.
The final budget accounts for each wire envelope in addition to the
existing decoded transfer limit.

[First Ravel pairs](GROUPED_CLONE_RAVEL_FIRST_EXT4.csv) ·
[Final Ravel pairs](GROUPED_CLONE_RAVEL_FINAL_EXT4.csv) ·
[Final ripgrep pairs](GROUPED_CLONE_RIPGREP_FINAL_EXT4.csv) ·
[Final tiny pairs](GROUPED_CLONE_TINY_FINAL_EXT4.csv).

A separate native Project using the first exact trial and two real
components made a 45,427,847-byte full base and a 3,485-byte thin
increment after one loose edit on top of the grouped clone. With both
original components absent at their original paths, native deep
verification and exact materialization restored 571 files.
[Independent receipt](GROUPED_CLONE_OFFLINE_PROJECT.json); reproduce
with `python3 scripts/grouped-project-offline-proof.py RAVEL RAVEL_GIT EXT4_SCRATCH`.
