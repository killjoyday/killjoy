#!/usr/bin/env bash
# Runs the web app's end-to-end suite against the published page and the
# deployed relay, with a local `mastd` joined to that relay. No web server or
# `wrangler dev` is started.
#
#   scripts/web-e2e-deployed.sh [playwright args]   # e.g. --browser=firefox
#
# The relay's address and signup token come from $MAST_RELAY_ENV
# (default ~/.config/mast/relay.env: MAST_RELAY_URL, MAST_SIGNUP_TOKEN), the
# page's address from $MAST_WEB_APP_URL (default the published one). Every
# run makes new accounts on the deployed relay, which can't be deleted.
# Needs `mastd` and `mast` built (see web/README.md).
set -euo pipefail

env_file="${MAST_RELAY_ENV:-$HOME/.config/mast/relay.env}"
if [[ ! -r "$env_file" ]]; then
  echo "error: $env_file is missing; it should set MAST_RELAY_URL and MAST_SIGNUP_TOKEN" >&2
  exit 1
fi
# shellcheck disable=SC1090
source "$env_file"
: "${MAST_RELAY_URL:?$env_file sets no MAST_RELAY_URL}"
: "${MAST_SIGNUP_TOKEN:?$env_file sets no MAST_SIGNUP_TOKEN}"

export MAST_E2E_APP_URL="${MAST_WEB_APP_URL:-https://mast-web-app.callumalpass.workers.dev}"
export MAST_E2E_RELAY="$MAST_RELAY_URL"
export MAST_E2E_SIGNUP_TOKEN="$MAST_SIGNUP_TOKEN"
unset MAST_SIGNUP_TOKEN

echo "page:  $MAST_E2E_APP_URL"
echo "relay: $MAST_E2E_RELAY"
cd "$(dirname "$0")/../web"
exec pnpm exec playwright test --config playwright.app.config.ts "$@"
