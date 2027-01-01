# foliolum-api

Foliolum's backend, served same-origin at `https://app.foliolum.app/api/` (the editor image's nginx
passes `/api/` to it). It does four things:

- **Who is calling.** Claviger ID tokens (`Authorization: Bearer …`, OIDC client `foliolum-app`),
  checked against Claviger's JWKS, issuer and audience (`src/auth.rs`). Claviger says who someone is;
  which parish they're in is ours. Emails aren't verified yet, so nothing is granted by email:
  people join a parish only through an invite link.
- **Parishes.** Whoever starts one is its admin; admins make invite links (14 days, 25 uses, only the
  sha256 is stored); anyone signed in can join with one, as a member.
- **Limits.** Each account may keep 200 MB of saved templates; two template requests are worked on at
  once (the rest wait, then get 503). The editor image's nginx limits each visitor's `/api/` calls.
- **Shared templates.** Members save `.designcraft` documents to their parish and open each other's.
  Saving under a name that exists replaces it; whoever saved it last or an admin can delete it.
- **Proofreading.** A story's text goes to the fleet's AI relay with a key only this service holds,
  under a per-person hourly limit and a size cap (`src/proofread.rs`). Each person has one check running
  at a time, and the last of the two slots goes only to someone with at most 10 checks this hour. The model names each fix by
  the words it changes; offsets are worked out here against the text that was sent. The text is
  never logged and never stored. When the relay is busy or asleep it answers 503 and the editor
  says so.

| Method | Path | Who |
|---|---|---|
| GET | `/api/health` | anyone (liveness) |
| GET | `/api/ready` | anyone (migrations applied and database reachable; the deploy waits for this) |
| GET | `/api/me` | signed in: name, email, parishes, whether proofreading is on |
| POST | `/api/parishes` `{name}` | signed in (up to 5 started each) |
| POST | `/api/parishes/{id}/invites` | the parish's admins → `{token, expires, uses}` |
| GET | `/api/parishes/{id}/invites` → `{invites: [{id, expires, uses_left}]}` | admins |
| DELETE | `/api/parishes/{id}/invites/{id}` (revoke) | admins |
| GET | `/api/parishes/{id}/members` → `{members: [{sub, name, role}]}` | admins |
| DELETE | `/api/parishes/{id}/members/{sub}` (not an admin; also ends the parish's invite links) | admins |
| POST | `/api/invites/preview` `{token}` → `{name}`, without joining | signed in |
| DELETE | `/api/parishes/{id}/membership` | a member, to leave |
| POST | `/api/invites/accept` `{token}` | signed in |
| GET, POST | `/api/parishes/{id}/templates` (`{name, document}`, base64, ≤ 8 MB) | members |
| GET, DELETE | `/api/templates/{id}` | members (delete: who saved it last, or an admin) |
| POST | `/api/proofread` `{text}` (≤ 6000 characters) → 202 `{job}`: the check runs in the background | signed in |
| GET | `/api/proofread/{job}` → `{status: "running"}`, `{status: "done", suggestions}` or `{status: "failed", error}`; gone once collected, 404 if unknown | signed in, the job's owner |

Storage is Postgres (`src/pg.rs`, `migrations/`), as the least-privilege `foliolum_app` role; the
schema's owner `foliolum_owner` runs the migrations at start. Both roles come from
`deploy/doodlessd/db-init/01-roles.sh`. Configuration is environment only (`src/main.rs`).

## What it reports

With `OTEL_EXPORTER_OTLP_ENDPOINT` set (nothing is sent without it), traces, logs and, every 60 seconds,
one measure of our own (`src/measures.rs`):

- `foliolum.saves`, a counter with `result` = `ok` or `error`: shared templates saved, and saves lost to a
  fault on our side (a 5xx). Saves we turn down (4xx) are not counted.

People's documents stay on their own computers, so the backend has no count of open documents or live-edit
connections and reports neither. The backup container (`deploy/backup`) sends `backup.last_success.timestamp`
as service `foliolum-backup` after each good backup.

## Tests

`cargo test` here runs the store-independent tests and the whole HTTP API on an in-memory store,
with ID tokens signed by a key made at test time. `tests/pg.rs` runs the same store against a real
Postgres made by the stack's roles script. Without one it skips; when `CI` is set it fails instead, unless
`FOLIOLUM_TEST_NO_DB=1` says there is no database:

```sh
cid=$(docker create -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD=pw -e POSTGRES_DB=foliolum \
  -e FOLIOLUM_DB=foliolum -e FOLIOLUM_OWNER_ROLE=foliolum_owner -e FOLIOLUM_OWNER_PASSWORD=ownerpw \
  -e FOLIOLUM_APP_ROLE=foliolum_app -e FOLIOLUM_APP_PASSWORD=apppw -e POSTGRES_USER=postgres postgres:17-alpine)
docker cp ../../deploy/doodlessd/db-init/01-roles.sh "$cid":/docker-entrypoint-initdb.d/ && docker start "$cid"
FOLIOLUM_TEST_OWNER_URL=postgres://foliolum_owner:ownerpw@127.0.0.1:55432/foliolum \
FOLIOLUM_TEST_APP_URL=postgres://foliolum_app:apppw@127.0.0.1:55432/foliolum cargo test --test pg
```

CI uses a Postgres service instead, and the test makes the two roles itself when `FOLIOLUM_TEST_ADMIN_URL` (a
superuser) is set, so there is no `psql` and no init script.

Its own workspace, so the image builds from this folder alone: `docker build -t foliolum-api .`
