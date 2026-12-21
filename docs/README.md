# Ravel documentation

Ravel keeps each repository independently writable. A Project brings selected
revisions together **without** manufacturing a shared Commit history. The
same exact Project Snapshot can act as a build input, a release candidate,
or the source of an offline recovery.

## Choose a task

| I want to… | Start here |
| --- | --- |
| Install Ravel or run my first repository | [Install and start](guides/getting-started.md) |
| Coordinate Changes across independent repositories | [Projects and Workspaces](guides/projects.md) |
| Move a Git history or a multi-repository composition | [Git interoperability](guides/git.md) |
| Build, validate, pin, and recover outputs | [CI and artifacts](guides/ci.md) |
| Serve a checked build or roll it back | [Local deployment](guides/deployment.md) |
| Choose an exchange, storage, or recovery format | [Storage and recovery](reference/storage.md) |
| Find a command or its diagnostics | [CLI map](reference/cli.md) |
| Understand identity, trust, and platform boundaries | [Architecture and trust](reference/architecture.md) |
| Test a source checkout or inspect a build | [Qualification and release](reference/qualification.md) |
| Check how the system was measured | [Empirical evidence](reference/research.md) |

The [public release list](https://github.com/insightlabs38-pixel/Ravel/releases)
shows which exact source and package profiles were published. Development
plans, engineering records, and raw research evidence are preserved in the
[development archive](internal/development/planning/), not used as the user
manual.
