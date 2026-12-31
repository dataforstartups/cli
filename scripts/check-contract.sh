#!/usr/bin/env bash
# Fails when the bundled API contract no longer matches the live API.
# Wording is ignored: only paths, fields, types and allowed values count.
set -euo pipefail

bundled="${1:-openapi/openapi.json}"
live_url="${DFS_OPENAPI_URL:-https://api.dataforstartups.io/openapi.json}"
shape='walk(if type == "object" then with_entries(select(((.key == "description" or .key == "summary") and (.value | type) == "string" or .key == "example") | not)) else . end)'

live="$(mktemp)"
trap 'rm -f "$live"' EXIT
curl -fsS --retry 3 "$live_url" -o "$live"

if ! diff <(jq -S "$shape" "$bundled") <(jq -S "$shape" "$live"); then
  echo "The API changed. Copy $live_url to $bundled and update this package." >&2
  exit 1
fi
echo "The contract matches the live API."
