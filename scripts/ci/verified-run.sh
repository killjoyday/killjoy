#!/usr/bin/env bash
# Only accept the repository's own push or explicitly requested full CI on main.
set -euo pipefail
repo="repos/$GITHUB_REPOSITORY"
[[ "$GITHUB_REF" == refs/heads/main ]]
[[ "$(gh api "$repo/commits/main" --jq .sha)" == "$GITHUB_SHA" ]] || {
  echo "main moved. Start again from the new commit." >&2
  exit 1
}
runs=$(gh api "$repo/actions/workflows/ci.yml/runs?branch=main&head_sha=$GITHUB_SHA&status=success" |
  jq -r --arg full "${FULL:-false}" --arg sha "$GITHUB_SHA" --arg repo "$GITHUB_REPOSITORY" '
  .workflow_runs[] | select(.head_sha == $sha and .head_repository.full_name == $repo and
    (($full != "true" and .event == "push") or .event == "workflow_dispatch")) | .id')
for id in $runs; do
  jobs=$(gh api "$repo/actions/runs/$id/jobs?per_page=100")
  jq -e '.jobs | any(.name == "Killjoy CI" and .conclusion == "success")' <<<"$jobs" >/dev/null || continue
  if [[ "${FULL:-false}" == true ]]; then
    jq -e '.jobs | all(.conclusion == "success")' <<<"$jobs" >/dev/null || continue
  fi
  echo "$id"
  exit 0
done
echo "No qualifying green CI for $GITHUB_SHA. Run CI manually on main first." >&2
exit 1
