#!/usr/bin/env bash
# The dispatch API can return a run ID before GET /runs/{id} can see it.
# Retry the read only. Repeating a dispatch could submit twice.
set -euo pipefail
run=${1:?Expected a workflow run ID}
for delay in 1 2 4 8 16 32; do
  if sha=$(gh run view "$run" --json headSha --jq .headSha); then
    [[ "$sha" == "$GITHUB_SHA" ]] || { echo "main moved during dispatch" >&2; exit 1; }
    exec gh run watch "$run" --exit-status --interval 15
  fi
  sleep "$delay"
done
echo "Run $run was not visible after one minute" >&2
exit 1
