# Deploying app.foliolum.app

`.github/workflows/deploy.yml` runs on every push to `main`: it calls CI (`ci.yml`) first and deploys
only if CI passes. By hand: `fj run dispatch foliolum deploy.yml main`. It never runs for a pull request.
A failed run sends a notice to ntfy.

| Step | Where | What |
|---|---|---|
| web | `tdp-linux-foliolum` | `trunk build` with the size-tuned `web` profile, then `image/prepare.sh dist/web build/image` |
| image | `tdp-build-foliolum` | builds and pushes `foliolum-app`, `foliolum-api` and `foliolum-backup`, each tagged `sha-<commit>-r<run>-<attempt>`; `smoke-image.sh` and `e2e-image.sh` (the editor in Chromium, under the real policy) on the app image, `smoke-api-image.sh` on the backend; an SBOM for each |
| deploy | `edge-deploy-foliolum-app` | `edge-ssh sync foliolum-app-stack` with `doodlessd/`, then `deploy.sh <app> <api> <backup>` on the host, then `check-live.sh`: the public address must serve this run's commit |

## The pieces

- **image/**: unprivileged nginx serving the web build, with gzip copies beside the large files, and
  passing `/api/` to the backend. `prepare.sh` writes the Content-Security-Policy (`image/prepare.sh`
  lists what it allows; inline code only by its sha256) and the `X-Foliolum-Commit` header.
- **The backend** (`services/foliolum-api`, [README](../services/foliolum-api/README.md)): sign-in,
  parishes, shared templates and proofreading. It applies its own database migrations at start, and
  `/api/ready` answers 200 only once they are applied and the database is reachable.
- **The database**: Postgres 17 in the same stack, on an internal network, with a standby on the second
  edge host. `db-init/01-roles.sh` makes the owner and app roles on the first start of an empty volume.
- **doodlessd/**: the stack in `/home/derek/foliolum-app-stack`, on `127.0.0.1:18117`, reached only
  through a Cloudflare tunnel. `wire-backend.sh` writes the database and relay settings into `.env`
  once. Secrets are only in `.env` and `backup.env` on the host.
- **smoke.sh** checks a running stack: health, headers, the wasm's type, caching and gzip, that the CSP
  holds the hash of the loader the page carries, and that the backend is ready and refuses a signed-out
  caller.

## Backup

`foliolum-backup` (`backup/`) runs daily at `BACKUP_AT` (UTC, default 08:45): `pg_dump` in custom format
straight into an encrypted [restic](https://restic.net) repository in object storage, then reads the
stored dump back through `pg_restore`. Sundays it keeps 14 daily and 4 weekly snapshots and prunes the
rest. Alert rules are in `scripts/signoz/`.

It runs once `backup.env` exists and `.env` has `COMPOSE_PROFILES=backup`. For the first backup to a new,
empty repository add `RESTIC_INIT=1` to `backup.env` and take it out after; without it, a repository that
cannot be read fails the run.

A backup now: `docker compose exec foliolum-backup backup.sh`.

## Restore

On the host, in `/home/derek/foliolum-app-stack`. This replaces the database's tables with the snapshot's,
so everything saved since then is lost. The dump holds people's data: delete it afterwards.

```sh
umask 077
docker compose exec foliolum-backup backup.sh   # keep what is there now, if the database still reads
restic() { docker compose exec -T -e RESTIC_CACHE_DIR=/tmp/restic-cache foliolum-backup restic "$@"; }
restic snapshots --tag foliolum                  # pick an ID, or use `latest`
restic dump --tag foliolum --host foliolum latest foliolum.dump > foliolum.dump
docker compose stop foliolum-api
docker compose exec -T foliolum-db pg_restore -U postgres -d foliolum --clean --if-exists --no-owner \
  --role=foliolum_owner --single-transaction --exit-on-error < foliolum.dump
docker compose start foliolum-api               # applies any migration newer than the snapshot
rm foliolum.dump
```

`postgres`, `foliolum` and `foliolum_owner` are `POSTGRES_USER`, `FOLIOLUM_DB` and `FOLIOLUM_OWNER_ROLE`
in `.env`. The restore is one transaction: if it fails, nothing changes. If you take a backup first and
want an older state, restore by ID, not `latest`.

On a new host or an empty volume, run `wire-backend.sh`, start only the database
(`docker compose up -d foliolum-db`, which makes the roles), restore as above, then run `deploy.sh`.

## Rollback

`deploy.sh` puts the previous `.env` and images back by itself if a pull, the start, a health check or the
smoke fails. It does not roll back the database (migrations only add) or the compose file and scripts
the workflow synced.

To go back by hand after a deploy that passed, `.env.previous` holds the tags from before it:

```sh
grep _IMAGE= .env.previous
./deploy.sh <app ref> <api ref> <backup ref>
```

To undo a change to the stack files as well, revert the commit on `main` and let the workflow deploy.

## Locally

`deploy/image/prepare.sh dist/web /tmp/ctx && docker build -t foliolum-app /tmp/ctx`, then
`deploy/smoke-image.sh foliolum-app` and `deploy/e2e-image.sh foliolum-app`. The scripts' own tests need no
docker: `bash deploy/deploy-test.sh`, `bash deploy/check-live-test.sh`, `sh deploy/backup/test.sh`.

Not checked automatically: opening and exporting a `.pub` under the release policy, and a restore.
