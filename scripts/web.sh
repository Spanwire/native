#!/usr/bin/env bash
# Brings the web UI into the app at one commit (Spanwire/spanwire's ADR 0069, 0073): builds its app build (`npm run build:native`) and
# puts the plain files in web/, with the commit in web/VERSION. The app bundles web/ as it is; CI builds nothing of the UI, because
# Spanwire/spanwire is private (until the UI is in Spanwire/web).
#
#   scripts/web.sh <commit or branch of Spanwire/spanwire>
set -euo pipefail
ref="${1:?usage: scripts/web.sh <commit or branch of Spanwire/spanwire>}"
here="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git clone --quiet --filter=blob:none https://github.com/Spanwire/spanwire.git "$work/spanwire"
cd "$work/spanwire"
git checkout --quiet "$ref"
git submodule update --quiet --init brand
commit="$(git rev-parse HEAD)"
npm ci --silent --no-audit --no-fund
npm run --silent build:native

rm -rf "$here/web"
cp -R dist-native "$here/web"
# Source maps stay out of the app: they would only make it bigger.
find "$here/web" -name '*.map' -delete
echo "Spanwire/spanwire@$commit" > "$here/web/VERSION"
echo "web/ is Spanwire/spanwire@$commit"
