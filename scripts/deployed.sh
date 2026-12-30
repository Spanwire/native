#!/bin/sh
# The Spanwire/web commit that is deployed, from the hub's site: the version.json the web build writes (Spanwire/spanwire#694).
set -eu
url=${SPANWIRE_VERSION_URL:-"https://app.spanwire.app/version.json?at=$(date +%s)"}
json=$(curl -fsS --retry 3 --max-time 30 "$url") || { echo "could not read $url" >&2; exit 1; }
# The site answers any unknown path with its page, so what is not JSON with a commit is no version.
commit=$(printf '%s' "$json" | jq -r '.commit // empty' 2>/dev/null) || commit=
case $commit in *[!0-9a-f]*) commit= ;; esac
[ "${#commit}" = 40 ] || { echo "$url names no commit: is a web image with version.json deployed?" >&2; exit 1; }
echo "$commit"
