#!/usr/bin/env bash
# Runs check-live.sh against a stand-in curl. No network: `bash deploy/check-live-test.sh`.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# With -D - it prints the headers, otherwise the body.
cat > "$work/bin/curl" <<'STUB'
#!/bin/sh
case " $* " in
  *" -D - "*) cat "$HEADERS" ;;
  *) cat "$BODY" ;;
esac
STUB
chmod +x "$work/bin/curl"

want=1111111111111111111111111111111111111111
other=2222222222222222222222222222222222222222
csp="content-security-policy: default-src 'none'; script-src 'self'"
page='<p>Based on DesignCraft.</p>'

checks=0
expect() { # exit-wanted what commit-header-line body
  printf 'HTTP/2 200\r\n%s\r\n%s\r\n\r\n' "$csp" "$3" > "$work/headers"
  printf '%s\n' "$4" > "$work/body"
  got=0
  env PATH="$work/bin:$PATH" HEADERS="$work/headers" BODY="$work/body" CHECK_TRIES=2 CHECK_SLEEP=0 \
    bash "$here/check-live.sh" https://app.example "$want" > "$work/out" 2>&1 || got=1
  if [ "$got" != "$1" ]; then echo "FAILED: $2" >&2; cat "$work/out" >&2; exit 1; fi
  checks=$((checks + 1))
}

expect 0 "the new build passes" "x-foliolum-commit: $want" "$page"
expect 1 "another build fails" "x-foliolum-commit: $other" "$page"
expect 1 "a build that names no commit fails" "x-other: 1" "$page"
expect 1 "a longer value fails" "x-foliolum-commit: ${want}ff" "$page"
expect 1 "a page that is not the editor fails" "x-foliolum-commit: $want" "<p>hello</p>"
expect 1 "an injected beacon fails" "x-foliolum-commit: $want" "$page cloudflareinsights"

echo "check-live.sh: $checks checks passed"
