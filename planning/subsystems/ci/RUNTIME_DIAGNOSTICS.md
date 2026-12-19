# Read-only local runtime diagnosis

Use `ravel doctor --runtime` inside a repository or `ravel project doctor --runtime` inside a Project. Ordinary `doctor --deep` still verifies the native graph and Blob bytes. Runtime diagnosis instead inspects a bounded, coherent SQLite snapshot of recorded Run counts and local deployment/rollout state.

It distinguishes a stopped deployment from a pending change, a failed candidate with a previous generation last recorded serving, and a pointer to a missing or incorrectly owned generation. A historical serving record is not proof that a supervisor is running or that a port is responding. The command opens no provider, binds or contacts no sockets, and changes no records. No runtime is created when none exists. If there are more than 100,000 Run rows, the report identifies its bounded sample instead of claiming complete lifetime totals.
