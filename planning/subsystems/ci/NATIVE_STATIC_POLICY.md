# Optional Linux restricted static tasks

Use `cargo build --locked --features linux-static-policy` on Linux
x86-64, then `ravel pipeline run PIPELINE --restricted-static`. The
profile accepts serial plans with a captured `./program` and no task
environment overrides. Use a standalone revision or an explicit
`--snapshot ID --component NAME` for Project development; prepared
proposals are not admitted by this provider. It is intended for self-contained
static binaries in a private exact checkout. Ordinary trusted-host
and digest-pinned OCI execution are unchanged.

The same-binary worker clears its environment and requires only the
owned standard streams before applying the requested filesystem and
TCP rights and refusing new sockets. The policy is mandatory; there
is no trusted-host fallback if setup fails. Outputs use the ordinary
verified artifact path, but the development Run is explicitly scoped
and cannot substitute for protected validation or a deployment
approval. These are specific launch controls, not a general sandbox
for hostile code.

The development cloud returned a capability refusal before executing
the controlled task. The separate native Linux workflow requires a
positive result, checks both admitted and denied access on disposable
files, and runs an actual pinned static QOI encoder. See the earlier
[isolated kernel lab](../../research/ci/landlock-safe-launch-lab/README.md)
for its distinct prior results and the
[kernel Landlock interface](https://docs.kernel.org/userspace-api/landlock.html)
for the permissions model.

The [exact native Linux job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50696748677/job/156436192797)
passed the standalone policy checks and reproduced the exact 30-byte
QOI image. The [exact Project native job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50697319868/job/156438021043)
reproduced that image from a Snapshot pinning two independent repositories
after deliberately dirtying both live checkouts. The exact output was
verified; the scoped Run could not approve the Snapshot.
