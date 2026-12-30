#!/bin/sh
# The pin of the web UI at one commit of Spanwire/web, as the workflow Web pin (.github/workflows/pin.yml) makes it.
#
#   pin.sh needed <commit>    prints true when this commit still has to be pinned
#   pin.sh publish <commit>   with web/ built at that commit on main: one pin pull request, its CI, and the merge
#
# A pull request made with the workflow's token starts no CI, so publish starts ci.yml on the branch itself, waits and
# merges. Nothing else makes the merge wait: main has no required checks. It ends well only with the pin on main.
set -eu
command=$1
commit=$2
pin="Spanwire/web@$commit"
branch=native-694-web-pin
poll=${PIN_POLL_SECONDS:-20}

pinned() { git show "$1:web/VERSION" 2>/dev/null || true; }

# How $2 stands to $1 in Spanwire/web: identical, ahead, behind or diverged.
stands() { gh api "repos/Spanwire/web/compare/$1...$2" --jq .status; }

needed() {
  git fetch -q origin main
  current=$(pinned origin/main)
  [ "$current" != "$pin" ] || return 1
  case $(stands main "$commit") in
    identical | behind) ;;
    *) echo "::error::$commit is not on Spanwire/web's main." >&2; exit 1 ;;
  esac
  # The pin only moves forward: a run for an older commit, started late or again, leaves a newer one alone.
  on=$(stands "${current#*@}" "$commit") || exit 1
  [ "$on" != behind ]
}

# Commits web/ on top of main as it is now, opens or refreshes the pull request and runs CI on it.
attempt() {
  git fetch -q origin main
  git checkout -q -f -B "$branch" origin/main
  base=$(git rev-parse HEAD)
  rm -rf web
  cp -R "$built" web
  git add -A -f web
  git -c 'user.name=github-actions[bot]' -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com' commit -qm "$title"
  sha=$(git rev-parse HEAD)
  git push -qf origin "$branch"
  number=$(gh pr list --head "$branch" --base main --state open --json number --jq '.[0].number // empty')
  if [ -z "$number" ]; then
    gh pr create --head "$branch" --base main --title "$title" --body "$body"
  else
    gh pr edit "$number" --title "$title" --body "$body"
  fi

  gh workflow run ci.yml --ref "$branch"
  run=
  tries=0
  while [ -z "$run" ]; do
    tries=$((tries + 1))
    [ "$tries" -le 30 ] || { echo "CI did not start for $sha" >&2; exit 1; }
    sleep "$poll"
    run=$(gh run list --workflow ci.yml --commit "$sha" --event workflow_dispatch --json databaseId --jq '.[0].databaseId // empty')
  done
  # The job's time limit ends a CI that never does.
  while :; do
    state=$(gh run view "$run" --json status,conclusion --jq '.status + " " + .conclusion')
    case $state in "completed "*) break ;; esac
    sleep "$poll"
  done
  [ "$state" = "completed success" ] || { echo "::error::CI of the pin: $state (run $run)" >&2; exit 1; }
}

publish() {
  [ "$(cat web/VERSION)" = "$pin" ] || { echo "web/ is not $pin" >&2; exit 1; }
  built=$(mktemp -d)/web
  cp -R web "$built"
  title="NATIVE #694: The page at Spanwire/web@$(printf %.7s "$commit")"
  body="$pin, built by \`scripts/web.sh\`. Spanwire/spanwire#694.

The workflow Web pin merges this pull request once CI is green, and refreshes it for a newer Spanwire/web."
  for _ in 1 2 3; do
    attempt
    git fetch -q origin main
    if [ "$(git rev-parse origin/main)" = "$base" ]; then
      gh pr merge "$branch" --squash --match-head-commit "$sha"
      return
    fi
    echo "main moved while CI ran: pinning again on the new main."
  done
  echo "::error::main kept moving: $pin is not merged." >&2
  exit 1
}

case $command in
  needed) if needed; then echo true; else echo false; fi ;;
  publish) publish ;;
  *) echo "usage: pin.sh needed|publish <commit>" >&2; exit 2 ;;
esac
