# Native Windows process ownership probe

This isolated research program is not the Ravel runner and does not claim
filesystem, network, credential or sandbox isolation.

It verifies that a constrained process releases a live grandchild's
exclusive file lock both after explicit cancellation and after the
launcher exits without running Rust destructors. Children only open a new
temporary fixture, hold a file lock and exit. The supervisor never kills
a process selected by PID or by name.

[Microsoft's Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)
describe the kernel lifecycle mechanism. The experiment pins
[process-wrap v8.2.2](https://github.com/watchexec/process-wrap/tree/bbd1e994955bfc6bb54b8b273dfef0a44ae1b997),
which supports the repository's Rust 1.85.1 toolchain. Its synchronous
wrapper at this tag does not configure kill-on-close. The async wrapper
does when combined with KillOnDrop, and creates the child suspended
before attaching the Job. This is the precise combination checked here.

Run on native Windows:

```powershell
cargo +1.85.1 run --locked --manifest-path planning/research/vcs/windows-job-probe/Cargo.toml
```

A Linux-to-Windows cross-check, or a quiet non-Windows invocation, is not
evidence of the native lifecycle behavior.
