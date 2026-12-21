# Identity, signatures, and provenance

Ravel separates verification of bytes, an assertion signed by a key,
and permission defined by local policy. A content digest lets you check
that an input is the object you expected. A detached signature can bind
an exact statement to a key. An operator still decides whether that key
may make that kind of statement for a particular repository or Project.
None of these alone substitutes for the qualifying Run required by a
protected workflow.

## Sign the subject you actually mean

| Subject | What the statement identifies |
| --- | --- |
| Commit | The selected exact native Commit in its repository scope. |
| Tag | The exact native tag name and verified target, not an arbitrary alias of the target. |
| Project Snapshot | The nominated exact composition in its Project scope. |
| Run output | The selected Run and task output relationship and verified artifact identity. |
| Deployment | The retained exact generation and its verified producer, not its current health. |
| Release | The exact Project release plan reconstructed from its Snapshot, Run, specification, and verified outputs. |

Use a build that actually includes `signing`; check `ravel build-info`.
The following example illustrates an independently trusted public-key
path on a disposable POSIX repository. Store the private seed outside
the checkout and never include it in an artifact, archive, or backup
that will be sent to another user.

```sh
umask 077
ravel signature keygen --private ../owner.seed --public ../owner.pub
ravel signature sign-commit commit:NATIVE_ID --private ../owner.seed --into ../commit.sig
ravel signature verify-commit commit:NATIVE_ID --signature ../commit.sig --public ../owner.pub
```

The receiver must obtain the expected Commit ID and authenticate the
public key independently. The presence of a key in a received folder
does not establish trust in that key. A successful result says the
exact statement verified under the chosen key; it does not execute
the source, check whether the branch still points to it, or validate
that someone deploying software chose the right policy.

Git signatures preserved during migration are a different format and
authority chain. Their bytes can round-trip in supported Git histories,
but preservation is not verification and does not create a native
Ravel signature. Use independent Git verification when the question
is about a Git signature, and sign the native identity separately
when it is the identity relied on by Ravel.

## Scope a local trust rule

Use `--public` for a specifically approved key or `--trust` to
select a local allowlist. A trust file is schema-1 TOML, with one
`[[keys]]` row per independently approved public key. The public
value is the exported key text, not a private seed or a path. Active
rows must name exact allowed scopes and subject types:

```toml
schema = 1

[[keys]]
public = "EXPORTED_PUBLIC_KEY_HEX"
scopes = ["11111111-1111-1111-1111-111111111111"]
kinds = ["commit", "repository_tag"]
```

Replace both the example scope UUID and the key before use. Bind scope
to the actual repository or Project identity, not its display name.
Use only the permitted kinds appropriate for that owner; a key trusted
for a commit need not be trusted to authorize a release. Revocation in
an explicitly chosen local policy prevents that rule from accepting a
signature now. It does not contact other machines, distribute revocation,
or erase the signed statement. Distribute and maintain the trust policy
through an independent operational process.

## Preserve a chain without manufacturing authority

For a Run output, `signature sign-output` can attach an assertion to an
identified Run and task. A portable capsule created with
`signature pack-output` can retain signed output evidence and all checked
artifact files. The offline checker can reconstruct the expected scope,
Run ID, and task and optionally restore its exact files. For example:

```sh
ravel signature check-output-capsule output.capsule --scope PROJECT_UUID \
  --run RUN_ID --task build --public independently-trusted.pub --into verified-output
```

Use this to validate a transfer from a builder whose key you trust for
that purpose. Do not use a capsule to invent a new local production
Run. Signed content replay and release qualification are separate.
Likewise, a recovered artifact pin without the original Run relationship
is retained content, not provenance of a fresh execution.

For a Project release, use `signature sign-release` with an exact
`--snapshot`, `--run`, and release specification. The verifier
reconstructs the intended plan and checks the detached signature
against that exact identity. `project rollout promote-signed` can then
apply an explicit key or policy in addition to the normal guarded
rollout checks. Signing is not itself promotion, and verifying an old
deployment statement does not show that the old generation is still
serving. Compare actual observed state using the
[deployment workflow](../guides/deployment.md).
