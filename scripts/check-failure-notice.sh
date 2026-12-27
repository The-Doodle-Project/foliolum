#!/usr/bin/env bash
# The workflows that run unattended must page on failure: each needs a `notify-failure` job with
# `if: failure()` that waits on every other job, so no job can fail unseen.
#
#   scripts/check-failure-notice.sh [workflow ...]   (default: deploy.yml and mutation.yml)
set -euo pipefail
cd "$(dirname "$0")/.."
(($#)) || set -- .github/workflows/deploy.yml .github/workflows/mutation.yml

bad=0
for wf in "$@"; do
  awk -v wf="$wf" '
    /^jobs:/ { injobs = 1; next }
    injobs && /^[^ #]/ { injobs = 0 }
    injobs && /^  [A-Za-z0-9_-]+:/ { job = $1; sub(/:$/, "", job); if (job != "notify-failure") others[job] = 1; else seen = 1; next }
    injobs && job == "notify-failure" && /^    needs:/ { needs = $0; gsub(/^    needs: *\[|\].*$|,/, " ", needs) }
    injobs && job == "notify-failure" && /^    if: failure\(\)$/ { onfail = 1 }
    injobs && job == "notify-failure" && /secrets\.NTFY_URL/ { url = 1 }
    END {
      if (!seen) { print wf ": no notify-failure job"; exit 1 }
      if (!onfail) { print wf ": notify-failure does not run `if: failure()`"; bad = 1 }
      if (!url) { print wf ": notify-failure does not use secrets.NTFY_URL"; bad = 1 }
      split(needs, list, " "); for (i in list) named[list[i]] = 1
      n = 0
      for (j in others) { n++; if (!(j in named)) { print wf ": notify-failure does not wait on " j; bad = 1 } }
      if (!n) { print wf ": no other jobs found"; bad = 1 }
      exit bad
    }
  ' "$wf" || bad=1
done
[ "$bad" = 0 ] && echo "failure notices: ok"
exit "$bad"
