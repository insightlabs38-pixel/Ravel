# Detached local signatures

Build with `cargo build --locked --features signing`. The optional profile uses Ed25519 through the established ed25519-dalek library. Statement bytes bind a versioned Ravel domain, the statement type, its exact immutable ID, and its logical scope UUID.

```sh
ravel signature keygen --private /safe/local/signing.seed --public signer.pub
ravel signature sign-commit @ --private /safe/local/signing.seed --into commit.sig.json
ravel signature verify-commit EXACT_COMMIT --public signer.pub --signature commit.sig.json
```

Use `sign-snapshot` and `verify-snapshot` inside a Project for published Snapshot identities. Private key generation and reading require Unix owner-only regular seed files; no private bytes appear in receipts. Neither generation nor signature output overwrites an existing destination. To recover a public key from a valid seed use `signature public --private SEED --into PUB`.

A verifier must obtain and choose the trusted public key independently; a key listed by an envelope is not trusted automatically. Signature verification establishes the selected key's detached statement over the exact object and scope, not a person's identity, wall-clock time or a successful build. A new Snapshot with equivalent content has a different history and needs a new signature. A Project archive restored under the same logical identity can still verify its original detached signature when given the separately retained public key and envelope. Automatic key rotation and certificate chains are outside this slice.


`signature sign-output --run UUID --task TASK --private SEED --into OUTPUT.sig.json` signs verified output bytes under an exact Run statement. `signature verify-output --run UUID --task TASK --public PUB --signature OUTPUT.sig.json` checks both the local artifact bytes and the exact scope, Run, attempt, history, effective content, pipeline/config and coverage status, and the exact producer Run for a cache replay. Pass `--project` when the Run belongs to a Project. Two Runs that emit identical bytes still have distinct evidence. These commands require the corresponding local runtime records, and do not authorize a focused or cached Run for deployment or protected publication.

For a Project, `ravel signature sign-release SPEC --snapshot SNAPSHOT --run RUN --private SEED --into FILE` signs the exact release-plan identity. `verify-release` takes the same inputs plus `--public PUB --signature FILE`, and reconstructs the plan from a successful full pinned Run and verified local artifacts before checking the detached signature. The identity binds migration policy, service order and dependency edges, attempts, artifact IDs and the exact Run, so identical output bytes from another Run cannot substitute. This does not promote, deploy, or authorize a submission, and the verifier needs the corresponding local Run records and artifact bytes.

With the signing profile, `ravel project rollout promote-signed NAME SPEC --snapshot SNAPSHOT --run RUN --public PUB --signature FILE` checks the detached release against the caller's trusted key before writing the desired generation. It passes the same reconstructed plan into the existing compare-and-swap promotion, without rereading a moving selector. Changing the Run or policy invalidates the signature and leaves desired state untouched. This is an explicit per-invocation check; ordinary promotion and rollback are still available, and no global signing requirement or new trust store is implied.


Use `ravel signature sign-deployment NAME --generation EXACT_UUID --private SEED --into FILE` for a standalone static deployment and add `--project` for a coherent Project rollout. `verify-deployment` takes the same generation plus `--public PUB --signature FILE`. Verification reconstructs the exact successful full Run and verified artifact output. For a Project it reconstructs the exact Snapshot and release plan, including service definitions and dependencies. The signature also binds the destination profile, stored name, port and previous generation; even a rollback to identical release bytes has a new identity. Neither command changes a rollout or claims anything about present serving health, authorization or external state. Retain the local runtime records, artifact bytes and selected public key to verify later.

`ravel signature sign-tag NAME --private SEED --into FILE` signs the exact
native tag name, immutable Tag or Commit ID, Commit target, and repository
scope. Verify using `verify-tag NAME --public PUB --signature FILE`.
Another lightweight alias to identical content cannot substitute. A named-ref
repository backup restores this scope, so keep the detached signature and
trusted public key separately if the original repository is lost. This is
native detached evidence, not support for importing signed Git annotations.

Add `--backend` to `sign-deployment` or `verify-deployment` for a
standalone Docker-backed service. This records its frozen runtime fingerprint
and exact full Run output, not its current health or literal runtime config.
Use `--backend --project` only if that standalone service lives inside the
Project's runtime store; `--project` alone selects a coherent Project rollout.

### Explicit policy for a verification or promotion

Use `--trust TRUST.toml` instead of `--public PUB` to authorize a key only
for designated logical Repository or Project scopes and statement types.
For example, replace the placeholders with the contents of a public key
file and the exact Project UUID:

```toml
schema = 1

[[keys]]
public = "<lowercase public key hex>"
scopes = ["<project UUID>"]
kinds = ["project_release"]
```

Policies are local, bounded files supplied by the operator. Unknown, revoked,
and out-of-scope keys are refused with distinct diagnostics. An authorized
key still has to verify the exact expected statement and signature. Use
`revoked = true` on the one rule for a key to refuse it. `project rollout
promote-signed --trust TRUST.toml` does not advance desired state if the
policy rejects the signature. This policy only applies to commands where the
caller selects it; unsigned promotion and explicit-key verification retain
their previous semantics.

### Verify a Run output away from its original repository

`ravel signature pack-output --run RUN --task TASK --private SEED --into FILE`
packages the exact Run output evidence, detached signature, manifest, and verified
artifact bytes in one new file. Add `--project` if the Run belongs to a Project.
The package is bounded by the existing 512 MiB artifact limit and is not published
if any source byte fails verification.

`ravel signature check-output-capsule FILE --scope REPOSITORY_OR_PROJECT_UUID
--run RUN --task TASK --public PUB` verifies the signature, exact selection,
complete artifact manifest, and every streamed payload. Substitute `--trust TRUST.toml`
for a local scoped trust policy. By default verification does not unpack or execute anything,
open the original repository, or change a ref. This says the chosen signer attested
to the recorded Run and output, including its coverage status; it does not recreate
the original environment or make a cached or scoped Run suitable for release.

Pass `--into NEW_DIRECTORY` to restore only these verified artifact files, without
the original repository or runtime database. The manifest and selected signer are
checked first. Files stream into private staging, with exact hashes, modes, and
end-of-file checks before a same-filesystem no-replace directory publication. A
damaged or trailing body, wrong scope/Run, or occupied destination leaves no new
usable directory. The command does not start or install any executable. Follow the
platform's ordinary mode support; Windows regular-file output is separate from
Unix executable-bit restoration.
