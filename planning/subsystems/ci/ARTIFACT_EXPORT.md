# Verified CI artifact export

On Linux, macOS and Windows, `pipeline export-artifact` writes the
exact recorded artifact into a private sibling first. The exporter
checks its manifest, verifies each payload while copying, preserves
supported file modes, and publishes the completed directory without
replacing an existing path. Each selected output receives its own
file, including repeated payload IDs. A caller never sees partially
written files at the requested path.

A private process cut before publication can leave a staging directory
in the parent. This is not an automatic startup-cleanup protocol or a
power-loss test. Other platforms retain the marked-output fallback.
The backend's internal private materialization is not switched to this
public export route. Neither stored bytes nor Run provenance changes.

Native tests cover a real child exit, a late bad Blob, exact repair,
competing empty and occupied directories, independent files and executable
modes on Unix. A separate CLI holdout captures actual native CI outputs
before measuring complete export. It checks every file, file mode and
artifact ID and refuses identical executables.

On ext4, six alternating pairs per case compared independent optimized
executables. With a real captured 64 MiB opaque artifact, wall medians
were 156 versus 105 ms and CPU 75 versus 60 ms. For 92 small files,
wall medians were 103 versus 68 ms and CPU 18 versus 16 ms. Both layouts
favored the candidate in four of six wall pairs; timing was variable.
Peak process memory, output allocation and verified payload were
unchanged in these fixtures. The acceptance reason is the stronger
publication guarantee and elimination of the redundant verification
read, not a universal speedup.

[Raw rows](../../research/ci/ATOMIC_ARTIFACT_EXPORT_EXT4.csv).
Reproduce with `python3 scripts/atomic-artifact-export-holdout.py BASE CANDIDATE ASSET EXT4_SCRATCH 6`.
Stock private revision `5e730c9`, executable
`bbb0dd3c22aece12bf647b9f1d0296846adf9c3621e9683816f49daa22f766c0`;
trial `ce1f2c056529bfeb5ebdebbfa4a72510d153a2d2e8703364096de6ed02b438a0`.

Run output listings, exact single-artifact reads and dependency reads
now share the record-key check. A manifest must match both its own
canonical identity and the recorded output key. An inconsistent or
missing manifest is a data error rather than a silently omitted output.
The storage format and valid artifact IDs are unchanged.
