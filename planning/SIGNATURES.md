# Detached local signatures

Build with `cargo build --locked --features signing`. The optional profile uses Ed25519 through the established ed25519-dalek library. Statement bytes bind a versioned Ravel domain, the type (repository Commit or Project Snapshot), its exact immutable ID, and its logical scope UUID.

```sh
ravel signature keygen --private /safe/local/signing.seed --public signer.pub
ravel signature sign-commit @ --private /safe/local/signing.seed --into commit.sig.json
ravel signature verify-commit EXACT_COMMIT --public signer.pub --signature commit.sig.json
```

Use `sign-snapshot` and `verify-snapshot` inside a Project for published Snapshot identities. Private key generation and reading require Unix owner-only regular seed files; no private bytes appear in receipts. Neither generation nor signature output overwrites an existing destination. To recover a public key from a valid seed use `signature public --private SEED --into PUB`.

A verifier must obtain and choose the trusted public key independently; a key listed by an envelope is not trusted automatically. Signature verification establishes the selected key's detached statement over the exact object and scope, not a person's identity, wall-clock time or a successful build. A new Snapshot with equivalent content has a different history and needs a new signature. A Project archive restored under the same logical identity can still verify its original detached signature when given the separately retained public key and envelope. Key rotation, certificate chains, and policy enforcement are outside this slice.


`signature sign-output --run UUID --task TASK --private SEED --into OUTPUT.sig.json` signs verified output bytes under an exact Run statement. `signature verify-output --run UUID --task TASK --public PUB --signature OUTPUT.sig.json` checks both the local artifact bytes and the exact scope, Run, attempt, history, effective content, pipeline/config and coverage status, and the exact producer Run for a cache replay. Pass `--project` when the Run belongs to a Project. Two Runs that emit identical bytes still have distinct evidence. These commands require the corresponding local runtime records, and do not authorize a focused or cached Run for deployment or protected publication.
