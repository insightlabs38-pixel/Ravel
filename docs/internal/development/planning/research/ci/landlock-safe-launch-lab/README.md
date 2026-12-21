# Safe-Rust filesystem launch fixture

This is separate from the Ravel workspace and is not shipped as an
execution provider. It uses the pinned Landlock crate in strict mode.
Before launching a fixed copy of its own static fixture, the supervisor
requires full enforcement and no-new-privileges. The launched process
has its environment cleared, reads and writes an admitted owned subtree,
and receives permission errors for reading and writing a second owned
subtree. The outer process independently checks the file receipts.

The default case is Linux x86-64 filesystem-only. An explicit TCP case
also requires the OS bind/connect rights and tests refusal to bind on
loopback or connect to an owned live listener. The parent's positive
control proves the listener works before the stricter child starts.
Neither test establishes UDP, general networking, syscall, broad
toolchain, or descriptor isolation.
On the development runner it compiled but refused to launch the child
because the requested filesystem policy was unsupported. No weaker
execution path is used. The separate hosted lane exercises the same
proof on a kernel that exposed the requested rights.

Reproduce from this directory with:
```sh
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo +1.85.1 build --locked --release --target x86_64-unknown-linux-gnu
target/x86_64-unknown-linux-gnu/release/ravel-landlock-safe-launch-lab
target/x86_64-unknown-linux-gnu/release/ravel-landlock-safe-launch-lab --tcp-fixture
```

[Landlock strict compatibility and status](https://docs.rs/landlock/latest/landlock/#test-strategy)

The [first native safe-Rust run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50526849396/job/155904335279)
verified filesystem enforcement across the static child launch. It
predates the optional TCP case. On the development runner both roles
refused before launching an exercise child; the selected filesystem
rights remain unavailable there.

The [native two-policy run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50527151101/job/155905239145)
passed both safe static launches on ABI 8. The second run confirmed the
TCP bind and connect denials with the parent's known working listener.
That result does not imply isolation for any protocol not tested here,
does not install a runtime provider and does not replace the qualified
OCI path.

### New Internet-family socket control

The standalone `--socket-filter-fixture` checks one property: a trusted
single-thread supervisor installs a seccomp filter refusing creation of
new IPv4 and IPv6 sockets. The positive controls use only this fixture's
loopback and the local IPC control still works. The combined
`--inet-socket-fixture` requires the original filesystem and TCP policy
plus that filter before starting the exact static child. Either
installation failure refuses the launch.

The current local runner passed the isolated socket check; required
Landlock refused the combined launch before the child. Local static
x86-64 binary SHA-256:
`76af5741d47dfa27d98c7ffdb1188042f30e6628c0c597a0c54ae9384500a7a2`.
The [exact hosted Linux job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50532449209/job/155921793167)
reported kernel 7.0.0-1020-azure / Landlock ABI 8. Filesystem-only, TCP,
isolated socket filtration and the combined child all passed. See its
[compact recorded receipt](../LANDLOCK_INET_HOSTED.txt).

See the [kernel seccomp documentation](https://docs.kernel.org/userspace-api/seccomp_filter.html)
for its intentionally limited syscall-filtering scope; the Rust adapter
uses the pinned [seccompiler library](https://github.com/rust-vmm/seccompiler).
The [mainline Landlock guide](https://www.kernel.org/doc/html/next/userspace-api/landlock.html)
documents pathname Unix socket controls from ABI 9 and UDP controls
from ABI 10; the previously verified hosted kernel reported ABI 8.
This experiment does not establish general network isolation, any
claim about inherited or transferred descriptors, or an untrusted-task
provider. No production dependency or default changes.

### Narrow inherited-descriptor preflight

Before installing policy, the trusted single-thread fixture supervisor
checks that only its three standard descriptor numbers remain present.
It inspects [Linux descriptor table entries](https://docs.kernel.org/filesystems/proc.html),
not descriptor payloads. The enumeration is closed before rechecking
the entries, so its own transient handle is not mistaken for one
inherited by the process. An unexpected entry, absent standard stream,
or unavailable table fails closed. The isolated
`--descriptor-table-fixture` and pure classifier test run separately
from the kernel-policy tests.

This verifies only this fixed supervisor's launch precondition. It
does not claim arbitrary runtime descriptor isolation, sanitize the
contents of the standard streams, enforce a general syscall policy,
or make the laboratory an execution provider.

The [direct hosted shell attempt](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50564804484/job/156023262047)
refused before launching a worker because an unexpected descriptor was
present. The revised hosted harness starts the otherwise unchanged
fixture with only its standard streams. The fixture still independently
checks and refuses before installing the policy. The original refusal
is evidence for the precondition, not a successful combined-policy run.

The [revised hosted run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50564894423/job/156023548562)
passed the descriptor check and the filesystem, TCP and Internet-socket
child cases on the same runner (Landlock ABI 8). The original direct
shell refusal is retained separately. None of these results enables
an execution provider or changes ordinary trusted-host CI.
