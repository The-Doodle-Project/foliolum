#!/bin/sh
# Runs backup.sh against stand-ins for pg_dump, restic, curl and date, and checks what it stores and
# reports. No database, bucket or network: `sh deploy/backup/test.sh`.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# shellcheck disable=SC2016 # the stub expands it, not this shell
printf '#!/bin/sh\necho dump\nexit "${PGDUMP_EXIT:-0}"\n' > "$work/bin/pg_dump"
# Like restic: --stdin stores whatever arrives; --stdin-from-command stores only if the command succeeds.
cat > "$work/bin/restic" <<'STUB'
#!/bin/sh
# `cat config` answers whether the repository can be read; `init` creates one.
if [ "$1" = cat ]; then exit "${CAT_EXIT:-0}"; fi
if [ "$1" = init ]; then echo init >> "$INIT_LOG"; exit 0; fi
# What `dump` hands back of the stored copy: all of it, nothing, or its first bytes.
if [ "$1" = dump ]; then
  echo "$*" >> "$DUMP_LOG"
  case "${DUMP:-whole}" in
    whole) cat "$STORE" ;;
    truncated) head -c 2 "$STORE" ;;
  esac
  exit "${DUMP_EXIT:-0}"
fi
if [ "$1" = forget ]; then echo "$*" >> "$FORGET_LOG"; exit "${FORGET_EXIT:-0}"; fi
if [ "$1" = backup ]; then
  case " $* " in
    *" --stdin-from-command "*)
      while [ "$1" != -- ]; do shift; done
      shift
      data="$("$@")" || exit 1 ;;
    *) data="$(cat)" ;;
  esac
  [ "${RESTIC_EXIT:-0}" = 0 ] || exit "$RESTIC_EXIT"
  echo "$data" >> "$STORE"
fi
STUB
# Like pg_restore on a custom-format archive: --list reads only the head of it, so it passes a cut-off
# copy; writing the restore out reads all of it.
cat > "$work/bin/pg_restore" <<'STUB'
#!/bin/sh
case " $* " in
  *" -l "* | *" --list "*) [ -n "$(head -c 1)" ] ;;
  *) [ "$(cat)" = dump ] ;;
esac
STUB
cat > "$work/bin/curl" <<'STUB'
#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done >> "$CURL_LOG"
exit "${CURL_EXIT:-0}"
STUB
# Retention runs on Sundays only, so the day of the week is chosen by the test.
cat > "$work/bin/date" <<STUB
#!/bin/sh
if [ "\$*" = +%u ]; then echo "\${WEEKDAY:-1}"; else exec $(command -v date) "\$@"; fi
STUB
chmod +x "$work/bin/pg_dump" "$work/bin/pg_restore" "$work/bin/restic" "$work/bin/curl" "$work/bin/date"

checks=0
ok() { # what command...
  what="$1"; shift
  if "$@"; then checks=$((checks + 1)); else echo "FAILED: $what" >&2; cat "$work/curl.log" >&2; exit 1; fi
}
absent() { ! grep -q "$1" "$work/curl.log"; }

run() { # NAME=value...: one backup; its exit status goes in $status
  : > "$work/curl.log"
  : > "$work/forget.log"
  : > "$work/store"
  : > "$work/dump.log"
  : > "$work/init.log"
  status=0
  env PATH="$work/bin:$PATH" CURL_LOG="$work/curl.log" FORGET_LOG="$work/forget.log" STORE="$work/store" DUMP_LOG="$work/dump.log" INIT_LOG="$work/init.log" \
    RESTIC_REPOSITORY=r RESTIC_PASSWORD=p PGPASSWORD=p PGUSER=u OTEL_EXPORTER_OTLP_ENDPOINT=http://collector \
    "$@" sh "$here/backup.sh" > /dev/null 2>&1 || status=$?
}

before="$(date +%s)"
run
after="$(date +%s)"
ok "a good run succeeds" [ "$status" = 0 ]
ok "it stores the dump" grep -qx dump "$work/store"
ok "it logs success" grep -q '"foliolum backup ok"' "$work/curl.log"
ok "other days forget nothing" [ ! -s "$work/forget.log" ]
ok "other days log no clean-up" absent "cleanup ok"
ok "it posts to the metrics path" grep -qx 'http://collector/v1/metrics' "$work/curl.log"
ok "the gauge has the contract's name" grep -q '"name":"backup.last_success.timestamp","unit":"s","gauge"' "$work/curl.log"
ok "it names the service" grep -q '"service.name","value":{"stringValue":"foliolum-backup"}' "$work/curl.log"
ok "it says production" grep -q '"deployment.environment","value":{"stringValue":"production"}' "$work/curl.log"
at="$(sed -n 's/.*"asInt":"\([0-9]*\)".*/\1/p' "$work/curl.log")"
ok "the value is now, in seconds" [ "${at:-0}" -ge "$before" ]
ok "the value is not in the future" [ "$at" -le "$after" ]
if command -v python3 > /dev/null; then
  ok "the payload is JSON" python3 -I -c 'import json, sys; [json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]' "$work/curl.log"
fi

run PGDUMP_EXIT=1
ok "a failed dump fails the job" [ "$status" != 0 ]
ok "a failed dump stores nothing" [ ! -s "$work/store" ]
ok "it logs the failure" grep -q '"foliolum backup FAILED"' "$work/curl.log"
ok "it does not log success" absent '"foliolum backup ok"'
ok "it reports no success time" absent last_success

run RESTIC_EXIT=1
ok "a failed store fails the job" [ "$status" != 0 ]
ok "a failed store reports no success time" absent last_success
ok "a failed store is logged as a failure" grep -q '"foliolum backup FAILED"' "$work/curl.log"

# A snapshot that is listed but cannot be restored is not a backup.
not_proven() { # what NAME=value...
  what="$1"; shift
  run "$@"
  ok "$what fails the job" [ "$status" != 0 ]
  ok "$what is logged as a failure" grep -q '"foliolum backup FAILED"' "$work/curl.log"
  ok "$what is not logged as success" absent '"foliolum backup ok"'
  ok "$what reports no success time" absent last_success
}
not_proven "an empty stored dump" DUMP=empty
not_proven "a cut-off stored dump" DUMP=truncated
not_proven "a stored dump that cannot be read" DUMP=empty DUMP_EXIT=1
not_proven "a read error after the last byte" DUMP_EXIT=1
run WEEKDAY=7 DUMP=truncated
ok "a dump that does not read back forgets nothing older" [ ! -s "$work/forget.log" ]
run
ok "it reads the stored dump back" grep -qx 'dump --tag foliolum --host foliolum latest foliolum.dump' "$work/dump.log"

# A repository that cannot be read may be a wrong address or password: a new one there would report
# good backups with none of the history. Creating one is asked for (RESTIC_INIT=1).
run
ok "a repository that reads is not created again" [ ! -s "$work/init.log" ]
run CAT_EXIT=1
ok "an unreadable repository fails the job" [ "$status" != 0 ]
ok "an unreadable repository is not created anew" [ ! -s "$work/init.log" ]
ok "an unreadable repository stores nothing" [ ! -s "$work/store" ]
ok "an unreadable repository is logged as a failure" grep -q '"foliolum backup FAILED"' "$work/curl.log"
ok "an unreadable repository reports no success time" absent last_success
run CAT_EXIT=10 RESTIC_INIT=0
ok "only 1 opts in" [ ! -s "$work/init.log" ]
run CAT_EXIT=10 RESTIC_INIT=1
ok "asked for, a missing repository is created" [ -s "$work/init.log" ]
ok "and backed up to" [ "$status" = 0 ]
run RESTIC_INIT=1
ok "asked for, a repository that reads is left alone" [ ! -s "$work/init.log" ]

run CURL_EXIT=7
ok "a collector that is down does not fail the backup" [ "$status" = 0 ]

run OTEL_EXPORTER_OTLP_ENDPOINT=
ok "a run without telemetry succeeds" [ "$status" = 0 ]
ok "it sends nothing" [ ! -s "$work/curl.log" ]

# Deleted data must leave the backups within 90 days (TDP-1557). The oldest copy a rotation can hold
# is its longest --keep window, plus the week until the next prune. A --keep rule this does not know
# (monthly, yearly, last, within, tag) fails rather than passing unmeasured.
oldest_days() { # the forget line: prints the bound in days, or fails
  # shellcheck disable=SC2086 # split the logged line back into words
  set -- $1
  most=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --keep-daily) days="$2"; shift ;;
      --keep-weekly) days=$(($2 * 7)); shift ;;
      --keep-*) return 1 ;;
      *) days=0 ;;
    esac
    if [ "$days" -gt "$most" ]; then most="$days"; fi
    shift
  done
  [ "$most" -gt 0 ] && echo $((most + 7))
}
within_90() { d="$(oldest_days "$1")" && [ "$d" -le 90 ]; }
too_long() { ! within_90 "$1"; }

run WEEKDAY=7
kept="$(cat "$work/forget.log")"
ok "a Sunday run applies the retention" [ -n "$kept" ]
ok "no copy outlives 90 days" within_90 "$kept"
ok "it prunes what it forgets" grep -q -- '--prune --max-unused 0' "$work/forget.log"
ok "a finished clean-up is logged" grep -q '"foliolum backup cleanup ok"' "$work/curl.log"
ok "the check catches monthly copies" too_long "forget --keep-daily 14 --keep-monthly 3"
ok "the check catches too many weekly copies" too_long "forget --keep-daily 14 --keep-weekly 13"

run WEEKDAY=7 FORGET_EXIT=1
ok "a failed clean-up fails the run" [ "$status" != 0 ]
ok "a failed clean-up is not logged as done" absent "cleanup ok"
ok "a failed clean-up reports no success time" absent last_success

echo "backup.sh: $checks checks passed"
