#!/usr/bin/env bash
# Runs the web app's end-to-end suite in Playwright's WebKit, inside
# Playwright's own container image, for hosts where WebKit can't start
# (on Arch it needs ICU 74, which Arch doesn't ship). The container runs only
# a Playwright browser server on the host's network, so the browser reaches
# the local page, relay and `killjoyd` as it would on the host; the tests run
# here as usual.
#
#   scripts/web-e2e-webkit.sh [playwright args]
#   KILLJOY_E2E_DEPLOYED=1 scripts/web-e2e-webkit.sh   # against the deployed page and relay
#
# Needs Docker and the image named below, which matches web/'s Playwright.
# Where WebKit starts on the host, `pnpm e2e:app --browser=webkit` is enough.
set -euo pipefail

cd "$(dirname "$0")/.."
version="$(node -p 'require("./web/node_modules/@playwright/test/package.json").version')"
image="mcr.microsoft.com/playwright:v${version}-noble"
port="${KILLJOY_E2E_BROWSER_PORT:-3917}"
name="killjoy-e2e-webkit-$$"

docker run -d --rm --init --name "$name" --network host --user pwuser --workdir /home/pwuser "$image" \
  /bin/sh -c "npx -y playwright@${version} run-server --port ${port} --host 127.0.0.1" >/dev/null
trap 'docker stop -t 2 "$name" >/dev/null 2>&1 || true' EXIT
for _ in $(seq 1 120); do
  if curl -s -o /dev/null "http://127.0.0.1:${port}/"; then break; fi
  sleep 0.5
done

export KILLJOY_E2E_BROWSER_SERVER="ws://127.0.0.1:${port}/"
if [[ -n "${KILLJOY_E2E_DEPLOYED:-}" ]]; then
  scripts/web-e2e-deployed.sh --browser=webkit "$@"
else
  (cd web && pnpm exec playwright test --config playwright.app.config.ts --browser=webkit "$@")
fi
