# Bounded canonical Project header comparison

Named, ordinary, incremental and Project bank readers still require the
complete byte-exact canonical JSON header. At 4 MiB and above they now compare
the serialization against the input through a 32 KiB buffer rather than
keeping a second full encoded header. Smaller records keep their existing
path. This uses the same exact checking previously used by the S3 descriptor
reader. No format, archive checksum, identity, retention or publication
check changes.

An actual 7,596,978-byte archive header represented 1,728 Snapshots over
16 independent native repositories, one based on the real 290-commit
ripgrep input. A 21,722-byte, four-Snapshot archive was the control.
Across two eight-pair acquisitions per size, all 64 receipts and installed
refs independently verified. In the exact final repeat, process peak RSS
for the wide archive fell **33.97→30.48 MiB** in all eight pairs and CPU
**1.03→0.84 s** in all eight. The first acquisition also saved RSS in
all eight, with variable CPU; wall time is not a supported general win.

[First acquisition](PROJECT_CANONICAL_WIRE_FIRST.csv), [exact repeat](PROJECT_CANONICAL_WIRE_REPEAT.csv).
Generate both fixtures with the ignored native `emit_wide_project_wire_fixture`
test and an imported compatible ripgrep repository, passing the existing
empty fixture directory as `RAVEL_WIRE_FIXTURE_ROOT` and the repository
as `RAVEL_WIRE_SOURCE_REPO`. Then run
`python3 scripts/project-header-wire-holdout.py OLD NEW FIXTURE EXT4_SCRATCH`.
The exact final Linux executable SHA-256:
`13e94c569c9a0a641b483ef658295299680a05419e8f7554f820c80e70b50e65` and
`424f594dbf6b90b0e8431ac66be915ee52c192f59c2e0822abd2166c2c051a98`.
