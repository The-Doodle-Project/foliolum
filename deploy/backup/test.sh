#!/bin/sh
# Runs backup.sh against stand-ins for pg_dump, restic and curl, and checks what it reports. No
# database, bucket or network: `sh deploy/backup/test.sh`.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

printf '#!/bin/sh\necho dump\n' > "$work/bin/pg_dump"
cat > "$work/bin/restic" <<'STUB'
#!/bin/sh
if [ "$1" = backup ]; then
  cat > /dev/null
  exit "${RESTIC_EXIT:-0}"
fi
STUB
cat > "$work/bin/curl" <<'STUB'
#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done >> "$CURL_LOG"
exit "${CURL_EXIT:-0}"
STUB
chmod +x "$work/bin/pg_dump" "$work/bin/restic" "$work/bin/curl"

checks=0
ok() { # what command...
  what="$1"; shift
  if "$@"; then checks=$((checks + 1)); else echo "FAILED: $what" >&2; cat "$CURL_LOG" >&2; exit 1; fi
}
absent() { ! grep -q "$1" "$CURL_LOG"; }

run() { # NAME=value...: one backup; its exit status goes in $status
  CURL_LOG="$work/curl.log"
  : > "$CURL_LOG"
  status=0
  env PATH="$work/bin:$PATH" CURL_LOG="$CURL_LOG" RESTIC_REPOSITORY=r RESTIC_PASSWORD=p PGPASSWORD=p PGUSER=u \
    "$@" sh "$here/backup.sh" > /dev/null 2>&1 || status=$?
}

before="$(date +%s)"
run OTEL_EXPORTER_OTLP_ENDPOINT=http://collector
after="$(date +%s)"
ok "a good run succeeds" [ "$status" = 0 ]
ok "it logs success" grep -q '"foliolum backup ok"' "$CURL_LOG"
ok "it posts to the metrics path" grep -qx 'http://collector/v1/metrics' "$CURL_LOG"
ok "the gauge has the contract's name" grep -q '"name":"backup.last_success.timestamp","unit":"s","gauge"' "$CURL_LOG"
ok "it names the service" grep -q '"service.name","value":{"stringValue":"foliolum-backup"}' "$CURL_LOG"
ok "it says production" grep -q '"deployment.environment","value":{"stringValue":"production"}' "$CURL_LOG"
at="$(sed -n 's/.*"asInt":"\([0-9]*\)".*/\1/p' "$CURL_LOG")"
ok "the value is now, in seconds" [ "${at:-0}" -ge "$before" ]
ok "the value is not in the future" [ "$at" -le "$after" ]
if command -v python3 > /dev/null; then
  ok "the payload is JSON" python3 -I -c 'import json, sys; [json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]' "$CURL_LOG"
fi

run OTEL_EXPORTER_OTLP_ENDPOINT=http://collector RESTIC_EXIT=1
ok "a failed run fails" [ "$status" != 0 ]
ok "it logs the failure" grep -q '"foliolum backup FAILED"' "$CURL_LOG"
ok "it reports no success time" absent last_success

run OTEL_EXPORTER_OTLP_ENDPOINT=http://collector CURL_EXIT=7
ok "a collector that is down does not fail the backup" [ "$status" = 0 ]

run OTEL_EXPORTER_OTLP_ENDPOINT=
ok "a run without telemetry succeeds" [ "$status" = 0 ]
ok "it sends nothing" [ ! -s "$CURL_LOG" ]

echo "backup.sh: $checks checks passed"
