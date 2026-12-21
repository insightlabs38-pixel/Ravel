# Tracked status parent-handle reuse (held)

The Unix experiment reuses one no-follow parent for adjacent tracked paths,
hashes each file independently and re-resolves the full original path before
accepting reused observations. A focused regression renames and replaces the
directory between observations and verifies rejection. The final variant only
tries the optimization at 64 or more tracked/indexed rows.

Local ext4 release binaries, alternating paired CLI invocations, matching JSON
hashes per pair including dirty and untracked paths. The 3,072-file dense
fixture improved twice. Final median milliseconds, ten pairs per cell:

| Fixture | Clean | Dirty | Untracked |
|---|---:|---:|---:|
| Dense | 22.88→20.47 (7/10) | 21.58→18.57 (8/10) | 24.25→21.28 (9/10) |
| Ravel checkout | 14.58→16.16 (5/10) | 12.64→11.38 (6/10) | 13.67→12.20 (8/10) |
| Six large files | 9.26→8.69 (6/10) | 7.39→7.32 (5/10) | 7.58→7.63 (5/10) |

The earlier broad repeat also favored dense clean/dirty/untracked (10/12,
11/12 and 10/12), but ordinary checkout controls did not consistently benefit.
No default change: the extra revalidation can cost more than it saves on short
runs of sibling files, and a temporary rebind may reject the whole status
rather than reporting individually observed paths. A future candidate should
only engage on genuinely long contiguous groups and prove its observation
semantics before measuring again.

The patch applies independently to the original status source (0b4cc19 onward
through ff96361). Native regression, Git (12), index (10), status (8), strict
Clippy, default check and formatting passed. This was not a Windows capability
change.
