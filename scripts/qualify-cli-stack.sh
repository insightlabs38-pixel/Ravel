#!/usr/bin/env bash
# Debug Clap builds must fit a 1 MiB main stack without linker flags.
set -euo pipefail
binary="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:?expected native Ravel binary}")"
[[ "$(uname -s)" == Linux ]] || exit 0
ulimit -c 0
ulimit -s 1024
"$binary" --version >/dev/null
"$binary" completion bash >/dev/null
"$binary" pack verify --help >/dev/null
"$binary" pool release-unseen-pack --help >/dev/null
"$binary" change split --help >/dev/null
"$binary" change hunks --help >/dev/null
"$binary" patch create --help >/dev/null
"$binary" patch stage --help >/dev/null
"$binary" project change-set queue-prepare --help >/dev/null
"$binary" project change-set read-review --help >/dev/null
"$binary" project verify-bundle-refs --help >/dev/null
"$binary" project snapshot diff --help >/dev/null
"$binary" project snapshot blame --help >/dev/null
"$binary" project delivery --help >/dev/null
"$binary" project git-handoff --help >/dev/null
"$binary" project git-adopt --help >/dev/null
"$binary" project workspace materialize --help >/dev/null
"$binary" pipeline run --help >/dev/null
"$binary" pipeline backup-artifact-pins --help >/dev/null
"$binary" pipeline recover-artifact-pin --help >/dev/null
"$binary" pipeline import-artifact-pin --help >/dev/null
"$binary" pipeline import-artifact-pins --help >/dev/null
"$binary" trace-change --help >/dev/null
"$binary" backport-status --help >/dev/null
"$binary" project trace-change --help >/dev/null
"$binary" project backport-status --help >/dev/null
"$binary" project change-set overlap --help >/dev/null
"$binary" pipeline preview --help >/dev/null
"$binary" pipeline artifact-file --help >/dev/null
"$binary" project preview-proposal --help >/dev/null
"$binary" project rebuild-release-archive --help >/dev/null
"$binary" log --help >/dev/null
"$binary" project rollout trace-artifact --help >/dev/null
"$binary" dev status --help >/dev/null
"$binary" dev validate --help >/dev/null
"$binary" dev up --help >/dev/null
"$binary" git import --help >/dev/null
"$binary" git export --help >/dev/null
"$binary" git bridge-push --help >/dev/null
"$binary" git compare --help >/dev/null
"$binary" remote project-push --help >/dev/null
"$binary" remote project-clone-component --help >/dev/null
"$binary" pool recover-checkpoint --help >/dev/null
if "$binary" remote --help | grep -qE '^  s3([[:space:]]|$)'; then
    "$binary" remote s3 probe-conditional-writes --help >/dev/null
    "$binary" remote s3 project-fetch --help >/dev/null
    "$binary" remote s3 project-archive-check --help >/dev/null
    "$binary" remote s3 project-archive-push --help >/dev/null
    "$binary" remote s3 release-fetch --help >/dev/null
    "$binary" remote s3 pin-backup-project --help >/dev/null
    "$binary" remote s3 pin-backup-import --help >/dev/null
    "$binary" remote s3 pin-backup-import-all --help >/dev/null
    "$binary" remote s3 pin-backup-seed --help >/dev/null
fi
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/repo"
"$binary" --at "$root/repo" init >/dev/null
printf '%s\n' 'small exact packed record' > "$root/repo/source"
"$binary" --at "$root/repo" add source >/dev/null
"$binary" --at "$root/repo" commit -m 'small stack fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
"$binary" --at "$root/repo" pack from-revision --compact --into "$root/compact.pack" >/dev/null
"$binary" pack verify "$root/compact.pack" >/dev/null
"$binary" --at "$root/repo" bundle write --into "$root/full.bundle" >/dev/null
"$binary" bundle restore "$root/full.bundle" --into "$root/packed" --packed >/dev/null
"$binary" --at "$root/packed" verify --deep >/dev/null
"$binary" --at "$root/repo" bundle write-refs --compact --into "$root/named.bundle" >/dev/null
"$binary" bundle restore-refs "$root/named.bundle" --into "$root/named-packed" --packed >/dev/null
"$binary" --at "$root/named-packed" verify --deep >/dev/null
printf '%s\n' 'Help, native commit, compact pack verification and packed restore fit a 1 MiB main stack.'
