#!/usr/bin/env bash
# Validate public help, local links and isolated executable examples.
set -euo pipefail
bin=$(realpath "${1:?pass the full Linux x86-64 Ravel executable}")
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
python3 scripts/generate-cli-reference.py "$bin" --output docs/reference/commands --check
python3 scripts/check-public-doc-links.py
python3 scripts/manual-project-tutorial.py "$bin"
for example in repository-project ci-artifacts backup-exchange; do
    printf 'Running public manual fixture: %s\n' "$example"
    bash "scripts/manual-$example.sh" "$bin"
done
printf '%s\n' 'Public CLI reference, links, tutorial and manual fixtures passed.'
