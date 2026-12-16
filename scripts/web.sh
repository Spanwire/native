#!/usr/bin/env bash
# Brings the web UI into the app at one commit of Spanwire/web (Spanwire's ADR 0069, 0073): builds its app build (`npm run build:native`)
# and puts the plain files in web/, with the commit in web/VERSION. The app bundles web/ as it is, so a release ships the UI it was tested
# with; CI builds nothing of the UI.
#
#   scripts/web.sh <commit or branch of Spanwire/web>
set -euo pipefail
ref="${1:?usage: scripts/web.sh <commit or branch of Spanwire/web>}"
here="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git clone --quiet --filter=blob:none https://github.com/Spanwire/web.git "$work/web"
cd "$work/web"
git checkout --quiet "$ref"
git submodule update --quiet --init brand
commit="$(git rev-parse HEAD)"
npm ci --silent --no-audit --no-fund
npm run --silent build:native

rm -rf "$here/web"
cp -R dist-native "$here/web"
# Source maps stay out of the app: they would only make it bigger.
find "$here/web" -name '*.map' -delete
echo "Spanwire/web@$commit" > "$here/web/VERSION"
echo "web/ is Spanwire/web@$commit"
