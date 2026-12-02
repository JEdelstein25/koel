#!/usr/bin/env bash
# App shell smoke check (#203): loads the Vue app from a koel backend with agent-browser, checks that it booted
# from window.KOEL, signs in as the default admin through the login form, and fails unless the home screen shows.
#
# Usage: scripts/app-smoke/run.sh [BASE_URL]      (default http://127.0.0.1:8200, the Rust front door)
# Env:   SMOKE_EMAIL (default admin@koel.dev), SMOKE_PASSWORD (default: the legacy app's FIRST_ADMIN_PASSWORD),
#        SMOKE_OUT (default .amp/in/artifacts/app-smoke)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
legacy="${KOEL_LEGACY_DIR:-$repo_root/../koel-legacy}"
base_url="${1:-http://127.0.0.1:8200}"
base_url="${base_url%/}"
email="${SMOKE_EMAIL:-admin@koel.dev}"
password="${SMOKE_PASSWORD:-$(cd "$legacy" && php -r 'require "vendor/autoload.php"; echo App\Models\User::FIRST_ADMIN_PASSWORD;')}"
out="${SMOKE_OUT:-$repo_root/.amp/in/artifacts/app-smoke}"
mkdir -p "$out"
rm -f "$out"/*.png

export AGENT_BROWSER_SESSION="app-smoke-$$"
ab() { agent-browser "$@"; }
trap 'ab close >/dev/null 2>&1 || true' EXIT

failures=0
pass() { echo "  PASS $*"; }
fail() { echo "  FAIL $*"; failures=$((failures + 1)); }

echo "Backend $base_url, user $email"
ab open "$base_url/" >/dev/null
ab set viewport 1280 800 2 >/dev/null

# The page must boot the app from the globals the index page renders.
booted="$(ab eval 'Boolean(window.KOEL && window.KOEL.base_url && window.KOEL.build && (window.KOEL.accepted_audio_extensions || []).length)' 2>/dev/null || true)"
if [[ "$booted" == "true" ]]; then
  pass "window.KOEL has base_url, build and accepted_audio_extensions"
else
  fail "window.KOEL is missing or incomplete ($booted)"
fi

if ab wait '[data-testid=login-form] input[type=email]' >/dev/null 2>&1; then
  pass "login form shows"
  ab screenshot "$out/1-login.png" >/dev/null
  ab fill '[data-testid=login-form] input[type=email]' "$email" >/dev/null
  ab fill '[data-testid=login-form] input[type=password]' "$password" >/dev/null
  ab click '[data-testid=login-form] [data-testid=submit]' >/dev/null
  if ab wait '#homeWrapper' >/dev/null 2>&1; then
    ab wait 1500 >/dev/null
    pass "signed in; the home screen shows"
  else
    fail "the home screen did not show after signing in"
  fi
else
  fail "the login form did not show"
fi
ab screenshot "$out/2-home.png" >/dev/null || true

echo "Screenshots in $out"
if ((failures)); then
  echo "$failures check(s) failed"
  exit 1
fi
echo "All checks passed"
