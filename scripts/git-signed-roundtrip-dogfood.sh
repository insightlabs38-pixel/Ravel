#!/usr/bin/env bash
# Verify real Git SSH signatures before and after an offline native round trip.
set -euo pipefail
binary="$(realpath "${1:?usage: git-signed-roundtrip-dogfood.sh RAVEL}")"
d="$(mktemp -d)"
trap 'rm -rf -- "$d"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$d/empty-config"
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.test
export GIT_COMMITTER_NAME=Fixture GIT_COMMITTER_EMAIL=fixture@example.test
ssh-keygen -q -t ed25519 -N '' -f "$d/private"
printf 'fixture@example.test %s\n' "$(cat "$d/private.pub")" >"$d/signers"
verify() {
    git -C "$1" -c gpg.format=ssh -c "gpg.ssh.allowedSignersFile=$d/signers" verify-commit "$2" >/dev/null
}
for algorithm in sha1 sha256; do
    source="$d/git-$algorithm"
    native="$d/native-$algorithm"
    output="$d/export-$algorithm"
    git init -q --initial-branch=main --object-format="$algorithm" "$source"
    printf 'signed input\n' >"$source/file"
    git -C "$source" add file
    git -C "$source" -c gpg.format=ssh -c "user.signingKey=$d/private" commit -q -S -m 'Git signature fixture'
    signed="$(git -C "$source" rev-parse HEAD)"
    verify "$source" "$signed"
    git -C "$source" cat-file commit "$signed" >"$d/original"
    "$binary" --json git check "$source" --preserve-signed --scratch "$d" | python3 -c '
import json,sys
c=json.load(sys.stdin)["check"]
assert c["exact_ref_roundtrip"] and c["selection"]["preserved_signed_commits"] == 1'
    "$binary" git import "$source" --preserve-signed --checkout --into "$native" >/dev/null
    mv "$source" "$source-offline"
    "$binary" --at "$native" verify --deep >/dev/null
    printf 'new native descendant\n' >"$native/new"
    "$binary" --at "$native" add new >/dev/null
    "$binary" --at "$native" commit -m 'Unsigned native edit' --author-name Fixture --author-email fixture@example.test >/dev/null
    "$binary" --at "$native" git export --algorithm "$algorithm" --into "$output" >/dev/null
    test "$(git -C "$output" rev-parse HEAD^)" = "$signed"
    git -C "$output" cat-file commit "$signed" >"$d/preserved"
    cmp "$d/original" "$d/preserved"
    verify "$output" "$signed"
    git -C "$output" cat-file commit HEAD >"$d/descendant"
    if grep -Eq '^gpgsig(-sha256)? ' "$d/descendant"; then
        printf '%s\n' 'Native descendant unexpectedly inherited Git signature bytes.' >&2
        exit 1
    fi
    printf '%s: exact signed parent %s verified by independent Git\n' "$algorithm" "$signed"
done
