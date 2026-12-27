#!/usr/bin/env bash
# The editor's browser smoke (apps/foliolum-web/e2e/editor.spec.mjs) against a built image, served by
# the image's own nginx with its real Content-Security-Policy. CI runs it on the pushed image, before
# the deploy. Needs docker only: nothing is bind-mounted, so it also works from a job that is itself a
# container.
#
#   deploy/e2e-image.sh <image>
#
# Playwright's image carries Chromium and runs in the app container's network. On failure, traces and
# screenshots are copied to ./e2e-image-results.
set -euo pipefail
image="${1:?usage: e2e-image.sh <image>}"
web="$(cd "$(dirname "$0")/../apps/foliolum-web" && pwd)"
# The same version as the test runner in e2e/package.json.
version="$(sed -n 's/.*"@playwright\/test": "\([0-9.]*\)".*/\1/p' "$web/e2e/package.json")"
[ -n "$version" ] || { echo "no @playwright/test version in e2e/package.json" >&2; exit 1; }

# Jobs share the host Docker, so the names carry the run as well as the shell PID.
name="foliolum-app-e2e-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-0}-$$"
trap 'docker rm -f "$name-browser" "$name" >/dev/null 2>&1 || true' EXIT
docker run -d --name "$name" --read-only --tmpfs /tmp --cap-drop ALL \
  --security-opt no-new-privileges:true "$image" >/dev/null

# shellcheck disable=SC2016 # the container's shell expands it
run='set -eu
cd /e2e
npm ci --ignore-scripts --no-audit --no-fund
npx playwright test editor.spec.mjs
# A run that matched no tests tells nothing; require a real pass.
node -e "
  const s = JSON.parse(require(\"fs\").readFileSync(\"results.json\", \"utf8\")).stats;
  console.log(\"smoke:\", JSON.stringify(s));
  if (s.expected < 1 || s.unexpected || s.flaky || s.skipped) { console.error(\"smoke did not pass at least one test\"); process.exit(1); }
"'
docker create --name "$name-browser" --network "container:$name" --shm-size 1g \
  -e E2E_BASE_URL=http://127.0.0.1:8080 "mcr.microsoft.com/playwright:v${version}-noble" sh -c "$run" >/dev/null
tar -C "$web" --exclude node_modules --exclude test-results --exclude results.json -cf - e2e |
  docker cp - "$name-browser:/"

if ! docker start -a "$name-browser"; then
  docker cp "$name-browser:/e2e/test-results" e2e-image-results || true
  echo "the editor smoke failed against $image" >&2
  exit 1
fi
