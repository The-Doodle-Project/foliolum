"""SigNoz alert rules for Foliolum, as code. Applied by name by apply_alert_rules.py.

They read the log lines the backup container ships over OTLP (deploy/backup/backup.sh):
``service.name = foliolum-backup``, an ERROR line "foliolum backup FAILED" when a run fails, and an
INFO line "foliolum backup ok" when a run succeeds (on Sundays also "foliolum backup cleanup ok", once
old copies are removed). No other service reports that name, so no
environment filter is needed.

Contract details learned in the sibling repos:

* Every query returns a ``ts`` column and a ``value`` column. Without ``ts`` the evaluator logs
  ``query result is nil`` while the same query returns rows through the query API.
* ``value`` must be a signed integer or a float. ``if(...)`` is UInt8, which the evaluator skips,
  so it is wrapped in toInt32().
* Threshold ``op: '1'`` is Above and cannot be inverted, so "no success" is a 0/1 flag that is
  above 0 when the success line is missing, aggregated with no GROUP BY so that zero matching rows
  still yield one row.
* The log table keeps its timestamp as raw nanoseconds.
"""

TS = "fromUnixTimestamp64Nano({{.start_timestamp_nano}}) AS ts"
LOG_WINDOW = "timestamp >= {{.start_timestamp_nano}} AND timestamp <= {{.end_timestamp_nano}}"
BACKUP_LOGS = f"""FROM signoz_logs.distributed_logs_v2
WHERE {LOG_WINDOW}
  AND resources_string['service.name'] = 'foliolum-backup'"""

TRACE_WINDOW = (
    "timestamp >= fromUnixTimestamp64Nano({{.start_timestamp_nano}}) "
    "AND timestamp <= fromUnixTimestamp64Nano({{.end_timestamp_nano}})"
)
#: One row per inbound API request (foliolum-api's request spans, src/main.rs). The probes are
#: left out so they cannot dilute a ratio or a percentile. signoz_traces keeps ``timestamp`` as
#: DateTime64(9), unlike the log table above.
REQUESTS = f"""FROM signoz_traces.distributed_signoz_index_v3
WHERE {TRACE_WINDOW}
  AND resources_string['service.name'] = 'foliolum-api'
  AND resources_string['deployment.environment'] = 'production'
  AND kind_string = 'Server'
  AND attributes_string['http.route'] NOT IN ('/api/health', '/api/ready')"""
FAILED = "attributes_number['http.response.status_code'] >= 500"
#: Below this many requests in the window a ratio or percentile is not trusted.
MIN_REQUESTS = 20
API_RUNBOOK = (
    "ssh doodlessd 'docker logs --since 20m foliolum-api; docker ps --filter name=foliolum'"
)

RUNBOOK = (
    "ssh doodlessd 'docker ps --filter name=foliolum-backup; docker logs --tail 80 foliolum-backup'"
)

RULES = [
    {
        "name": "Foliolum - Backup failed",
        "severity": "warning",
        "alert_type": "LOGS_BASED_ALERT",
        "target": 0,
        "eval_window": "30m0s",
        "frequency": "5m0s",
        "intent": "the Foliolum database backup logged an ERROR",
        "description": (
            "The daily Foliolum backup (pg_dump into restic) failed. Accounts, parishes and shared "
            f"templates live only in that database, so treat it as real. Runbook: {RUNBOOK}. Usual "
            "causes: the bucket credentials in backup.env, foliolum-db down, or a locked restic "
            "repository (restic unlock). Re-run by hand: ssh doodlessd 'docker exec foliolum-backup "
            "/usr/local/bin/backup.sh'."
        ),
        "query": f"""SELECT {TS}, toInt32(count()) AS value
{BACKUP_LOGS}
  AND severity_text = 'ERROR'""",
    },
    {
        "name": "Foliolum - Backup silent",
        "severity": "warning",
        "alert_type": "LOGS_BASED_ALERT",
        "target": 0,
        "eval_window": "26h0m0s",
        "frequency": "15m0s",
        "intent": "no 'foliolum backup ok' in 26 hours",
        "description": (
            "The backup has not reported success in over a day: the container is not running, the "
            "stack failed over without it, or it cannot reach the log relay. Runbook: "
            f"{RUNBOOK}. It runs daily at BACKUP_AT (08:45 UTC) and needs OTEL_AUTH_HEADER in "
            "backup.env. Check the newest snapshot with restic snapshots --tag foliolum."
        ),
        "query": f"""SELECT {TS}, toInt32(if(count() = 0, 1, 0)) AS value
{BACKUP_LOGS}
  AND body = 'foliolum backup ok'""",
    },
    {
        "name": "Foliolum - Backup clean-up stalled",
        "severity": "warning",
        "alert_type": "LOGS_BASED_ALERT",
        "target": 0,
        "eval_window": "240h0m0s",
        "frequency": "1h0m0s",
        "intent": "no 'foliolum backup cleanup ok' in 10 days",
        "description": (
            "Old backups have not been removed for over ten days. The clean-up runs on Sundays, after "
            "the backup; if it keeps failing, deleted data outlives the 90 days we allow. Runbook: "
            f"{RUNBOOK}. Usual cause: a locked restic repository (restic unlock)."
        ),
        "query": f"""SELECT {TS}, toInt32(if(count() = 0, 1, 0)) AS value
{BACKUP_LOGS}
  AND body = 'foliolum backup cleanup ok'""",
    },
    {
        "name": "Foliolum - API server errors",
        "severity": "warning",
        "alert_type": "TRACES_BASED_ALERT",
        "target": 2,
        "eval_window": "10m0s",
        "frequency": "5m0s",
        "intent": "at least 3 API requests answered 5xx in 10 minutes",
        "description": (
            f"foliolum-api answered 5xx three or more times in ten minutes. Runbook: {API_RUNBOOK}. "
            "In SigNoz Traces filter service.name=foliolum-api and http.response.status_code>=500 to "
            "see the route. A burst right after a deploy usually means a bad migration or image: check "
            "the deploy run. Otherwise suspect foliolum-db or the AI relay."
        ),
        "query": f"""SELECT {TS}, toInt64(countIf({FAILED})) AS value
{REQUESTS}
GROUP BY ts""",
    },
    {
        "name": "Foliolum - API mostly failing",
        "severity": "critical",
        "alert_type": "TRACES_BASED_ALERT",
        "target": 0.25,
        "eval_window": "10m0s",
        "frequency": "5m0s",
        "intent": f"over 25% of API requests failed with 5xx (at least {MIN_REQUESTS} requests)",
        "description": (
            "More than a quarter of foliolum-api requests failed in ten minutes, with enough traffic "
            f"that it is not a fluke: sign-in, parishes and shared templates are down. Runbook: {API_RUNBOOK}. "
            "Roll back by setting FOLIOLUM_API_IMAGE in the stack's .env to the previous sha tag and "
            "docker compose up -d foliolum-api."
        ),
        "query": f"""SELECT {TS}, toFloat64(countIf({FAILED}) / count()) AS value
{REQUESTS}
GROUP BY ts
HAVING count() >= {MIN_REQUESTS}""",
    },
    {
        "name": "Foliolum - API slow",
        "severity": "warning",
        "alert_type": "TRACES_BASED_ALERT",
        "target": 2,
        "eval_window": "15m0s",
        "frequency": "5m0s",
        "intent": f"p95 API latency above 2 seconds (at least {MIN_REQUESTS} requests)",
        "description": (
            "The 95th-percentile foliolum-api request took over two seconds across fifteen minutes. "
            f"Runbook: {API_RUNBOOK}; docker stats --no-stream foliolum-db foliolum-api. Proofreading "
            "calls the AI relay, so a slow relay shows up here too."
        ),
        "query": f"""SELECT {TS}, toFloat64(quantile(0.95)(duration_nano) / 1000000000) AS value
{REQUESTS}
  AND attributes_string['http.route'] NOT LIKE '/api/proofread%'
GROUP BY ts
HAVING count() >= {MIN_REQUESTS}""",
    },
]
