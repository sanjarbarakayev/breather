#!/usr/bin/env bash
# Raises the Breather.app/breatherd version in native/Cargo.toml: patch for fixes, minor for features,
# major for breaking changes. Run it in the PR that lands on main.
set -euo pipefail
cd "$(dirname "$0")"
part="${1:-}"
current="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)"
IFS=. read -r major minor patch <<<"$current"
case "$part" in
  major) next="$((major + 1)).0.0" ;;
  minor) next="$major.$((minor + 1)).0" ;;
  patch) next="$major.$minor.$((patch + 1))" ;;
  *) echo "usage: $0 major|minor|patch (now $current)" >&2; exit 2 ;;
esac
sed -i '' "/^\[workspace.package\]/,/^\[/s/^version *= *\"$current\"/version = \"$next\"/" Cargo.toml
cargo metadata --format-version 1 >/dev/null
echo "$current -> $next"
