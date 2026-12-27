#!/usr/bin/env bash
# Runs doodlessd/deploy.sh against stand-ins for docker, flock, sleep and smoke.sh, and checks what it
# leaves in .env and what it starts. No docker or network: `bash deploy/deploy-test.sh`.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# docker compose pull|up and docker inspect. FAIL_PULL and FAIL_UP fail when .env names a new image;
# UNHEALTHY names a container that is unhealthy while .env names a new image.
cat > "$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$DOCKER_LOG"
new() { grep -q ':new$' .env; }
case " $* " in
  *" pull "*) if [ -n "${FAIL_PULL:-}" ] && [[ " $* " == *" $FAIL_PULL "* ]] && new; then exit 1; fi ;;
  *" up "*)
    cat .env >> "$UP_LOG"; echo -- >> "$UP_LOG"
    if [ -n "${FAIL_UP:-}" ] && new; then exit 1; fi ;;
  " inspect "*)
    name="${*: -1}"
    if [ "$name" = "${UNHEALTHY:-}" ] && new; then echo unhealthy; else echo healthy; fi ;;
esac
STUB
printf '#!/bin/sh\nexit 0\n' > "$work/bin/flock"
printf '#!/bin/sh\nexit 0\n' > "$work/bin/sleep"
chmod +x "$work/bin/"*

old='FOLIOLUM_APP_IMAGE=app:old
FOLIOLUM_API_IMAGE=api:old
FOLIOLUM_BACKUP_IMAGE=backup:old
SECRET=kept'

checks=0
ok() { # what command...
  what="$1"; shift
  if "$@"; then checks=$((checks + 1)); else echo "FAILED: $case_name: $what" >&2; cat "$work/out" "$work/stack/.env" >&2; exit 1; fi
}

run() { # case-name .env-contents NAME=value...: one deploy of the new tags; exit status in $status
  case_name="$1"
  rm -rf "$work/stack"
  mkdir "$work/stack"
  cp "$here/doodlessd/deploy.sh" "$work/stack/"
  # shellcheck disable=SC2016 # the stub expands it, not this shell
  printf '#!/bin/sh\necho "smoke said so" || exit 1\nexit "${SMOKE_EXIT:-0}"\n' > "$work/stack/smoke.sh"
  chmod +x "$work/stack/smoke.sh"
  printf '%s\n' "$2" > "$work/stack/.env"
  shift 2
  : > "$work/docker.log"
  : > "$work/up.log"
  status=0
  if [ -n "${closed:-}" ]; then
    # A pipe whose reader has gone, as when the ssh session that ran the deploy drops.
    : > "$work/out"
    exec 4> >(true)
    sleep 1
    env PATH="$work/bin:$PATH" DOCKER_LOG="$work/docker.log" UP_LOG="$work/up.log" "$@" \
      bash "$work/stack/deploy.sh" app:new api:new backup:new >&4 2>&4 || status=$?
    exec 4>&-
  else
    env PATH="$work/bin:$PATH" DOCKER_LOG="$work/docker.log" UP_LOG="$work/up.log" "$@" \
      bash "$work/stack/deploy.sh" app:new api:new backup:new > "$work/out" 2>&1 || status=$?
  fi
}
env_is() { [ "$(cat "$work/stack/.env")" = "$1" ]; }
last_up_is_old() { [ "$(awk '/^--$/ { last = block; block = ""; next } { block = block $0 "\n" } END { printf "%s", last }' "$work/up.log")" = "$1" ]; }
never_up() { [ ! -s "$work/up.log" ]; }

run "a good deploy" "$old"
ok "succeeds" [ "$status" = 0 ]
ok "pins the new tags" env_is 'FOLIOLUM_APP_IMAGE=app:new
FOLIOLUM_API_IMAGE=api:new
FOLIOLUM_BACKUP_IMAGE=backup:new
SECRET=kept'

for service in foliolum-app foliolum-backup; do
  run "a failed pull of $service" "$old" FAIL_PULL="$service"
  ok "fails" [ "$status" != 0 ]
  ok "leaves .env as it was" env_is "$old"
  ok "starts nothing" never_up
done

run "a failed start" "$old" FAIL_UP=1
ok "fails" [ "$status" != 0 ]
ok "leaves .env as it was" env_is "$old"
ok "starts the previous images again" last_up_is_old "$old"

run "an unhealthy api" "$old" UNHEALTHY=foliolum-api
ok "fails" [ "$status" != 0 ]
ok "leaves .env as it was" env_is "$old"
ok "starts the previous images again" last_up_is_old "$old"

run "a failed smoke" "$old" SMOKE_EXIT=1
ok "fails" [ "$status" != 0 ]
ok "leaves .env as it was" env_is "$old"
ok "starts the previous images again" last_up_is_old "$old"

with_backup="$old
COMPOSE_PROFILES=backup"
run "an unhealthy backup, profile on" "$with_backup" UNHEALTHY=foliolum-backup
ok "fails" [ "$status" != 0 ]
ok "puts every tag back, the backup's too" env_is "$with_backup"
ok "starts the previous images again" last_up_is_old "$with_backup"

run "an unhealthy backup, profile off" "$old" UNHEALTHY=foliolum-backup
ok "is not waited for" [ "$status" = 0 ]

run "a first deploy that fails" 'SECRET=kept' FAIL_UP=1
ok "fails" [ "$status" != 0 ]
ok "leaves .env as it was" env_is 'SECRET=kept'

closed=1 run "a good deploy, session gone" "$old"
ok "keeps the new tags" env_is 'FOLIOLUM_APP_IMAGE=app:new
FOLIOLUM_API_IMAGE=api:new
FOLIOLUM_BACKUP_IMAGE=backup:new
SECRET=kept'

closed=1 run "a failed smoke, session gone" "$old" SMOKE_EXIT=1
ok "fails" [ "$status" != 0 ]
ok "leaves .env as it was" env_is "$old"
ok "still starts the previous images again" last_up_is_old "$old"

echo "deploy.sh: $checks checks passed"
