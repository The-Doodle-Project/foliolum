//! `cargo xtask mutants`: mutation testing with cargo-mutants, CI only (quality standard section 3 and 8:
//! never on the shared Mac). The tiers are in `mutation/tiers.toml` (`mutation_tiers.rs`).
//!
//!   cargo xtask mutants --tier N [--shard K/M]   one tier (or one shard of it): the weekly run
//!   cargo xtask mutants --all                    every tier, unsharded
//!   cargo xtask mutants --changed [--base REF]   pull requests: only tiers whose mutated files changed,
//!                                                only the changed lines (`--in-diff`)
//!   cargo xtask mutants --check                  every source file is in a tier or pending (cheap, safe anywhere)
//!   --dry-run                                    print what would run and run nothing (safe anywhere)
//!   --allow-local                                override the CI-only guard (explicit, never on m4)
//!
//! A run states how many mutants were in scope, tested, caught, missed, timed out and unviable, and a run
//! that tested none although some were in scope fails: a green that could not have been red is a failure.
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::Value;

use crate::changed_lines::require_ref;
use crate::coverage::DEFAULT_BASE;
use crate::mutation_tiers::{self as tiers, Config, Tier};
use crate::quality::{finish, git_checked, require_cargo_tool};
use crate::root;

/// Hard cap per mutant test run, in seconds: a mutant that hangs a test is then a timeout (counted as
/// caught) instead of eating the whole 3 hour job.
const MUTANT_TEST_TIMEOUT_SECS: &str = "180";
/// One cargo-mutants job. CI points CARGO_TARGET_DIR at the shared cache volume so each mutant is an
/// incremental rebuild of one crate, not a cold DesignCraft build. Parallel jobs would share that one
/// target directory and could run tests against a binary another job just rebuilt. Cargo still uses the
/// runner's 3 CPUs for each build.
const JOBS: &str = "1";
/// The most mutants one changed-line job tests, shared across the tiers it selected: about 60 s each
/// (measured, run 29) plus setup keeps the job inside the 3 hour cap, so a large diff never blocks a
/// deploy. Past it, the run tests an even sample (`--shard 0/k`) and says so.
const CHANGED_BUDGET: u64 = 110;
const INSTALL: &str = "cargo install --locked --version <pinned in .github/actions/rust-toolchain> cargo-mutants";
pub const USAGE: &str = "usage: cargo xtask mutants (--tier N [--shard K/M] | --all | --changed [--base REF] | --check) [--dry-run] [--allow-local]";

/// The refusal to run anywhere but CI. `ci` is the `CI` environment variable. Pure, so it is tested.
pub fn require_ci(ci: Option<&str>, allow_local: bool) -> Result<(), String> {
    let in_ci = ci.is_some_and(|v| !v.is_empty() && v != "false" && v != "0");
    if in_ci || allow_local {
        return Ok(());
    }
    Err("mutation testing runs in CI only (CI is not set): this Mac is shared and a run takes hours. Use --dry-run to see what would run, \
         or pass --allow-local if you really mean it (never on m4)"
        .into())
}

fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR").filter(|v| !v.is_empty()) {
        Some(v) => root().join(v),
        None => root().join("target"),
    }
}

/// Arguments every cargo-mutants call for a tier shares: config, packages, test packages, the files.
fn common_args(tier: &Tier, files: &[String]) -> Vec<String> {
    let config = root().join("mutants.toml").to_string_lossy().into_owned();
    let mut a: Vec<String> = ["mutants", "--config", config.as_str(), "--test-workspace=false"].map(String::from).to_vec();
    for p in &tier.packages {
        a.extend(["--package".to_string(), p.clone()]);
    }
    for p in &tier.test_packages {
        a.extend(["--test-package".to_string(), p.clone()]);
    }
    for f in files {
        a.extend(["--file".to_string(), tiers::in_workspace(&tier.workspace, f)]);
    }
    a
}

/// The weekly arguments for a tier (or one shard of it): the whole tier, minus files a higher tier owns.
pub fn weekly_args(all: &[Tier], tier: &Tier, shard: Option<(u32, u32)>, out_dir: &str) -> Vec<String> {
    let mut a = common_args(tier, &tier.mutate);
    for g in tiers::higher_globs(all, tier) {
        a.extend(["--exclude".to_string(), tiers::in_workspace(&tier.workspace, &g)]);
    }
    a.extend(["--jobs", JOBS, "--timeout", MUTANT_TEST_TIMEOUT_SECS, "--output", out_dir].map(String::from));
    if let Some((k, n)) = shard {
        // Our shards count from 1 (the workflow's "2/10"); cargo-mutants counts from 0 and wants k < n.
        a.extend(["--shard".to_string(), format!("{}/{n}", k - 1)]);
    }
    a
}

/// The changed-line arguments: exactly the selected files, only the mutants on lines `diff` touches.
/// `list` swaps the run for `--list --json` (no build, no tests) to count what is in scope.
pub fn changed_args(tier: &Tier, files: &[String], diff: &str, out_dir: &str, list: bool) -> Vec<String> {
    let mut a = common_args(tier, files);
    a.extend(["--in-diff", diff].map(String::from));
    if list {
        a.extend(["--list", "--json"].map(String::from));
    } else {
        a.extend(["--jobs", JOBS, "--timeout", MUTANT_TEST_TIMEOUT_SECS, "--output", out_dir].map(String::from));
    }
    a
}

/// What the tool reported for the run, from `outcomes.json`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub caught: u64,
    pub missed: u64,
    pub timeout: u64,
    pub unviable: u64,
}

impl Counts {
    /// Mutants that compiled and ran against the tests (unviable ones say nothing about them).
    pub fn tested(&self) -> u64 {
        self.caught + self.missed + self.timeout
    }
}

pub fn counts(outcomes_json: &str) -> Result<Counts, String> {
    let v: Value = serde_json::from_str(outcomes_json).map_err(|e| format!("outcomes.json is not JSON: {e}"))?;
    let n = |k: &str| v.get(k).and_then(Value::as_u64).ok_or_else(|| format!("outcomes.json has no `{k}` count"));
    Ok(Counts {
        caught: n("caught")?,
        missed: n("missed")?,
        timeout: v.get("timeout").and_then(Value::as_u64).unwrap_or(0),
        unviable: n("unviable")?,
    })
}

/// How many mutants `cargo mutants --list --json` printed.
/// An empty listing is zero: with `--in-diff`, cargo-mutants prints nothing when the diff holds no
/// mutants (for example a lone `pub mod` line), and that must not fail the job.
pub fn listed(json: &str) -> Result<usize, String> {
    if json.trim().is_empty() {
        return Ok(0);
    }
    let v: Value = serde_json::from_str(json).map_err(|e| format!("cargo mutants --list --json is not JSON: {e}"))?;
    v.as_array().map(Vec::len).ok_or_else(|| "cargo mutants --list --json is not an array".to_string())
}

/// The verdict for one tier's run: the count line, the score against the floor (enforced only when the
/// tier is measured), and a failure when nothing was tested although mutants were in scope. Pure.
pub fn judge(tier: &Tier, in_scope: Option<usize>, c: &Counts, missed: &[String]) -> Result<Vec<String>, String> {
    let scope = in_scope.map_or(String::new(), |n| format!("in scope {n}, "));
    let mut lines = vec![format!(
        "tier {} mutants: {scope}tested {}, caught {}, missed {}, timed out {}, unviable {}",
        tier.n,
        c.tested(),
        c.caught,
        c.missed,
        c.timeout,
        c.unviable
    )];
    if c.tested() == 0 && in_scope.is_none_or(|n| n > 0) {
        return Err(format!(
            "{}\nzero mutants were tested although some were selected (all unviable, or the run did not execute them): this check proves nothing",
            lines[0]
        ));
    }
    lines.extend(missed.iter().map(|m| format!("  survived: {m}")));
    let s = tiers::Score { caught: c.caught + c.timeout, missed: c.missed };
    match tiers::check_floor(tier, &s) {
        Ok(l) => {
            lines.push(l);
            Ok(lines)
        }
        Err(l) => Err(format!("{}\n{}\n{l}", lines[0], lines[1..].join("\n"))),
    }
}

fn git_in(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").args(args).current_dir(dir).output().map_err(|e| format!("could not start git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("`git {}` failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// The `-U0` diff of `files` against `merge_base`, with paths relative to the tier's workspace so they
/// match the paths cargo-mutants sees.
fn workspace_diff(tier: &Tier, merge_base: &str, files: &[String]) -> Result<String, String> {
    let dir = root().join(&tier.workspace);
    let rel: Vec<String> = files.iter().map(|f| tiers::in_workspace(&tier.workspace, f)).collect();
    let mut args = vec!["diff", "-U0", "--no-color", "--no-renames", "--relative", merge_base, "--"];
    args.extend(rel.iter().map(String::as_str));
    git_in(&dir, &args)
}

/// The API's database tests fail in CI without a database. A mutation job that has none says so, and
/// they skip: mutants in the Postgres store then survive and are reported.
fn database_opt_out(owner_url: Option<std::ffi::OsString>) -> Option<(&'static str, &'static str)> {
    owner_url.is_none().then_some(("FOLIOLUM_TEST_NO_DB", "1"))
}

fn cargo_command(tier: &Tier, args: &[String]) -> Command {
    let mut c = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    c.args(args).current_dir(root().join(&tier.workspace));
    c.envs(database_opt_out(std::env::var_os("FOLIOLUM_TEST_OWNER_URL")));
    c
}

/// Runs cargo-mutants and returns its `outcomes.json` and `missed.txt`. Exit 2 (missed) and 3
/// (timeouts) are results, not failures; the score decides.
fn execute(tier: &Tier, args: &[String], out: &Path) -> Result<(String, Vec<String>), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut cmd = cargo_command(tier, args);
    let status = cmd.status().map_err(|e| format!("could not start {cmd:?}: {e}"))?;
    if !matches!(status.code(), Some(0 | 2 | 3)) {
        return Err(format!("tier {}: {cmd:?} exited with {status}", tier.n));
    }
    let dir = out.join("mutants.out");
    let outcomes = std::fs::read_to_string(dir.join("outcomes.json"))
        .map_err(|e| format!("tier {}: no outcomes.json after cargo-mutants ended with {status}: {e}", tier.n))?;
    let missed = std::fs::read_to_string(dir.join("missed.txt")).unwrap_or_default();
    Ok((outcomes, missed.lines().map(str::to_string).collect()))
}

fn report(verdict: Result<Vec<String>, String>) -> Result<(), String> {
    verdict.map(|lines| lines.iter().for_each(|l| eprintln!("{l}")))
}

fn run_weekly(cfg: &Config, tier: &Tier, shard: Option<(u32, u32)>, dry: bool) -> Result<(), String> {
    let label = shard.map_or(format!("tier-{}", tier.n), |(k, n)| format!("tier-{}-shard-{k}-of-{n}", tier.n));
    let out = target_dir().join("mutants").join(&label);
    let args = weekly_args(&cfg.tiers, tier, shard, &out.to_string_lossy());
    eprintln!("{label} ({}): floor {}% ({})", tier.name, tier.floor, if tier.measured { "enforced" } else { "unmeasured, report only" });
    if dry {
        eprintln!("would run in {}: cargo {}", tier.workspace, args.join(" "));
        return Ok(());
    }
    let (outcomes, missed) = execute(tier, &args, &out)?;
    report(judge(tier, None, &counts(&outcomes)?, &missed))
}

/// The `--shard 0/k` that brings `in_scope` mutants within `budget`, or `None` when they fit.
pub fn sample_shard(in_scope: u64, budget: u64) -> Option<u64> {
    let budget = budget.max(1);
    (in_scope > budget).then(|| in_scope.div_ceil(budget))
}

fn run_changed_tier(tier: &Tier, files: &[String], merge_base: &str, budget: u64, dry: bool) -> Result<(), String> {
    eprintln!("tier {} ({}): {} changed mutated file(s): {}", tier.n, tier.name, files.len(), files.join(", "));
    let out = target_dir().join("mutants").join(format!("changed-tier-{}", tier.n));
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let diff = out.join("changed.diff");
    std::fs::write(&diff, workspace_diff(tier, merge_base, files)?).map_err(|e| e.to_string())?;
    let (diff, out_s) = (diff.to_string_lossy().into_owned(), out.join("run").to_string_lossy().into_owned());
    if dry {
        eprintln!("would run in {}: cargo {}", tier.workspace, changed_args(tier, files, &diff, &out_s, false).join(" "));
        return Ok(());
    }
    let listing = cargo_command(tier, &changed_args(tier, files, &diff, &out_s, true)).output().map_err(|e| e.to_string())?;
    if !listing.status.success() {
        return Err(format!("tier {}: cargo mutants --list failed: {}", tier.n, String::from_utf8_lossy(&listing.stderr).trim()));
    }
    let in_scope = listed(&String::from_utf8_lossy(&listing.stdout))?;
    if in_scope == 0 {
        eprintln!("tier {}: NO MUTANTS on the changed lines (comments, docs or declarations only); nothing to test", tier.n);
        return Ok(());
    }
    let mut args = changed_args(tier, files, &diff, &out_s, false);
    if let Some(k) = sample_shard(in_scope as u64, budget) {
        eprintln!(
            "tier {}: {in_scope} mutants on the changed lines, over this job's budget of {budget}: testing an even sample, 1 in {k} (--shard 0/{k})",
            tier.n
        );
        args.extend(["--shard".to_string(), format!("0/{k}")]);
    }
    let (outcomes, missed) = execute(tier, &args, &out.join("run"))?;
    report(judge(tier, Some(in_scope), &counts(&outcomes)?, &missed))
}

fn changed_files(base: &str) -> Result<(String, Vec<String>), String> {
    require_ref(base)?;
    let mb = git_checked(&["merge-base", base, "HEAD"])?.trim().to_string();
    let diff = git_checked(&["diff", "--name-only", &mb])?;
    Ok((mb, diff.lines().map(str::to_string).collect()))
}

fn run_changed(cfg: &Config, base: &str, dry: bool) -> Result<(), String> {
    let (mb, changed) = changed_files(base)?;
    let selected = tiers::select(&cfg.tiers, &changed);
    if selected.is_empty() {
        eprintln!("mutation: no mutated file changed since {base}: 0 tiers selected, 0 mutants to test; nothing to do");
        return Ok(());
    }
    eprintln!("mutation: {} tier(s) selected: {:?}", selected.len(), selected.iter().map(|(t, _)| t.n).collect::<Vec<_>>());
    let budget = CHANGED_BUDGET / selected.len() as u64;
    let failures: Vec<String> = selected.iter().filter_map(|(t, files)| run_changed_tier(t, files, &mb, budget, dry).err()).collect();
    if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
}

fn load() -> Result<Config, String> {
    let text = std::fs::read_to_string(root().join("mutation/tiers.toml")).map_err(|e| format!("cannot read mutation/tiers.toml: {e}"))?;
    tiers::parse(&text)
}

/// A tier and, when sharded, the `(k, n)` shard to run.
pub type Planned = (Tier, Option<(u32, u32)>);

/// Which tiers an exhaustive (`--tier` / `--all`) invocation runs, with the shard for `--tier`.
pub fn select_weekly(cfg: &Config, tier: Option<u32>, shard: Option<&str>, all: bool) -> Result<Vec<Planned>, String> {
    if all {
        return Ok(cfg.tiers.iter().map(|t| (t.clone(), None)).collect());
    }
    let n = tier.ok_or(USAGE)?;
    let t = cfg.tiers.iter().find(|t| t.n == n).ok_or_else(|| format!("no tier {n}"))?;
    let shard = shard.map(|s| tiers::parse_shard(t, s)).transpose()?;
    Ok(vec![(t.clone(), shard)])
}

pub fn run(mut args: pico_args::Arguments) -> Result<ExitCode, String> {
    let (dry, allow_local, all) = (args.contains("--dry-run"), args.contains("--allow-local"), args.contains("--all"));
    let changed = args.contains("--changed");
    let base: Option<String> = args.opt_value_from_str("--base").map_err(|e| e.to_string())?;
    let tier: Option<u32> = args.opt_value_from_str("--tier").map_err(|e| e.to_string())?;
    let shard: Option<String> = args.opt_value_from_str("--shard").map_err(|e| e.to_string())?;
    let cfg = load()?;
    if args.contains("--check") {
        let bad = tiers::unguarded(&cfg, &tiers::repo_files(&root()));
        return Ok(finish("mutation tiers", if bad.is_empty() { Ok(()) } else { Err(bad) }));
    }
    if !dry {
        require_ci(std::env::var("CI").ok().as_deref(), allow_local)?;
    }
    let result = if changed {
        run_changed(&cfg, base.as_deref().unwrap_or(DEFAULT_BASE), dry)
    } else {
        let chosen = select_weekly(&cfg, tier, shard.as_deref(), all)?;
        if !dry {
            require_cargo_tool("cargo-mutants", "mutants", INSTALL)?;
        }
        let failures: Vec<String> = chosen.iter().filter_map(|(t, s)| run_weekly(&cfg, t, *s, dry).err()).collect();
        if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
    };
    Ok(finish("mutants", result.map_err(|e| vec![e])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutation_tiers::parse;

    fn cfg() -> Config {
        parse(include_str!("../../mutation/tiers.toml")).unwrap()
    }

    fn has(a: &[String], pair: [&str; 2]) -> bool {
        a.windows(2).any(|w| w == pair)
    }

    #[test]
    fn outside_ci_the_run_is_refused_unless_overridden() {
        assert!(require_ci(None, false).unwrap_err().contains("CI only"));
        assert!(require_ci(Some(""), false).is_err());
        assert!(require_ci(Some("false"), false).is_err());
        assert!(require_ci(Some("0"), false).is_err());
        assert!(require_ci(Some("true"), false).is_ok());
        assert!(require_ci(None, true).is_ok());
    }

    #[test]
    fn weekly_arguments_name_packages_tests_files_shard_and_exclude_higher_tiers() {
        let c = cfg();
        let a = weekly_args(&c.tiers, &c.tiers[3], Some((2, 10)), "out");
        assert!(has(&a, ["--package", "foliolum-pub"]) && has(&a, ["--test-package", "foliolum-pub"]));
        assert!(has(&a, ["--file", "crates/foliolum-pub/src/**"]) && has(&a, ["--exclude", "crates/foliolum-pub/src/escher.rs"]));
        assert!(has(&a, ["--shard", "1/10"]) && has(&a, ["--jobs", "1"]) && has(&a, ["--output", "out"]));
        assert!(a.contains(&"--test-workspace=false".to_string()));
        assert!(!a.iter().any(|x| x.contains("foliolum-api")), "tier 4 never excludes the api tiers");
    }

    #[test]
    fn api_tiers_use_workspace_relative_paths_and_no_shard_by_default() {
        let c = cfg();
        let a = weekly_args(&c.tiers, &c.tiers[1], None, "out");
        assert!(has(&a, ["--file", "src/store.rs"]), "{a:?}");
        assert!(has(&a, ["--exclude", "src/auth.rs"]));
        assert!(!a.contains(&"--shard".to_string()));
    }

    #[test]
    fn changed_arguments_use_the_diff_and_only_the_changed_files() {
        let c = cfg();
        let files = vec!["crates/foliolum-pub/src/tables.rs".to_string()];
        let run = changed_args(&c.tiers[3], &files, "d.diff", "out", false);
        assert!(has(&run, ["--in-diff", "d.diff"]) && has(&run, ["--file", "crates/foliolum-pub/src/tables.rs"]));
        assert_eq!(run.iter().filter(|x| *x == "--file").count(), 1);
        assert!(!run.contains(&"--list".to_string()) && has(&run, ["--jobs", "1"]));
        let list = changed_args(&c.tiers[3], &files, "d.diff", "out", true);
        assert!(list.contains(&"--list".to_string()) && list.contains(&"--json".to_string()) && !list.contains(&"--jobs".to_string()));
    }

    #[test]
    fn a_job_without_a_database_tells_the_tests() {
        assert_eq!(database_opt_out(None), Some(("FOLIOLUM_TEST_NO_DB", "1")));
        assert_eq!(database_opt_out(Some("postgres://x".into())), None);
    }

    #[test]
    fn counts_and_listing_read_the_tool_json() {
        let k = counts(r#"{"caught":3,"missed":1,"timeout":2,"unviable":4}"#).unwrap();
        assert_eq!(k, Counts { caught: 3, missed: 1, timeout: 2, unviable: 4 });
        assert_eq!(k.tested(), 6);
        assert!(counts("{}").is_err() && counts("x").is_err());
        assert_eq!(listed("[{},{}]"), Ok(2));
        assert_eq!(listed(""), Ok(0));
        assert_eq!(listed("  \n"), Ok(0));
        assert!(listed("{}").is_err() && listed("x").is_err());
    }

    #[test]
    fn a_measured_tier_fails_below_its_floor_and_names_the_survivors() {
        let mut t = cfg().tiers[0].clone();
        t.measured = true;
        let e = judge(&t, Some(10), &Counts { caught: 5, missed: 5, timeout: 0, unviable: 0 }, &["a.rs:1: replace x".into()]).unwrap_err();
        assert!(e.contains("missed 5") && e.contains("survived: a.rs:1") && e.contains("enforced"), "{e}");
        assert!(judge(&t, Some(10), &Counts { caught: 10, missed: 0, timeout: 0, unviable: 1 }, &[]).is_ok());
    }

    #[test]
    fn an_unmeasured_tier_reports_survivors_without_failing() {
        let mut t = cfg().tiers[0].clone();
        t.measured = false;
        let out = judge(&t, Some(4), &Counts { caught: 1, missed: 3, timeout: 0, unviable: 0 }, &["a.rs:1: replace x".into()]).unwrap();
        assert!(out[0].contains("in scope 4") && out.iter().any(|l| l.contains("survived")) && out.last().unwrap().contains("UNMEASURED"));
    }

    #[test]
    fn zero_tested_mutants_is_never_a_silent_green() {
        let t = cfg().tiers[0].clone();
        let none = Counts { caught: 0, missed: 0, timeout: 0, unviable: 3 };
        assert!(judge(&t, Some(3), &none, &[]).unwrap_err().contains("proves nothing"));
        assert!(judge(&t, None, &none, &[]).is_err(), "a weekly shard with nothing tested fails too");
        assert!(judge(&t, Some(0), &none, &[]).is_ok(), "nothing in scope is not an error; it is reported as such");
    }

    #[test]
    fn a_large_diff_is_sampled_to_the_budget() {
        assert_eq!(sample_shard(0, 110), None);
        assert_eq!(sample_shard(110, 110), None);
        assert_eq!(sample_shard(111, 110), Some(2));
        assert_eq!(sample_shard(1818, 55), Some(34));
        assert_eq!(sample_shard(5, 0), Some(5), "a zero budget still tests one mutant");
    }

    #[test]
    fn weekly_selection_covers_all_one_tier_or_one_shard() {
        let c = cfg();
        assert_eq!(select_weekly(&c, None, None, true).unwrap().len(), 6);
        let one = select_weekly(&c, Some(3), Some("2/8"), false).unwrap();
        assert_eq!((one[0].0.n, one[0].1), (3, Some((2, 8))));
        assert_eq!(select_weekly(&c, Some(1), None, false).unwrap()[0].1, None);
        assert!(select_weekly(&c, None, None, false).is_err());
        assert!(select_weekly(&c, Some(9), None, false).is_err());
        assert!(select_weekly(&c, Some(3), Some("2/5"), false).is_err());
    }

    #[test]
    fn the_weekly_workflow_matrix_matches_the_tier_shards() {
        let wf = include_str!("../../.github/workflows/mutation.yml");
        let mut in_file: Vec<(u32, String)> = wf
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- {").map(str::to_string))
            .filter_map(|l| {
                let tier = l.split("tier: ").nth(1)?.split(',').next()?.trim().parse().ok()?;
                let shard = l.split("shard: \"").nth(1)?.split('"').next()?.to_string();
                Some((tier, shard))
            })
            .collect();
        in_file.sort();
        let mut want = tiers::weekly_jobs(&cfg().tiers);
        want.sort();
        assert_eq!(in_file, want, "mutation.yml matrix and mutation/tiers.toml shards disagree");
    }

    #[test]
    fn the_changed_line_job_reports_success_fast_when_nothing_selected_changed() {
        // HEAD against itself has no changed file, so no tier is selected and no tool is needed.
        assert!(run_changed(&cfg(), "HEAD", true).is_ok());
    }
}
