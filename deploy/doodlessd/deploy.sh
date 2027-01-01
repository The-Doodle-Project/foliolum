#!/usr/bin/env bash
# Run by CI through the deploy gate (`edge-ssh run foliolum-app-stack deploy.sh <app ref> <api ref>`).
# By hand, from this directory:
#   deploy.sh <app ref> <api ref> [<backup ref>]
#     for example doodlemanage.tail890bc.ts.net:5004/fleet/foliolum-app:sha-<commit>-r<run>-1
#             and doodlemanage.tail890bc.ts.net:5004/fleet/foliolum-api:sha-<commit>-r<run>-1
#
# The database's settings come from wire-backend.sh, once; this script only moves the image tags.
# If the new images cannot be pulled or started, or fail their health checks or the smoke, .env goes
# back as it was and the previous images are started again. The compose file synced beside this
# script is not rolled back. The database
# is never rolled back or recreated here: its schema only ever grows (the api's migrations).
set -euo pipefail
# .env holds secrets, so its copies are private too. A closed ssh session must not stop a rollback.
umask 077
trap '' PIPE
cd "$(dirname "$(readlink -f "$0")")"

app="${1:?usage: deploy.sh <registry/foliolum-app:sha-...> <registry/foliolum-api:sha-...>}"
api="${2:?usage: deploy.sh <registry/foliolum-app:sha-...> <registry/foliolum-api:sha-...>}"
# The backup image only changes its tag; it runs once backup.env and COMPOSE_PROFILES=backup are set.
backup="${3:-}"

setvar() {
  if grep -q "^$1=" .env 2>/dev/null; then
    # Written beside it and renamed, so a reader never sees half a file; cp -p first keeps the mode.
    cp -p .env .env.next
    sed "s|^$1=.*|$1=$2|" .env > .env.next
    mv -f .env.next .env
  else
    echo "$1=$2" >> .env
  fi
}

# The backup runs only where .env turns its profile on; there it has to be healthy too.
services() {
  echo foliolum-db foliolum-api foliolum-app
  if grep -q '^COMPOSE_PROFILES=.*backup' .env; then echo foliolum-backup; fi
}

healthy() {
  local c
  for _ in $(seq 1 90); do
    local all=1
    for c in $(services); do
      [ "$(docker inspect -f '{{.State.Health.Status}}' "$c" 2>/dev/null)" = healthy ] || all=0
    done
    [ "$all" = 1 ] && return 0
    sleep 2
  done
  return 1
}

# Held to the end, rollback included, so a second deploy never reads tags that are about to go back.
exec 9>.deploy.lock
flock -w 600 9 || { echo "another deploy held .deploy.lock for 10 minutes" >&2; exit 1; }

touch .env
cp -p .env .env.previous
previous_app="$(sed -n 's/^FOLIOLUM_APP_IMAGE=//p' .env)"
previous_api="$(sed -n 's/^FOLIOLUM_API_IMAGE=//p' .env)"

restore_env() { cp -p .env.previous .env.next && mv -f .env.next .env; }

rollback() { # why
  # To the end whatever fails on the way: a closed ssh session makes every echo below fail.
  set +e
  # First, so nothing that fails below can leave .env on the new tags.
  restore_env
  echo "foliolum failed with $app and $api: $1" >&2 || true
  docker compose ps >&2 || true
  docker compose logs --tail=60 foliolum-app foliolum-api >&2 || true
  if [ -n "$previous_app" ] && [ -n "$previous_api" ]; then
    echo "rolling back to $previous_app and $previous_api" >&2
    if ! docker compose up -d; then
      echo "the previous images did not start either" >&2
    elif ! healthy; then
      echo "the previous images are not healthy either" >&2
    fi
  fi
  exit 1
}

# Nothing is running the new tags until `up`, so a failed pull only has .env to put back.
pull() {
  docker compose pull foliolum-app foliolum-api foliolum-db || return 1
  if [ -n "$backup" ]; then docker compose --profile backup pull foliolum-backup || return 1; fi
}

setvar FOLIOLUM_APP_IMAGE "$app"
setvar FOLIOLUM_API_IMAGE "$api"
if [ -n "$backup" ]; then setvar FOLIOLUM_BACKUP_IMAGE "$backup"; fi
if ! pull; then
  restore_env
  echo "could not pull $app, $api${backup:+ or $backup}; .env is unchanged" >&2
  exit 1
fi
docker compose up -d || rollback "the containers did not start"
healthy || rollback "a container is not healthy"
# Judged by its exit status alone: written to the session, a closed one would fail a good smoke.
if ! ./smoke.sh foliolum-app with-api > .smoke.log 2>&1; then
  cat .smoke.log >&2 || true
  rollback "the smoke checks failed"
fi
cat .smoke.log || true
echo "foliolum is healthy and serves $app with $api" || true
