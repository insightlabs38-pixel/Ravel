# Verified tree frontiers inside a single closure walk

A tree is decoded and verified once per traversal, not once for each successively deeper placement. An iterative postorder stack records each verified tree's maximum descendant-directory height. A later reference still charges its actual path depth: it is refused if depth plus height exceeds 256. An active ancestor is never treated as a verified result. Tree, Commit and Blob identities are unchanged, and each distinct Blob still follows the caller's original verification contract.

The memo is local to one walk. It does not skip an object because an earlier command, database row, timestamp, locator or ref said it was already verified. It uses the existing bounded pending work queue and an O(depth) completion stack. Tests compare exact inventories and errors to the former traversal, including depths 256/257, repeated cached aliases and changed root orders across 24 shared graph selections.

Eight interleaved optimized warm ext4 pairs used an exact archived Ravel tree. With 33 differently nested placements, physical verified Tree reads fell **792→40** and median full typed-walk time **15.05→7.87 ms** (eight wins). The single-tree control was **2.13→2.12 ms**, and a 32-root same-depth history **2.55→2.54 ms**; neither control omitted any read. Every exact typed inventory matched. This profiles traversal and full Blob verification, not a whole commit, cold I/O, or universal storage speedup.

Reproduce with `RAVEL_VERIFY_SCRATCH=EXT4_SCRATCH bash scripts/verify-frontier-holdout.sh`. [Raw physical rows](../../research/storage/VERIFIED_FRONTIER_RESULTS.csv).
