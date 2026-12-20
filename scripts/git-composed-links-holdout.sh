#!/usr/bin/env bash
# Use entirely local original Git histories and a new composition, never a submodule URL.
set -euo pipefail
test "$#" -eq 6 || { echo 'Usage: git-composed-links-holdout.sh RAVEL SUPER_GIT SUPER_PIN DONOR_GIT DONOR_PIN SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
super=$(realpath "$2")
super_pin=$(git -C "$super" rev-parse --verify "$3^{commit}")
donor=$(realpath "$4")
donor_pin=$(git -C "$donor" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-composed-links.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_COMMITTER_NAME=Fixture
export GIT_AUTHOR_EMAIL=fixture@example.test GIT_COMMITTER_EMAIL=fixture@example.test
export GIT_AUTHOR_DATE='1760000100 +0000' GIT_COMMITTER_DATE='1760000100 +0000'
alg=$(git -C "$super" rev-parse --show-object-format)
test "$(git -C "$donor" rev-parse --show-object-format)" = "$alg"
git init -q --object-format="$alg" --initial-branch=main "$root/super"
git -C "$root/super" fetch -q --no-tags "$super" "$super_pin"
git -C "$root/super" reset --hard -q "$super_pin"
ln -s qoi.h "$root/super/include-alias"
git -C "$root/super" add include-alias
git -C "$root/super" update-index --add --cacheinfo "160000,$donor_pin,deps/ripgrep"
git -C "$root/super" -c commit.gpgSign=false commit -qm 'Compose exact independent source with safe relative links'
native() { "$bin" --json --at "$root/native" "$@"; }
"$bin" --json git import "$root/super" --preserve-signed --preserve-encoding --preserve-gitlinks --into "$root/native" >/dev/null
mkdir "$root/gold"
git -C "$donor" archive "$donor_pin" | tar -xf - -C "$root/gold"
git -C "$super" show "$super_pin:qoi.h" >"$root/qoi.h"
mv "$root/super" "$root/super-offline"
if native git materialize --bind "deps/ripgrep=$donor" --into "$root/ordinary" >"$root/refused" 2>&1; then exit 1; fi
test ! -e "$root/ordinary"
native git materialize --safe-links --bind "deps/ripgrep=$donor" --into "$root/composed" >"$root/proof.json"
cmp "$root/qoi.h" "$root/composed/include-alias"
diff -qr --no-dereference "$root/gold" "$root/composed/deps/ripgrep"
python3 - "$root/gold" "$root/composed/deps/ripgrep" <<'PY'
import os, stat, sys
from pathlib import Path
old, new = map(Path, sys.argv[1:])
for name in old.rglob("*"):
    peer = new / name.relative_to(old)
    assert stat.S_IFMT(name.lstat().st_mode) == stat.S_IFMT(peer.lstat().st_mode)
    if name.is_symlink():
        assert os.readlink(name) == os.readlink(peer)
    elif name.is_file():
        assert bool(name.lstat().st_mode & 0o111) == bool(peer.lstat().st_mode & 0o111)
PY
jq -cn --arg parent "$super_pin" --arg child "$donor_pin"     --arg qoi_link "$(readlink "$root/composed/include-alias")"     --arg ripgrep_link "$(readlink "$root/composed/deps/ripgrep/HomebrewFormula")" --slurpfile proof "$root/proof.json"     '{parent_git:$parent,donor_git:$child,root_relative_link:$qoi_link,donor_relative_link:$ripgrep_link,
      source_checkout_offline:true,exact_git_archive_contents_and_modes:true,default_refused:true,
      materialized:$proof[0].materialized}'
