# SigNoz alert rules

Foliolum's alert rules, kept as code. `alert_rules.py` defines them; `apply_alert_rules.py` writes
them to SigNoz by name (report-only unless `--apply`) and never touches a rule it does not define.
Each rule carries `labels.source = foliolum` and `labels.managed_by = scripts/signoz/apply_alert_rules.py`.

| Rule | Fires when | Window |
| --- | --- | --- |
| Foliolum - Backup failed | the backup container logs an ERROR (`foliolum backup FAILED`) | 30 min, checked every 5 |
| Foliolum - Backup silent | no `foliolum backup ok` line in 26 hours | 26 h, checked every 15 min |
| Foliolum - Backup clean-up stalled | no `foliolum backup cleanup ok` line in 10 days | 10 days, checked hourly |
| Foliolum - API server errors | 3 or more API requests answered 5xx | 10 min, checked every 5 |
| Foliolum - API mostly failing | over 25% of API requests answered 5xx (at least 20 requests) | 10 min, checked every 5 |
| Foliolum - API slow | p95 API latency over 2 s, proofreading excluded (at least 20 requests) | 15 min, checked every 5 |

The API rules read the request spans foliolum-api ships over OTLP (`service.name = foliolum-api`,
`deployment.environment = production`, attributes `http.route` and `http.response.status_code`).
`/api/health` and `/api/ready` are left out.

The backup runs once a day (`BACKUP_AT`, 08:45 UTC), so 26 hours allows for one late run before
the silent rule speaks. Old backups are removed weekly, so the clean-up rule allows one missed Sunday plus a few days. Apply
it after the first clean-up has logged its line, or it fires at once. All page the notification channel `ntfy-foliolum` (ntfy topic `foliolum`).
The channel, the query address and the API key belong to the fleet coordinator; the script stops
if the channel is missing.

```sh
SIGNOZ_URL=... SIGNOZ_API_KEY=... python3 scripts/signoz/apply_alert_rules.py --check   # queries, would-fire
SIGNOZ_URL=... SIGNOZ_API_KEY=... python3 scripts/signoz/apply_alert_rules.py --apply   # write
```

Run `--check` before `--apply`: SigNoz accepts a rule with broken SQL and then never fires it.
