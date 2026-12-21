# Prove benchmark executable identity before timing

Native dependency caches are useful, but a new source checkout does not
by itself force Cargo to rebuild the last crate in a shared target
directory. In one segmented-transfer CLI experiment, different sources
produced the same cached executable. Its full-CLI table was invalidated;
the independent test that selected each width inside one binary remained
valid.

For distinct source variants: record changed source and binary hashes,
clean only the Ravel package outputs before each build (keeping dependency
caches), retain each finished executable separately, and fail before
timing if hashes match. Prefer a behavioral probe as a second guard
where possible. Whole-package qualification also checks the binary's
embedded source revision against the verified archive. A deliberate
same-binary test must vary an actual verified mode/parameter and label
that design; a deliberate A/A timing control is not an A/B result.

The local workspace/materialization and S3 comparison drivers enforce
their distinct-binary contracts before opening any benchmark fixture.

## Measure the executable, not the fixture launcher

Distinct binaries are necessary but not sufficient for a peak-memory
claim. The first selected-S3 export run reported the same ~29 MiB
peak for a 72 MiB download and a tiny unchanged control. The Python
fixture had already allocated its corpus buffers before launching the
CLI. The resulting child RSS floor made that column uninformative,
even though the executable hashes, verified exports and time pairs
were distinct and valid.

Use `scripts/s3-holdout-child-usage.c` or a separately qualified small
launcher to start the timed executable, not the already inflated
fixture process. Keep a small negative control, collect child rather
than fixture RSS, and validate the meter configuration in the
reproducer. Preserve rejected raw rows with their limitation labelled;
never use a flat inherited floor as evidence of equal memory demands.
