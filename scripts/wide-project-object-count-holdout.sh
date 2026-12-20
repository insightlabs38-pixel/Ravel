#!/usr/bin/env bash
# One million-object native history and an independently imported Git component.
set -euo pipefail
test "$#" -eq 5 || {
    echo 'Usage: wide-project-object-count-holdout.sh RAVEL WIDE_NATIVE COMPANION_GIT GIT_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
wide=$(realpath "$2")
git_source=$(realpath "$3")
pin=$(git -C "$git_source" rev-parse --verify "$4^{commit}")
root=$(mktemp -d "$(realpath "$5")/ravel-project-object-count.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
cap=1100000
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
cp -a --reflink=auto "$wide" "$root/large"
mkdir "$root/project" "$root/check-scratch"
r . git import "$git_source" --from-commit "$pin" --preserve-signed --preserve-encoding     --preserve-gitlinks --group-metadata --compact-blobs --into "$root/small" >/dev/null
r project project init wide-object-count >/dev/null
for member in large small; do
    r project project component add "$member" --repo "$root/$member" --mount "$member" >/dev/null
done
baseline_op=$(r project project snapshot prepare | jq -er .intent.operation)
if r project project snapshot resume "$baseline_op" >"$root/deny" 2>"$root/why"; then exit 1; fi
grep -q 'budget' "$root/why"
r project project snapshot refs | jq -e '.refs | length == 0' >/dev/null
base=$(r project project snapshot resume "$baseline_op" --object-budget "$cap" | jq -er .snapshot.id)
r project project snapshot fork baseline --from "$base" >/dev/null
printf 'independent companion revision
' >"$root/small/new-control"
r small add new-control >/dev/null
small_tip=$(r small commit -m 'Companion control' --author-name Fixture     --author-email fixture@example.test | jq -er .commit)
large_tip=$(r large show @ | jq -er .id)
tip=$(r project project snapshot create --object-budget "$cap" --expect "$base" --pin small=@ | jq -er .snapshot.id)
if r project project bundle-refs --compact --into "$root/denied-write" >"$root/deny" 2>"$root/why"; then exit 1; fi
test ! -e "$root/denied-write"
grep -q 'budget' "$root/why"
r project project bundle-refs --compact --object-budget "$cap" --into "$root/complete" >"$root/written"
for member in large small project; do mv "$root/$member" "$root/$member-offline"; done
if r . project restore-refs "$root/complete" --packed --into "$root/denied-read" >"$root/deny" 2>"$root/why"; then exit 1; fi
test ! -e "$root/denied-read"
grep -q 'object budget' "$root/why"
r . project restore-refs "$root/complete" --packed --object-budget "$cap" --into "$root/recovered" >"$root/restored"
r recovered project doctor --all-refs --deep --object-budget "$cap" >"$root/doctor"
r . project verify-bundle-refs "$root/complete" --packed --object-budget "$cap"     --scratch "$root/check-scratch" >"$root/rehearsed"
test -z "$(ls -A "$root/check-scratch")"
r recovered project snapshot show main >"$root/pins"
jq -ecn --arg main "$tip" --arg base "$base" --arg large "$large_tip" --arg small "$small_tip"   --arg git "$pin" --argjson wire "$(wc -c <"$root/complete")"   --slurpfile created "$root/written" --slurpfile restored "$root/restored"   --slurpfile verified "$root/doctor" --slurpfile rehearsal "$root/rehearsed"   --slurpfile pins "$root/pins" '
  $restored[0].exchange as $r | $verified[0].verification as $v | $created[0].exchange as $c
  | select(
      ($r | del(.packed_repositories)) == $c and
      ($rehearsal[0].exchange | del(.packed_repositories)) == $c and
      $v.refs == {baseline:$base,main:$main} and $v.refs == $c.refs and
      $v.repositories == 2 and $r.objects > 1000000 and
      $r.objects == ([$v.objects[]] | add) and
      ($r.packed_repositories | map(.packs | length) | sort) == [1,2] and
      ([$pins[0].snapshot.pins[].commit] | sort) == ([$large,$small] | sort)
    )
  | {archive_bytes:$wire,native_pins:[$large,$small],companion_git_pin:$git,exact_refs:$v.refs,
     objects:$v.objects,per_repository_pack_rows:[$r.packed_repositories[].packs | map(.entries)],
     sender_offline:true,default_publication_refused_and_same_intent_resumed:true,
     default_writer_and_reader_refused:true,independent_packed_rehearsal:true,
     scratch_clean:true}'
