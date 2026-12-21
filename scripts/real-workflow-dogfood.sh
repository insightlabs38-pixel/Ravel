#!/usr/bin/env bash
# Offline end-to-end developer loop on a Git history with a directory link:
# import, branch/switch across link changes, in-place conflict resolution,
# a two-component Project, a Change Set through CI, catch-up and Git export.
# Every write stays in a fresh temporary directory.
set -euo pipefail
binary="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:-target/debug/ravel}")"
case "$(uname -s)" in Linux|Darwin) ;; *) echo 'checked links need Linux or macOS' >&2; exit 2 ;; esac
command -v git >/dev/null || { echo 'git is required' >&2; exit 2; }
home="$(mktemp -d)"
trap '[[ -n "${KEEP:-}" ]] || rm -rf -- "$home"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export RAVEL_AUTHOR_NAME='Example User' RAVEL_AUTHOR_EMAIL='example@example.test'
r() { "$binary" "$@"; }
field() { python3 -c 'import json,sys;value=json.load(sys.stdin)
for name in sys.argv[1].split("."): value=value[int(name)] if isinstance(value,list) else value[name]
print(value)' "$1"; }
step() { printf '== %s\n' "$*"; }

step 'Git history with a directory link that changes between branches'
src="$home/upstream"
git init -q --object-format=sha1 --initial-branch=main "$src"
mkdir -p "$src/pkg/brew" "$src/pkg/deb"
printf 'formula\n' > "$src/pkg/brew/tool.rb"
printf 'control\n' > "$src/pkg/deb/control"
printf 'line one\nline two\nline three\n' > "$src/README"
ln -s pkg/brew "$src/Formula"
git -C "$src" add -A
git -C "$src" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'base with a link'
git -C "$src" checkout -q -b retarget
ln -sfn pkg/deb "$src/Formula"
git -C "$src" -c core.symlinks=true add Formula
git -C "$src" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'retarget link'
git -C "$src" checkout -q main

step 'Import with a checked link checkout through the ordinary route'
r git import "$src" --checkout --checkout-safe-links --into "$home/tool" >/dev/null
tool="$home/tool"
test "$(readlink "$tool/Formula")" = pkg/brew
test "$(r --json --at "$tool" status | field paths)" = '[]'
test "$(r --json --at "$tool" diff | field paths)" = '[]'

step 'Switch across a link retarget and back'
r --at "$tool" switch retarget >/dev/null
test "$(readlink "$tool/Formula")" = pkg/deb
r --at "$tool" switch main >/dev/null
test "$(readlink "$tool/Formula")" = pkg/brew

step 'Resolve a text conflict in place and continue'
r --at "$tool" branch topic >/dev/null
r --at "$tool" switch topic >/dev/null
printf 'line one\nline TWO from topic\nline three\n' > "$tool/README"
r --at "$tool" add README >/dev/null
r --at "$tool" commit -m 'topic edit' >/dev/null
r --at "$tool" switch main >/dev/null
printf 'line one\nline 2 from main\nline three\n' > "$tool/README"
r --at "$tool" add README >/dev/null
r --at "$tool" commit -m 'main edit' >/dev/null
if r --at "$tool" merge topic >/dev/null 2>&1; then echo 'expected a conflict' >&2; exit 1; fi
r --at "$tool" merge --render README > "$tool/README"
grep -q '^<<<<<<< ours' "$tool/README"
printf 'line one\nline two, reconciled\nline three\n' > "$tool/README"
r --at "$tool" merge --resolve-file README >/dev/null
r --at "$tool" merge --continue -m 'Merge topic' >/dev/null
test "$(r --json --at "$tool" status | field paths)" = '[]'
test "$(r --json --at "$tool" show @ | field parents.1)" != ''

step 'Two-component Project, Change Set, CI, publish and catch-up'
lib="$home/lib"
mkdir "$lib"
r --at "$lib" init >/dev/null
printf 'hello\n' > "$lib/greeting"
cat > "$lib/ci.toml" <<'TOML'
schema=1
name='ci'
[[tasks]]
name='bundle'
argv=['/bin/sh','-ec','test -L tool/Formula; cat lib/greeting tool/README tool/Formula/tool.rb > bundle.txt']
outputs=['bundle.txt']
TOML
r --at "$lib" add greeting ci.toml >/dev/null
r --at "$lib" commit -m 'library' >/dev/null
project="$home/project"
mkdir "$project"
r --at "$project" project init demo >/dev/null
r --at "$project" project component add tool --repo "$tool" --mount tool >/dev/null
r --at "$project" project component add lib --repo "$lib" --mount lib >/dev/null
pipeline="$(r --json --at "$lib" pipeline validate ci.toml | field pipeline)"
manifest="$(r --json --at "$project" project manifest | field manifest_id)"
{
    printf 'required_pipeline = "%s"\n' "$pipeline"
    r --at "$project" project manifest
} >"$home/project.toml"
r --at "$project" project apply "$home/project.toml" --expect "$manifest" >/dev/null
bootstrap="$(r --json --at "$project" project snapshot prepare | field intent.operation)"
bootstrap_run="$(r --json --at "$project" pipeline run ci.toml --proposal "$bootstrap" --component lib --trusted-host | field run.id)"
r --at "$project" project snapshot attest "$bootstrap" --run "$bootstrap_run" >/dev/null
r --at "$project" project snapshot resume "$bootstrap" >/dev/null
r --at "$lib" change create warmer --description 'Warmer greeting' >/dev/null
printf 'hello, friend\n' > "$lib/greeting"
r --at "$lib" change revise warmer --path greeting -m 'Warmer greeting' >/dev/null
r --at "$project" project change-set create warm --description 'warmer' --base main --select lib=warmer >/dev/null
operation="$(r --json --at "$project" project change-set prepare warm | field change_set.operation)"
if r --at "$project" project change-set publish warm >"$home/qualification-refusal" 2>&1; then
    echo 'Protected publication accepted no evidence' >&2
    exit 1
fi
run="$(r --json --at "$project" pipeline run ci.toml --proposal "$operation" --component lib --trusted-host | field run.id)"
r --at "$project" pipeline status "$run" --project | grep -q 'bundle: succeeded'
artifact="$(r --json --at "$project" pipeline artifacts "$run" --project | field artifacts.0.artifact.id)"
r --at "$project" pipeline export-artifact "$artifact" --project --into "$home/checked-output" >/dev/null
printf 'hello, friend\nline one\nline two, reconciled\nline three\nformula\n' >"$home/expected-output"
cmp "$home/expected-output" "$home/checked-output/bundle.txt"
r --at "$project" project snapshot attest "$operation" --run "$run" >/dev/null
r --at "$project" project change-set publish warm >/dev/null
pin="$(r --json --at "$project" project change-set show warm | field change_set.members.0.proposed_commit)"
test "$(r --json --at "$lib" show @ | field id)" != "$pin"
r --at "$lib" merge "commit:$pin" >/dev/null
test "$(r --json --at "$lib" show @ | field id)" = "$pin"
test "$(r --json --at "$lib" status | field paths)" = '[]'

step 'Export the native history back to Git'
r --at "$tool" git export --packed --into "$home/tool.git" >/dev/null
git -C "$home/tool.git" fsck --strict >/dev/null
test "$(git -C "$home/tool.git" show main:Formula)" = pkg/brew
test "$(git -C "$home/tool.git" rev-parse retarget)" = "$(git -C "$src" rev-parse retarget)"
echo 'real-workflow dogfood passed'
