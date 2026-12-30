#!/bin/sh
# Writes one release's cask into a clone of the tap and pushes it: push-cask.sh <tap clone> <version> <sha256>
# Other releases push to the same tap, so it starts from the tap's newest main and tries again when that moved.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
version=$2
cask=Casks/spanwire.rb
cd "$1"
for attempt in 1 2 3 4 5; do
  git fetch -q origin main
  git reset -q --hard origin/main
  current=$(sed -n 's/^  version "\(.*\)"$/\1/p' "$cask" 2>/dev/null || true)
  if [ -n "$current" ] && [ "$current" != "$version" ] && [ "$(printf '%s\n%s\n' "$current" "$version" | sort -V | tail -1)" = "$current" ]; then
    echo "The tap has the newer $current: its cask stays."
    exit 0
  fi
  mkdir -p Casks
  sh "$here/cask.sh" "$version" "$3" > "$cask"
  git add "$cask"
  if git diff --cached --quiet; then
    exit 0
  fi
  git -c user.name=spanwire-release -c user.email=noreply@github.com commit -qm "spanwire $version"
  if git push -q origin HEAD:main; then
    exit 0
  fi
done
echo "could not push the cask to the tap" >&2
exit 1
