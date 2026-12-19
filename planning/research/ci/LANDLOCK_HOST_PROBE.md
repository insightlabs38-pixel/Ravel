# Linux native filesystem restriction: capability probe only

On the development runner, `uname -sr` reported Linux 6.18.64, but the
unprivileged Landlock ABI query returned ENOSYS. A kernel release number
does not establish that this execution environment exposes the facility.
No rules were installed, no process was launched with a claimed policy,
and no Ravel provider was enabled. Docker remains a separately tested
hosted provider; trusted-host execution is not a sandbox.

The [Linux kernel interface](https://docs.kernel.org/userspace-api/landlock.html)
distinguishes file hierarchy controls (including ABI 2 link/rename and
ABI 3 truncate) from ABI 4 TCP port controls. Filesystem rules alone do
not provide full network or syscall isolation. A future explicitly
scoped Linux provider should require the selected rights, a bounded
inherited-descriptor set and successful enforcement before dispatch,
never silently fall back to trusted-host execution. The
[Rust binding](https://docs.rs/landlock/latest/landlock/) exposes a
hard-requirement compatibility mode as one candidate for that behavior.

Re-run the version-only probe with
`cc -O2 -Wall -Wextra -Werror scripts/landlock-abi-probe.c -o ABI_PROBE`
and then `ABI_PROBE`. A successful query would still need a separate
actual qualification demonstrating ordinary fixture writes succeed only
within the admitted tree and that forbidden reads/writes are denied.

## Filesystem enforcement, separate from provider enablement

The new probe requires actual ABI 3 or later, installs the complete
selected filesystem ruleset in a disposable child, and verifies reads,
writes, truncate and ordinary changes in one owned subtree. Reads,
writes, truncate, create, unlink and a move into a separate owned
subtree must fail. A missing ABI exits 77; a policy or evidence failure
exits nonzero. It never substitutes a less restrictive policy.

The development runner still returns ENOSYS with the compiled probe.
The independently hosted Ubuntu job measures access to this specific
policy, not network, system-call, secret or general environment
isolation. No execution provider is enabled by this experiment.
Reproduce with
cc -std=c11 -O2 -Wall -Wextra -Werror scripts/landlock-native-policy-probe.c -o POLICY_PROBE
and then POLICY_PROBE.

### Hosted enforcement observed

The [native hosted Linux test](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50526165378/job/155902178610)
ran on Linux 7.0.0-1020-azure, reported Landlock ABI 8 and passed all
five admitted and six denied filesystem cases. [Exact receipt](LANDLOCK_HOSTED_POLICY.txt).
The development runner still reported ENOSYS. An earlier hosted attempt
failed at checkout before any probe ran; its outcome is not a policy result.
Neither this positive hosted proof nor the local limitation changes
Ravel's trusted-host default or establishes network isolation.
