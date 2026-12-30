#!/bin/sh
# Refuses a release whose bundled web UI is not the deployed one: web/VERSION must name the commit of the site's version.json.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
pinned=$(cat "$here/../web/VERSION")
deployed=$(sh "$here/deployed.sh") || exit 1
if [ "$pinned" != "Spanwire/web@$deployed" ]; then
  echo "::error::web/ is $pinned, but Spanwire/web@$deployed is deployed: not released." >&2
  exit 1
fi
echo "web/ is the deployed $pinned."
