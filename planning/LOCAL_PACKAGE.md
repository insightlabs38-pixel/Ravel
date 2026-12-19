# Local Linux build candidate

`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz [core|full]` builds the selected profile from the exact committed source, never from dirty checkout bytes. It records source revision, host target, compiler and per-file checksums, normalizes archive metadata, extracts the archive into scratch, rechecks those bytes and runs the protected two-repository Change Set, static rollout and restore dogfood using the extracted binary. Only after those checks does it publish the new local file without overwriting any destination.

The default `core` profile does not enable optional features. `full` includes backend, S3, and signing; the extracted executable must expose all three command families as well as passing the core dogfood. Installed providers, credentials, and trust inputs still belong to their individual workflows.

The driver uses Linux, Rust/Cargo, Bash, Python 3, curl, and GNU tar/coreutils. It builds the native host target, not a cross target. Archive metadata is normalized; byte-identical executables across toolchains/machines are not claimed. This makes a local candidate only. It does not tag, upload, open a release, or submit anything.
