#!/usr/bin/env bash
# Prove a real formerly detached-only link is editable after checked bundle admission.
set -euo pipefail
bin=$(realpath "$1"); source=$(realpath "$2"); pin=$3
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
git clone --quiet --bare --no-local --no-tags "$source" "$scratch/sender.git"
git -C "$scratch/sender.git" update-ref refs/heads/review "$pin"
blob=$(git -C "$scratch/sender.git" rev-parse "$pin:pkg/brew/ripgrep-bin.rb")
git -C "$scratch/sender.git" -c user.name=Fixture -c user.email=fixture@example.test \
    tag -a reviewed-file -m 'Independently reviewed formula Blob' "$blob"
tag=$(git -C "$scratch/sender.git" rev-parse refs/tags/reviewed-file)
"$bin" git capture-ref-set "$scratch/sender.git" --head review --tag reviewed-file > "$scratch/pins.json"
git -C "$scratch/sender.git" bundle create "$scratch/source.bundle" \
    refs/heads/review refs/tags/reviewed-file
mv "$scratch/sender.git" "$scratch/sender-offline"
"$bin" git import-bundle "$scratch/source.bundle" --ref-set "$scratch/pins.json" \
    --checkout --checkout-safe-links --into "$scratch/worktree" >/dev/null
test -L "$scratch/worktree/HomebrewFormula"
test "$(readlink "$scratch/worktree/HomebrewFormula")" = pkg/brew
git -C "$source" show "$pin:pkg/brew/ripgrep-bin.rb" \
    | cmp - "$scratch/worktree/HomebrewFormula/ripgrep-bin.rb"
"$bin" --at "$scratch/worktree" verify --deep >/dev/null
"$bin" --at "$scratch/worktree" git export --packed --algorithm sha1 --into "$scratch/checked.git" >/dev/null
test "$(git -C "$scratch/checked.git" rev-parse HEAD)" = "$pin"
test "$(git -C "$scratch/checked.git" rev-parse refs/tags/reviewed-file)" = "$tag"
test "$(git -C "$scratch/checked.git" rev-parse 'refs/tags/reviewed-file^{}')" = "$blob"
git -C "$scratch/checked.git" fsck --full --strict
jq -n --arg source "$pin" --arg tag "$tag" --arg target "$blob" \
    '{source_pin:$source,annotated_blob_tag:$tag,exact_blob_target:$target,physical_relative_directory_link:true,
      archive_sender_offline:true,reverse_git_fsck_strict:true}'
