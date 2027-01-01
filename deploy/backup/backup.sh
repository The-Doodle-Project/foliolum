#!/bin/sh
# One backup: a custom-format dump straight into restic (no dump file on disk, nothing to clean
# up), then a retention pass on Sundays. Restic encrypts on this side, so the bucket only ever holds
# ciphertext. Custom format, so pg_restore can bring back one table (the templates, say) on its own.
#
# Settings: backup.env (RESTIC_REPOSITORY, RESTIC_PASSWORD, AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY,
# BACKUP_AT, OTEL_EXPORTER_OTLP_ENDPOINT, OTEL_AUTH_HEADER), from OpenBao secret/apps/foliolum-backup.
# RESTIC_INIT=1 only for the first backup to a new repository.
set -eu

: "${RESTIC_REPOSITORY:?}" "${RESTIC_PASSWORD:?}" "${PGPASSWORD:?}"
host="${PGHOST:-foliolum-db}"
db="${PGDATABASE:-foliolum}"
export RESTIC_CACHE_DIR=/tmp/restic-cache

notify() { # level message: a notice must never be the reason a backup fails
  [ -n "${OTEL_EXPORTER_OTLP_ENDPOINT:-}" ] || return 0
  sev=9; [ "$1" = ERROR ] && sev=17
  now="$(date +%s)000000000"
  curl -sS --max-time 10 -o /dev/null -X POST "${OTEL_EXPORTER_OTLP_ENDPOINT}/v1/logs" \
    -H "Content-Type: application/json" ${OTEL_AUTH_HEADER:+-H "$OTEL_AUTH_HEADER"} \
    -d "{\"resourceLogs\":[{\"resource\":{\"attributes\":[{\"key\":\"service.name\",\"value\":{\"stringValue\":\"foliolum-backup\"}}]},\"scopeLogs\":[{\"logRecords\":[{\"timeUnixNano\":\"$now\",\"severityNumber\":$sev,\"severityText\":\"$1\",\"body\":{\"stringValue\":\"$2\"}}]}]}]}" \
    || true
}
measure() { # when the last good backup finished. Sent only after one, so a failed run lets the age grow
  [ -n "${OTEL_EXPORTER_OTLP_ENDPOINT:-}" ] || return 0
  at="$(date +%s)"
  curl -sS --max-time 10 -o /dev/null -X POST "${OTEL_EXPORTER_OTLP_ENDPOINT}/v1/metrics" \
    -H "Content-Type: application/json" ${OTEL_AUTH_HEADER:+-H "$OTEL_AUTH_HEADER"} \
    -d "{\"resourceMetrics\":[{\"resource\":{\"attributes\":[{\"key\":\"service.name\",\"value\":{\"stringValue\":\"foliolum-backup\"}},{\"key\":\"deployment.environment\",\"value\":{\"stringValue\":\"${DEPLOYMENT_ENVIRONMENT:-production}\"}}]},\"scopeMetrics\":[{\"metrics\":[{\"name\":\"backup.last_success.timestamp\",\"unit\":\"s\",\"gauge\":{\"dataPoints\":[{\"timeUnixNano\":\"${at}000000000\",\"asInt\":\"$at\"}]}}]}]}]}" \
    || true
}
trap 'rm -f "${readback:-}"; notify ERROR "foliolum backup FAILED"; exit 1' EXIT

# A repository that cannot be read may be a wrong address or password, and a new one there would hold
# none of the history. So one is created only when backup.env says RESTIC_INIT=1.
if ! restic cat config >/dev/null; then
  if [ "${RESTIC_INIT:-}" != 1 ]; then
    echo "cannot read the restic repository; for a first backup to a new one, set RESTIC_INIT=1" >&2
    exit 1
  fi
  restic init
fi
# restic runs pg_dump itself, so a dump that fails stores no snapshot and fails the job. Piped in, this
# shell would only see restic's exit status and keep a broken or empty dump as a good backup.
restic backup --stdin-from-command --stdin-filename foliolum.dump --tag foliolum --host foliolum \
  -- pg_dump -h "$host" -U "${PGUSER:?}" -d "$db" -Fc --no-owner

# Prove the snapshot can be restored, not merely that it is listed: read the stored dump back and have
# pg_restore write the whole restore out, to nowhere. Not --list, which reads only the table of contents
# and so passes a cut-off dump. This shell has no pipefail, so a good read says so in a file.
readback="$(mktemp)"
{ restic dump --tag foliolum --host foliolum latest foliolum.dump && echo ok > "$readback"; } |
  pg_restore -f /dev/null
[ -s "$readback" ]
rm -f "$readback"

# Deleted data must be gone from the backups within 90 days (TDP-1557); test.sh holds this line to
# that. --group-by '' keeps one rotation even if the host or file name ever changes, and
# --max-unused 0 stops prune leaving unreferenced data behind in the bucket.
if [ "$(date +%u)" = 7 ]; then
  restic forget --tag foliolum --group-by '' --keep-daily 14 --keep-weekly 4 --prune --max-unused 0
  # The "Backup clean-up stalled" alert looks for this line (scripts/signoz/alert_rules.py).
  notify INFO "foliolum backup cleanup ok"
  echo "cleanup ok $(date -u +%FT%TZ)"
fi

trap - EXIT
notify INFO "foliolum backup ok"
measure
echo "backup ok $(date -u +%FT%TZ)"
