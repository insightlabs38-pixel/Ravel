# Verified local transfer on two real histories

Compare independent debug builds of baseline `075196fac262dc962ad1841fbda40636202c969e68e35005f48bc678ac6d90bc`
and receiver-frontier reuse `75e9fef7dbcb743793ec2584704f5a3684de10d27f92f95c4ff40c7c31abd55e`.
The receiver starts from a full native fetch at HEAD~16. Each measured
push and fetch uses a fresh copy of that same verified starting repository.
Six pairs per repository, alternating which build goes first.

| Imported history | Mapped objects | Delta | Median push, before → after | Median fetch, before → after |
| --- | ---: | --- | ---: | ---: |
| ripgrep, Git SHA-1 | 14,262 | 144 objects, 1,889,686 bytes | 3.22 → 2.10 s (5/6 wins) | 3.17 → 2.18 s (6/6 wins) |
| Ravel, Git SHA-256 | 10,757 | 190 objects, 2,784,253 bytes | 3.55 → 3.01 s (4/6 wins) | 3.48 → 2.86 s (4/6 wins) |

Tip, base, object counts and payload-byte receipts matched in every pair.
The first pair of each cohort also independently deep-verified both destinations.
This is a paired local-filesystem/debug observation with background build load, not an
isolated latency benchmark or an S3 performance claim.

Reproduce with `python3 scripts/real-transfer-frontier-holdout.py OLD_RAVEL
NEW_RAVEL SCRATCH ripgrep=RIPGREP_CHECKOUT ravel=RAVEL_CHECKOUT`. Use complete
named branches pointing to tips recorded in `LOCAL_TRANSFER_REAL_FRONTIERS.jsonl`;
for the second repo preserve the Git SHA-256 format. The script creates and
removes disposable source/receiver fixtures under SCRATCH.
