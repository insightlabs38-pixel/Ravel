# Record a portable symbolic link without switching branches

`ravel link-record docs/current --target v2.txt --branch review
--expect-native COMMIT --expect-absent -m "Point to the checked revision"`
records the exact target text in a typed native link and creates one
Commit on the inactive branch. Supply `--expect-link BLOB_ID` instead of
`--expect-absent` to replace a specific existing link. An ordinary file,
directory or case alias is not overwritten. The current branch, staged
index and working files are unchanged.

The target is resolved within the exact prior tree. It must end at an
ordinary file; every intermediate directory is checked without
following a link or submodule. Relative `..` stays within the repository.
The same complete typed graph and exact inactive-branch compare-and-set
guard apply. Use `--object-budget` to admit a larger proof explicitly.
The repository and object formats are unchanged.

`ravel materialize review --safe-links --into NEW` performs a separate
safe fresh checkout on Linux or macOS. Windows can use `--literal-links`
without a symbolic-link privilege. Fresh Git export preserves link mode
and original bytes. This does not enable adding symbolic links through
the ordinary staged index or switching an existing checkout through a
link topology.

[Real round trips](../../research/vcs/NATIVE_LINK_REAL.jsonl) retain the
exact original QOI and Ravel Git parents and add only the reviewed link.
Git strict validation covered 937 SHA-1 and 11,553 SHA-256 objects.
