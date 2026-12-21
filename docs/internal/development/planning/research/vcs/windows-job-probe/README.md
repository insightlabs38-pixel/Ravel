# Native Windows process ownership probe

This isolated research program is not the Ravel runner and does not provide
filesystem, network or credential isolation.

Our [native baseline](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50593573332)
rejected the original `process-wrap` v8.2.2 configuration. That exact build
does not configure the requested Job lifetime from its companion wrapper.
It is not a production dependency.

The replacement pins [win32job 2.1.0](https://github.com/ohadravid/win32job-rs/tree/9c980106cf7ac69cd471539300c21aca67c2e066).
The launcher creates an anonymous Job with kill-on-close before spawning a
trusted copy of itself. The helper waits on a private inherited pipe. The
launcher assigns only the returned child handle and releases the helper
after successful assignment. EOF before release means no work starts.

The [Windows kernel Job](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)
owns the assigned process tree across explicit cancellation and abrupt
owner exit. The native test requires a live grandchild lock to be held
before exercising either path and that the holder never writes its natural
completion marker. It does not interpret the kernel's exit code as a task
result. A separate early-cut test requires that the
unassigned helper receives EOF and never starts the task. Test children
only access disposable fixture paths. The launcher does not select a
process by name or PID. A normal-completion control requires the kernel
to count both active processes at the start and zero before accepting the
completed task. It does not enumerate or act on process IDs.

Run on native Windows:

```powershell
cargo +1.85.1 run --locked --manifest-path planning/research/vcs/windows-job-probe/Cargo.toml
```

Cross-compiling, or running the non-Windows stub, is not native evidence.
