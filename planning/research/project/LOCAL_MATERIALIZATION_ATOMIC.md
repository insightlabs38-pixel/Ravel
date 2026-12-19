# Local Project materialization: publish only complete trees

The old direct destination exposed entries before the last pinned component
verified. Private sibling staging now preserves the exact read checks and
publishes one complete directory with no replacement on Linux, macOS and
Windows. Only unstaged host fallbacks need the outer incomplete marker.
A portable directory entry is not a power-loss guarantee on Windows.

A late bad Blob after successful preflight failed without a destination
or leaked stage. Exact retry, a competing empty destination, selected
dependency expansion, unchanged dirty work, and real exits after the
first verified component and immediately before root publication passed
on Linux. Focused 33 tests plus strict/default/lint/stack and protected
Project pipeline, watch, rollbacks and thin restore passed locally.

Optimized ext4 fixtures use the pinned 355-commit Ravel Git history
71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9
(570 full files, 569 selected) and the exact 10,022,948-byte dd9cfe6
compressed build as a non-text control. All 48 initial plus 72 rotated
rows matched the per-fixture Snapshot, file counts, bytes and modes. The
matched receipts also check that the Project ref and dirty files don't move.

| Six rotated warm pairs | Direct baseline | Lean atomic | Atomic with outer marker |
| --- | ---: | ---: | ---: |
| History, full | 752.85 ms | 702.03 ms | 691.14 ms |
| History, selected | 845.46 ms | 878.85 ms | 623.07 ms |
| Opaque, full | 30.22 ms | 32.17 ms | 32.15 ms |
| Opaque, selected | 27.40 ms | 25.72 ms | 29.49 ms |

The marker arm's first selected-history run was slower (685.41 to 899.65
ms median), opposite the rotated confirmation. No blanket speedup is
claimed. Lean staging had mixed wall time, lower median process CPU in
all four rotated cohorts, and avoids a redundant marker write inside
private staging. Admit for correctness, not the timing.

Use scripts/local-project-materialization-holdout.py BASE NEW GIT PIN
OPAQUE_FILE SCRATCH --prior-atomic MARKER_BINARY --pairs 6.
The earlier marker variant is reproducible by applying
LOCAL_MATERIALIZATION_MARKER.patch to the admitted source.
