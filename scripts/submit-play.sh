#!/usr/bin/env bash
# Stage the locally signed bundle outside public downloads and dispatch on main.
set -euo pipefail
cd "$(dirname "$0")/.."
notes=${1:?Pass English release notes as one argument}
bundle=android/app/build/outputs/bundle/playRelease/app-play-release.aab
digest=$(sha256sum "$bundle" | cut -d ' ' -f 1)
stage=play-stage-${digest:0:16}
gh release create "$stage" --draft --target "$(git rev-parse HEAD)" \
  --notes 'Temporary staging for Killjoy Alpha' "$bundle"
echo "After verifying the release, remove this draft with gh release delete $stage --yes"
asset=$(gh release view "$stage" --json assets --jq '.assets[0].apiUrl')
gh workflow run release-android.yml --ref main -f asset="${asset##*/}" \
  -f sha256="$digest" -f notes="$notes"
