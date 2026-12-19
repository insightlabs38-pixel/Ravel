# Adjacent artifact parent reuse: held

A private-only candidate retained one anchored parent directory handle
across adjacent siblings. Native process-cut, exact-mode and independent
file cases, pipeline, parallel and cache tests passed. Both binaries were
rebuilt separately and the real CI artifact fixture used the small native
CPU/RSS meter. Every paired result matched bytes, executable mode, identity
and physical file allocation.

The targeted 92-sibling case did not improve: wall median 76.5 to
81.5 ms (one of six candidate wins) and CPU 14.3 to 15.8 ms (three of six).
The separate-directory control was 77.6 versus 78.2 ms. The 64 MiB control
favored the candidate, 124 to 84 ms, but it does not isolate a sibling
benefit: only one repeated parent lookup is removed there, and the arm
was variable. No default is changed.

[Raw ext4 pairs](ARTIFACT_PARENT_GROUP_EXT4.csv) and
[replayable experiment](ARTIFACT_PARENT_GROUP_EXPERIMENT.patch).
