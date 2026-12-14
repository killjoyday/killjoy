#!/usr/bin/env bash
# The dispatch API can return a run ID before GET /runs/{id} can see it.
# Retry the read only. Repeating a dispatch could submit twice.
set -euo pipefail
run=${1:?Expected a workflow run ID}
for delay in 1 2 4 8 16 32; do
  if sha=$(gh run view "$run" --json headSha --jq .headSha); then
    [[ "$sha" == "$GITHUB_SHA" ]] || { echo "main moved during dispatch" >&2; exit 1; }
    # The watch request can still get a 404 after the first successful read.
    if gh run watch "$run" --exit-status --interval 15; then exit 0; fi
    if result=$(gh run view "$run" --json conclusion --jq '.conclusion // ""'); then
      case "$result" in
        success) exit 0 ;;
        "") ;; # Still running. Reattach to the same run.
        *) echo "Run $run ended with $result" >&2; exit 1 ;;
      esac
    fi
  fi
  sleep "$delay"
done
echo "Run $run could not be tracked after repeated attempts" >&2
exit 1
