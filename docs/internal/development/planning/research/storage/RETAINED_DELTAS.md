# R37: depth-one deltas after actual retained pins

**Decision: no native format change.** Depth-one newest-first endpoint deltas look useful for dense source histories, but the read cost and scattered pin/ELF controls do not support an automatic choice yet. Oldest-first bases conceal significant pruning costs.

The experiment writes real self-contained files with typed rows, native Blob IDs, actual index/framing bytes, and one independently verified whole anchor at most. It reads those files back and verifies every requested body. Compared whole Zstd-3, compressed prefix/suffix deltas and content-defined copied spans, with both anchor directions. A delta must save at least 10% within its complete framed row. For unchanged-layout retention it includes every additional whole anchor still needed. It also rebuilds last-one and last-four survivor sets, and tests sparse old/middle/new pins. This is not the production pack format or a range-read proof.

Holdouts: 39 exact version bodies, four actual Ravel module histories, four Linux Ravel executables from verified builds, their already-compressed packages, and independent binary controls. Three warm ext4 runs rotate strategy order, and each read measurement alternates traversal direction. Files were actually written and synced; allocation is `st_blocks × 512`. Read bytes are encoded bodies read from the file, including each anchor read, not page-cache misses. Encode/verify values are same-run elapsed times from the Rust 1.85.1 debug-profile experiment, not Git-normalized CPU claims. Exact corpus identities and raw rows are adjacent.

| Comparison | Whole Zstd-3 | Selected trial | Result |
| --- | ---: | ---: | --- |
| Four source histories, full | 163,840 allocated bytes | 102,400 newest endpoints | −37.5%; warm verify 4.09 → 5.63 ms |
| Source newest four, retained layout | 110,592 | 69,632 newest endpoints | −37.0%; no extra anchors |
| Source newest only | 40,960 | 40,960 newest endpoints | newest anchor already whole |
| ELF full history | 34,705,408 | 32,907,264 content spans | −5.2%, but encoded bytes read 34.70 → 50.14 MB |
| ELF newest only, older anchors | 8,716,288 | 16,412,672 content spans | +88.3% because one old anchor survives |
| ELF mixed pins, newest anchors | 25,952,256 | 32,907,264 content spans | +26.8%; reversing is not a general retention fix |

Newest endpoints roughly doubled encoding time on the source group. Endpoint policy also regressed the mixed pins on the Project workspace history when judged by its own file bytes, despite a favorable aggregate. Neither scheme admitted a delta in the archive/random controls; searching still cost time. Real self-contained Git packs, `--depth=1 --window=4 --threads=1` over the same bodies, provide a stronger reference rather than a Ravel compatibility target (36,986 complete pack-plus-index bytes across all four source histories, and 21,197,479 bytes for all four ELF versions; see raw Git rows). Equivalent repacked survivor results are distinct from simply retaining old pack rows.

Reproduce: `python3 scripts/retained-deltas-holdout.py prepare --git-root . --revision 9724de22ac9d88f95e503df451ec21063b531b6829f8e42ca7a44b8dc629d3d4 --output NEW_CORPUS --packages PACKAGE_04cf PACKAGE_3f61 PACKAGE_ad84 PACKAGE_af92`. Run `cargo test --locked --test retained_deltas compare_retained_delta_profiles -- --ignored --nocapture` with `RAVEL_DELTA_CORPUS`, `RAVEL_DELTA_SCRATCH`, and `RAVEL_DELTA_ROTATION` set to 0, 2 and 4. The Git reference is `python3 scripts/retained-deltas-holdout.py git --corpus CORPUS --scratch EXT4_SCRATCH`.

[Git's pack and delta policy](https://git-scm.com/docs/git-repack.html) explains why bounded depth/window and actual base bytes matter. [RubikFS, FAST ’26](https://www.usenix.org/conference/fast26/presentation/huang) motivates similarity grouping, but immutable image results do not establish a win for mixed mutable pins. Revisit with measured root lifetimes and a joint storage/read cost before adding an on-disk representation.
