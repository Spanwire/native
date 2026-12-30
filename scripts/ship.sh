#!/bin/sh
# Releases the apps for a deployed web UI, as the workflow Web deployed (.github/workflows/web-deployed.yml) runs it once
# that web commit is pinned (ADR 0144): ship.sh <commit>. It waits until the site names the commit, tags the newest main
# commit whose web/ is that commit with the next patch version, and starts the Mac release and the TestFlight upload from
# the tag. A tag pushed with the workflow's token starts nothing, so both are started here.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
web_commit=${1:?usage: ship.sh <commit of Spanwire/web>}
pin="Spanwire/web@$web_commit"
tries=${SHIP_TRIES:-90}
poll=${SHIP_POLL_SECONDS:-20}

# The deploy that called this has checked the site; one that is restarting or still old is asked again.
attempt=1
until [ "$(sh "$here/deployed.sh")" = "$web_commit" ]; do
  if [ "$attempt" -ge "$tries" ]; then
    echo "::error::The site did not come to serve $pin: not released. Once it does, re-run this job." >&2
    exit 1
  fi
  attempt=$((attempt + 1))
  sleep "$poll"
done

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
  echo "::error::main never pinned the deployed $pin: not released." >&2
  exit 1
fi

tag=$(git tag | sh "$here/next-version.sh")
git -c 'user.name=github-actions[bot]' -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com' \
  tag -a "$tag" "$commit" -m "The web UI at Spanwire/web@$(printf %.7s "$web_commit")"
git push -q origin "refs/tags/$tag"
echo "$tag: $pin"

# A release of an older deploy still waiting for approval would be refused, and holds back this one.
for workflow in release.yml testflight.yml; do
  waiting=$(gh run list --workflow "$workflow" --status waiting --json databaseId,headBranch --jq '.[] | select(.headBranch | startswith("v")) | .databaseId')
  for run in $waiting; do
    gh run cancel "$run" || true
  done
done

# Each is started even when the other can't be.
status=0
gh workflow run release.yml --ref "$tag" || { echo "::error::Start it by hand: gh workflow run release.yml --ref $tag" >&2; status=1; }
gh workflow run testflight.yml --ref "$tag" -f upload=true || {
  echo "::error::Start it by hand: gh workflow run testflight.yml --ref $tag -f upload=true" >&2
  status=1
}
exit "$status"
