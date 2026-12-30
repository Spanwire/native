#!/bin/sh
# Releases the apps for a deployed web UI, as the workflow Web deployed (.github/workflows/web-deployed.yml) runs it on a
# schedule (ADR 0144): when the deployed commit is not the one the latest release tag carries, it tags the newest main
# commit whose web/ is that commit with the next patch version, and starts the Mac release and the TestFlight upload from
# the tag. A tag pushed with the workflow's token starts nothing, so both are started here.
#
# The tag is what says a deploy was handled: a release that waits for approval or failed, and a failed upload, are never
# tagged or started again by a later run. The owner re-runs those.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

status=0
deployed=$(sh "$here/deployed.sh") || status=$?
if [ "$status" = 3 ]; then
  echo "Nothing to release: the site names no version yet."
  exit 0
fi
[ "$status" = 0 ] || exit "$status"
pin="Spanwire/web@$deployed"

git fetch -q --tags origin main
latest=$(git tag | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1 || true)
if [ -n "$latest" ] && [ "$(git show "$latest:web/VERSION")" = "$pin" ]; then
  echo "Nothing to release: $latest carries the deployed $pin."
  exit 0
fi

commit=
for candidate in $(git rev-list --first-parent origin/main); do
  if [ "$(git show "$candidate:web/VERSION" 2>/dev/null)" = "$pin" ]; then
    commit=$candidate
    break
  fi
done
if [ -z "$commit" ]; then
  echo "Nothing to release: main never pinned the deployed $pin. A later run looks again."
  exit 0
fi

tag=$(git tag | sh "$here/next-version.sh")
git -c 'user.name=github-actions[bot]' -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com' \
  tag -a "$tag" "$commit" -m "The web UI at Spanwire/web@$(printf %.7s "$deployed")"
git push -q origin "refs/tags/$tag"
echo "$tag: $pin"

# Each is started even when the other can't be.
gh workflow run release.yml --ref "$tag" || { echo "::error::Start it by hand: gh workflow run release.yml --ref $tag" >&2; status=1; }
gh workflow run testflight.yml --ref "$tag" -f upload=true || {
  echo "::error::Start it by hand: gh workflow run testflight.yml --ref $tag -f upload=true" >&2
  status=1
}
exit "$status"
