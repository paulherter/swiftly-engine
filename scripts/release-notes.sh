#!/usr/bin/env bash
# Prints the CHANGELOG section of one version: the text of its GitHub release page.
# Fails when there is no such section or it is empty, so a release never goes out without notes.
#
# Usage: scripts/release-notes.sh <version>     (for example 0.1.0-beta.1, without the leading v)
set -eu
version="${1:?usage: release-notes.sh <version>}"
cd "$(dirname "$0")/.."
notes="$(V="$version" awk '
    /^## / { inside = ($2 == ENVIRON["V"]); next }
    inside { print }
' CHANGELOG.md)"
if ! printf '%s' "$notes" | grep -q '[^[:space:]]'; then
    echo "release-notes: CHANGELOG.md has no section \"## $version\" with text" >&2
    exit 1
fi
printf '%s\n' "$notes" | sed '/./,$!d'
