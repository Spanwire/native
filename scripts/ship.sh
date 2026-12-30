#!/bin/sh
# After a deploy of the web UI, as the workflow Web deployed (.github/workflows/web-deployed.yml) runs it: tags the main
# commit whose web/ is the deployed web UI with the next patch version, then starts the Mac release and the TestFlight
# upload from that tag. A tag pushed with the workflow's token starts nothing, so both are started here.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
web=${SPANWIRE_WEB_REPO:-https://github.com/Spanwire/web.git}
tries=${SHIP_TRIES:-90}
poll=${SHIP_POLL_SECONDS:-20}

deployed=$(sh "$here/deployed.sh")
attempt=0
while :; do
  git fetch -q --tags origin main
  pinned=$(git show origin/main:web/VERSION)
  [ "$pinned" != "Spanwire/web@$deployed" ] || break
  # Only the newest web commit can still get its pin: anything else is refused at once.
  if [ "$attempt" = 0 ]; then
    newest=$(git ls-remote "$web" refs/heads/main | cut -f1)
    if [ "$newest" != "$deployed" ]; then
      echo "::error::web/ is $pinned, but Spanwire/web@$deployed is deployed (web's main is $newest): not released." >&2
      exit 1
    fi
    gh workflow run pin.yml --ref main
  fi
  attempt=$((attempt + 1))
  if [ "$attempt" -gt "$tries" ]; then
    echo "::error::No pin of Spanwire/web@$deployed reached main: not released. See the workflow Web pin." >&2
    exit 1
  fi
  sleep "$poll"
done

git checkout -q --detach origin/main
tag=$(git tag --points-at HEAD 'v*' | sort -V | tail -1)
if [ -z "$tag" ]; then
  tag=$(git tag | sh "$here/next-version.sh")
  git -c 'user.name=github-actions[bot]' -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com' \
    tag -a "$tag" -m "The web UI at Spanwire/web@$(printf %.7s "$deployed")"
  git push -q origin "refs/tags/$tag"
fi

assets=$(gh release view "$tag" --json assets --jq '.assets[].name' 2>/dev/null || true)
case $assets in
  *.zip*) echo "The Mac app $tag is released already." ;;
  *) gh workflow run release.yml --ref "$tag" ;;
esac
gh workflow run testflight.yml --ref "$tag" -f upload=true
echo "$tag: Spanwire/web@$deployed"
