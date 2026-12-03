#!/usr/bin/env bash
# Fails when a crates/* or apps/* directory is not listed in [workspace] members
# (or vice versa). Run: bash scripts/check-workspace-members.sh
set -euo pipefail
cd "$(dirname "$0")/.."

members=$(sed -n '/^members = \[/,/^[[:space:]]*\]/p' Cargo.toml)
failed=0

for dir in crates/*/ apps/*/; do
    [ -d "$dir" ] || continue
    # Only Rust crates belong in [workspace] members. apps/tpt-app-bim-web is an npm project.
    [ -f "${dir}Cargo.toml" ] || continue
    name=${dir%/}
    if ! grep -q "\"$name\"" <<<"$members"; then
        echo "ERROR: $name exists but is not listed in [workspace] members" >&2
        failed=1
    fi
done

while read -r entry; do
    if [ ! -d "$entry" ]; then
        echo "ERROR: [workspace] members lists \"$entry\" but the directory does not exist" >&2
        failed=1
    fi
done < <(grep -o '"\(crates\|apps\)/[^"]*"' <<<"$members" | tr -d '"')

if [ "$failed" -ne 0 ]; then
    echo "Fix the root Cargo.toml members list (or remove the stray directory)." >&2
    exit 1
fi
echo "workspace membership check: every member directory exists and is listed"
