# CLAUDE.md

Foliolum: a Publisher-familiar page layout app in the browser, for parishes, schools, nonprofits and
small groups, built on the open-source DesignCraft engine. Its marketing and guide sites live in the
private repo `doodlemania2/foliolum-site`.

**Where it lives (TDP-661, Derek 2026-12-04):** Forgejo,
`https://git.cluster.thedoodleproject.net/doodlemania2/foliolum` (LAN and tailnet only; `fj` instead of
`gh`, see K3s `scripts/forgejo-client/README.md`). Issues, PRs and CI are there. GitHub
(`github.com/The-Doodle-Project/foliolum`) is a **public, read-only mirror** that Forgejo pushes to: Actions
and issues are off there. Never push to GitHub or open anything there. The code is still public and
open source, so everything committed here is published.

## Rules

- **Trunk is `main`.** One work stream gets one branch and one PR. Commit locally in small steps and push
  once, when the work is done.
- **CI runs on Forgejo's runners** (K3s registers them): `runs-on: ${{ vars.RUNNER_LINUX || 'tdp-linux' }}`
  for builds and tests. Never target a `--docker` runner from this repo.
- **CI on a branch:** `fj run dispatch foliolum ci.yml <branch>`. On `main`, `deploy.yml` calls `ci.yml` on every
  push and deploys only if it passes (Forgejo has no `workflow_run`).
- **Secrets never go in git.** They live in Forgejo Actions secrets or OpenBao; reference them by name.
  Forgejo refuses names starting `FORGEJO_`, `GITEA_` or `GITHUB_` (the registry login is
  `FLEET_REGISTRY_*`).
- **No "Claude Code"** text, footer or session link in any PR, issue or comment.
- **Maintain `presence/features.json`** (fleet presence standard; schema in the public repo
  `doodlemania2/fleet-presence-dispatch`, `schemas/features.schema.json`). Add a feature as `building`
  when work starts, list the files it lives in under `sources`, and flip it to `ready` only when it works
  on `main`. Only `ready` features appear on the marketing site. `.github/workflows/presence.yml` tells
  foliolum-site to rebuild on every push to `main`.
- **License: MIT OR Apache-2.0** (Derek, 2026-11-16; `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`). Third-party
  code keeps its own license and gets a NOTICE entry.
- **DesignCraft is pinned, not copied** (the documenso model; `docs/architecture.md`): `fork/pins.env` plus
  `fork/patches/`, and our code in our own crates. Adopting a newer upstream goes through the `fork-sync` skill
  and is Derek's call each time. No upstream PRs or comments on `storytold/designcraft` for now.
- **Never ship ArtCraft marks.** DesignCraft's brand assets are trademarks; credit only in plain text.
- **Quality gates (fleet standard, TDP-798; tdp-agent-skills `standards/quality.md`).** CI's `ci-ok` needs them
  all:
  - Coverage floors per crate in `coverage/floors.json` only rise. `cargo xtask coverage --update` ratchets them and
    rides the next real change. Lowering one needs Derek's yes.
  - Changed lines need 85% coverage.
  - Size caps (file 500, function 80, complexity 10): `size-grandfather.txt` only shrinks, so split new code instead.
  - Scans: cargo-deny (`deny.toml`), OSV (`osv-scanner.toml`), gitleaks, `scripts/pii-scan.py`, Semgrep, shellcheck
    and hadolint. An ignore needs a reason and a review date.
  - Mutation (cargo-mutants, `mutation/tiers.toml`): CI only, never on m4 (`cargo xtask mutants` refuses without `CI`). ci.yml's `mutation` job (in `ci-ok`) tests the changed lines of the tiers a push touches, sampling past ~110 mutants. `mutation.yml` runs tiers 1-2 in full on Saturday at 05:17 UTC; tiers 3-5 run in full one dispatched shard at a time (`tier` and `shard` inputs). A tier's floor is report-only until its first full run measures it; new source files go in a tier or `[[pending]]` (`cargo xtask mutants --check`).
  - Every new feature gets `/security-review` before its PR, recorded under `## Security scan` in the PR body.
- **Shared m4 Mac:** every build runs at `nice -n 15` with `CARGO_BUILD_JOBS=4`, one at a time.

## Worktrees

Follow `/Volumes/Data/repos/CLAUDE.md`: `/Volumes/Data/repos/_tools/wt new foliolum <issue#>-<slug>`, and
`wt done foliolum <issue#>-<slug>` once the branch has landed on `main`. Leave the primary checkout on
`main` and clean. No `git stash`.
