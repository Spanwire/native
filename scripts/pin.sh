#!/bin/sh
# The pin of the web UI at one commit of Spanwire/web, as the workflow Web pin (.github/workflows/pin.yml) makes it.
#
#   pin.sh needed <commit>    prints true when this commit still has to be pinned
#   pin.sh publish <commit>   with web/ built at that commit on main: one pin pull request, its CI, and the merge
#
# A pull request made with the workflow's token starts no CI, so publish starts ci.yml on the branch itself, waits and
# merges. Nothing else makes the merge wait: main has no required checks.
set -eu
command=$1
commit=$2
pin="Spanwire/web@$commit"
branch=native-694-web-pin
poll=${PIN_POLL_SECONDS:-20}

pinned() { git show "$1:web/VERSION" 2>/dev/null || true; }

needed() {
  git fetch -q origin main
  [ "$(pinned origin/main)" != "$pin" ] || return 1
  # A pin whose CI failed is not tried again until main or Spanwire/web moves, or someone starts the workflow by hand.
  if [ "${FORCE:-}" != true ] && git fetch -q origin "$branch" 2>/dev/null; then
    head=$(git rev-parse FETCH_HEAD)
    if [ "$(pinned "$head")" = "$pin" ] && [ "$(git rev-parse "$head^")" = "$(git rev-parse origin/main)" ]; then
      last=$(gh run list --workflow ci.yml --commit "$head" --json conclusion --jq '.[0].conclusion // empty')
      [ "$last" != failure ] || return 1
    fi
  fi
}

publish() {
  [ "$(cat web/VERSION)" = "$pin" ] || { echo "web/ is not $pin" >&2; exit 1; }
  base=$(git rev-parse HEAD)
  title="NATIVE #694: The page at Spanwire/web@$(printf %.7s "$commit")"
  body="$pin, built by \`scripts/web.sh\`. Spanwire/spanwire#694.

The workflow Web pin refreshes this pull request with every change of Spanwire/web's main and merges it once CI is green."
  git checkout -q -B "$branch"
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

  git fetch -q origin main
  if [ "$(git rev-parse origin/main)" != "$base" ]; then
    echo "main moved while CI ran: the next run pins on the new main."
    return
  fi
  gh pr merge "$branch" --squash --match-head-commit "$sha"
}

case $command in
  needed) if needed; then echo true; else echo false; fi ;;
  publish) publish ;;
  *) echo "usage: pin.sh needed|publish <commit>" >&2; exit 2 ;;
esac
