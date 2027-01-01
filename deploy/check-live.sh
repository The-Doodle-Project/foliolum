#!/usr/bin/env bash
# Checks that the public address serves the editor built from one commit (deploy.yml, after the roll).
# The image names its commit in the X-Foliolum-Commit header (image/prepare.sh).
#
#   deploy/check-live.sh <url> <commit sha>
#
# Asks for HTML the way a browser does (Accept: text/html), which is when Cloudflare would inject its
# analytics beacon; the page must arrive without it.
set -euo pipefail
url="${1:?usage: check-live.sh <url> <commit sha>}"
sha="${2:?usage: check-live.sh <url> <commit sha>}"
ua="Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36"

served=""
for _ in $(seq 1 "${CHECK_TRIES:-15}"); do
  headers="$(curl -sS --max-time 10 -A "$ua" -o /dev/null -D - "${url}/" | tr -d '\r' || true)"
  body="$(curl -sS --compressed --max-time 10 -A "$ua" -H 'Accept: text/html,application/xhtml+xml' "${url}/" || true)"
  served="$(sed -n 's/^[Xx]-[Ff]oliolum-[Cc]ommit: *//p' <<<"$headers" | tail -n1)"
  if [ "$served" = "$sha" ] &&
     grep -qi "^content-security-policy: default-src 'none'" <<<"$headers" &&
     grep -qF 'Based on DesignCraft.' <<<"$body"; then
    if grep -qF cloudflareinsights <<<"$body"; then
      echo "::error::${url}/ carries Cloudflare's analytics beacon, which the CSP blocks (Cache-Control: no-transform missing?)"
      exit 1
    fi
    echo "${url}/ serves the editor built from ${sha}"
    exit 0
  fi
  sleep "${CHECK_SLEEP:-4}"
done
echo "::error::${url}/ did not serve the editor built from ${sha} (commit served: ${served:-none})"
exit 1
