# Install and start

Open the [GitHub releases](https://github.com/insightlabs38-pixel/Ravel/releases)
and choose a package for your platform and architecture. The release manifest
records the source revision, target, compiled features, and hash of each
download. On Linux, verify the archive before unpacking:

```sh
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf ravel-VERSION-linux-x86_64-static-full.tar.gz
./ravel/ravel --json build-info
```

On macOS or Windows, unpack the native ZIP and use `ravel` or `ravel.exe`.
You can compare the archive's SHA-256 with `shasum -a 256 FILE` on macOS or
`Get-FileHash FILE -Algorithm SHA256` in PowerShell. A core package provides
the version-control and local Project tools. Full builds add optional
components listed in their manifest; compiling a provider does not install
Docker, an object store, or the required Windows host permissions.

To build the exact checked-out source instead:

```sh
cargo +1.85.1 build --locked --release
RAVEL="$PWD/target/release/ravel"
"$RAVEL" --version
```

Use a fresh demo directory to try an ordinary repository. If you installed an
archive, set `RAVEL` to its absolute executable path instead.

```sh
mkdir notes && cd notes
"$RAVEL" init
printf '# Design notes\n' > README.md
"$RAVEL" add README.md
"$RAVEL" commit -m "Start notes" --author-name "Demo" --author-email "demo@example.test"
"$RAVEL" status
"$RAVEL" verify --deep
```

`status` compares the worktree with staged and committed state. A commit
publishes staged data, not arbitrary dirty files. For a nominated source
revision use an exact selector rather than relying on the branch to remain
at today's tip.

From the source checkout, run
`python3 scripts/portable_demo.py /absolute/path/to/ravel` for a disposable
branch, exact clone, and two-owner recovery. On Linux, run
`bash scripts/dogfood.sh /absolute/path/to/ravel` for a protected Project
build and rollout. Neither requires Docker or cloud credentials.
