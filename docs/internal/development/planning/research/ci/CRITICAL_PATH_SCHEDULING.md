# Learned ready-queue ordering for isolated native builds

Completed uncached isolated-host DAG runs can provide local timing hints for a
later Run of the same pipeline and policy. Use only successful full attempts:
keep up to five bounded work-time vectors per exact configuration, and require
at least three before using the median remaining path. Samples age out after a
week. A full five-sample window tolerates one fast and one slow outlier; unstable
measurements leave the original order in place. Equal ranks keep the original
topological ordering. Tiny workloads, flat DAGs, cached runs, OCI runs, and
unsupported or unavailable timing profiles use the incumbent scheduler.

Only selection between **already ready** isolated tasks changes. Dependencies,
parallel limits, process cancellation, artifact verification, and authority
remain the same. Timed work covers task preparation and execution before
output capture; it is not historical proof of runtime or provider performance.
No timing enters a Plan, Run, artifact, release, or cache identity. The profile
has at most 128 entries; database write failures do not change Run results.

The [Ninja scheduler](https://github.com/ninja-build/ninja/blob/master/src/build.cc)
provides a build-graph precedent. Microsoft's
[BuildXL timing guide](https://github.com/microsoft/BuildXL/blob/main/Documentation/Wiki/Advanced-Features/Performance-Tuning.md)
distinguishes work-based critical paths from paths that include queue delay.
Ravel uses its measured scheduling scope and retains a conservative fallback.

Reproduce with like-for-like binaries and a native C compiler:
```sh
python3 tests/bench/host_schedule.py BASELINE CANDIDATE EXT4_SCRATCH
```
The benchmark rejects matching binaries or unequal feature profiles, and every timed
Run reproduces the exact artifact identities. The independent fixture has no
learned order and is a control for scheduling-independent variability.

## Confirmed results

Like-for-like, all-feature debug binaries compared against develop at
`5a6e34a` on Linux/ext4. Six paired actual C builds: fork/join median
977→811 ms (5/6 wins with a hint in every candidate run); chain plus
independent leaves 1,498→1,313 ms, but a useful hint was selected in just
one trial, so that aggregate change is not attributable to scheduling.
In the flat-DAG control no hint was used; timings varied among rounds and
between runs. Do not infer a general CPU saving from these measurements.

A stronger same-binary experiment froze a timing profile observed on earlier
real successful fork/join Runs, then alternated that exact profile with an
empty history. Across ten pairs, median was 1,063→814 ms
(9/10 wins), with identical full-run judgments and all six artifact IDs.
Reproduce this isolation using `--pairs 10 --profile fork_join --freeze-profile-control`.
See [matched builds](HOST_PRIORITY_RESULTS.csv) and [same-binary control](HOST_PRIORITY_FROZEN_RESULTS.csv).

## Windows trusted-host provider

The Windows Job-based isolated scheduler uses the same bounded ranking
with its own timing namespace. It records only completed, successful,
unfocused attempts after the authoritative Run has finished. Unix hints
are not imported. Dispatch still requires every dependency and the
existing reservation capacity; the ranking changes neither Run identity
nor the produced artifact IDs.

The native regression warms an actual Windows Job-based DAG and then
uses known stable costs to test order without a wall-clock assertion.
It checks exact artifacts and coverage before and after. The Windows
GNU all-target check and native test binary link passed independently.
The [native Windows 2022 job at `fe06d24`](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50684482639/job/156397299826)
also completed the actual scheduler test. This is not a Windows speedup
measurement.
