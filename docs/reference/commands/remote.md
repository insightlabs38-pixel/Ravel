# `ravel remote`

[Command index](index.md)

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

```text
Exchange native histories through an explicit filesystem location

Usage: ravel remote [OPTIONS] <COMMAND>

Commands:
  s3                        Use a verified, explicitly configured S3-compatible remote
  zeros3                    Probe an explicitly trusted ZeroS3 program, then use verified local S3 exchange
  init                      
  list                      
  head                      Read one filesystem-remote branch ref without listing or fetching
  compare                   Compare exact local and filesystem-remote Commit histories without fetching
  project-push              Publish an exact Project Snapshot to a filesystem remote ref
  project-clone             Restore a filesystem remote Project into a new directory
  project-fetch             Bring verified Project history into a tracking name, not a published ref
  project-describe          Describe exact Project component pins without copying any object bodies
  project-clone-component   Restore one exact published component without transferring its siblings
  project-export-paths      Export selected paths from one exact published Project component
  project-export-workspace  Export exact components or composed paths into one fresh plain workspace
  project-refs              List the named refs for one Project on a filesystem remote
  push                      Publish a fast-forward at the expected ref (omit --expect for a new ref)
  fetch                     Receive into a new inactive tracking branch without editing files
  clone                     Restore and verify a working clone into a fresh location
  export-paths              Export exact selected paths without cloning repository history
  pull                      Apply a guarded fast-forward to the active worktree
  help                      Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
```

- [Part 1: `ravel remote s3` onward](remote-1.md)
- [Part 2: `ravel remote s3 project-clone` onward](remote-2.md)
- [Part 3: `ravel remote zeros3 pin-backup-import-all` onward](remote-3.md)
- [Part 4: `ravel remote zeros3 blob-range-witness` onward](remote-4.md)
