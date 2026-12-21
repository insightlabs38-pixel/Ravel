# `ravel doctor`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Diagnose repository state without repairing or modifying it

Usage: ravel doctor [OPTIONS]

Options:
      --at <AT>           Directory from which to resolve repository and project context
      --deep              Also rehash every reachable Blob's bytes, not only their envelopes
      --json              Emit versioned JSON instead of human-readable output
      --runtime           Report recorded CI and deployment state without starting or probing anything
      --artifact-storage  Include local artifact storage and its recorded deployment roles
      --artifact-deep     Verify exact artifact bytes instead of just observing their envelopes
      --storage           Observe physical loose files and both packed formats in the bound pool
  -h, --help              Print help
```

