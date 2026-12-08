#!/usr/bin/env bash
# Runs the web app's end-to-end suite against the published page and the
# deployed relay, with a local `killjoyd` joined to that relay. No web server or
# `wrangler dev` is started.
#
#   scripts/web-e2e-deployed.sh [playwright args]   # e.g. --browser=firefox
#
# The relay's address and signup token come from $KILLJOY_RELAY_ENV
# (default ~/.config/killjoy/relay.env: KILLJOY_RELAY_URL, KILLJOY_SIGNUP_TOKEN), the
# page's address from $KILLJOY_WEB_APP_URL (default the published one). Every
# run makes new accounts on the deployed relay, which can't be deleted.
# Needs `killjoyd` and `killjoy` built (see web/README.md).
set -euo pipefail

env_file="${KILLJOY_RELAY_ENV:-$HOME/.config/killjoy/relay.env}"
if [[ ! -r "$env_file" ]]; then
  echo "error: $env_file is missing; it should set KILLJOY_RELAY_URL and KILLJOY_SIGNUP_TOKEN" >&2
  exit 1
fi
# shellcheck disable=SC1090
source "$env_file"
: "${KILLJOY_RELAY_URL:?$env_file sets no KILLJOY_RELAY_URL}"
: "${KILLJOY_SIGNUP_TOKEN:?$env_file sets no KILLJOY_SIGNUP_TOKEN}"

export KILLJOY_E2E_APP_URL="${KILLJOY_WEB_APP_URL:-https://app.killjoy.day}"
export KILLJOY_E2E_RELAY="$KILLJOY_RELAY_URL"
export KILLJOY_E2E_SIGNUP_TOKEN="$KILLJOY_SIGNUP_TOKEN"
unset KILLJOY_SIGNUP_TOKEN

echo "page:  $KILLJOY_E2E_APP_URL"
echo "relay: $KILLJOY_E2E_RELAY"
cd "$(dirname "$0")/../web"
exec pnpm exec playwright test --config playwright.app.config.ts "$@"
