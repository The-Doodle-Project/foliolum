//! Mutation tiers (`mutation/tiers.toml`): parsing, validation, which tier owns a file, which tiers a
//! change selects, the unguarded-file check, shards, and the score of a cargo-mutants run. Pure;
//! `mutation.rs` runs the tool.
use std::collections::BTreeSet;

use crate::glob;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tier {
    pub n: u32,
    pub name: String,
    pub floor: u32,
    /// False until a full CI run measured the tier: the floor is then a proposal and only reported.
    pub measured: bool,
    /// The cargo workspace directory, relative to the repo root ("." or "services/foliolum-api").
    pub workspace: String,
    pub packages: Vec<String>,
    pub test_packages: Vec<String>,
    pub shards: u32,
    /// In the Saturday full run. False: the tier runs on changed lines and by hand (`workflow_dispatch`).
    pub weekly: bool,
    pub mutate: Vec<String>,
}

/// A file that is deliberately in no tier, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub tiers: Vec<Tier>,
    pub pending: Vec<Pending>,
}

fn text(t: &toml::Value, key: &str) -> Result<String, String> {
    t.get(key).and_then(toml::Value::as_str).map(str::to_string).ok_or_else(|| format!("`{key}` must be a string"))
}

fn number(t: &toml::Value, key: &str, max: i64) -> Result<u32, String> {
    t.get(key)
        .and_then(toml::Value::as_integer)
        .filter(|n| (0..=max).contains(n))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("`{key}` must be an integer 0..={max}"))
}

fn strings(t: &toml::Value, key: &str) -> Result<Vec<String>, String> {
    let items = t.get(key).and_then(toml::Value::as_array).ok_or_else(|| format!("`{key}` must be an array"))?;
    items.iter().map(|g| g.as_str().map(str::to_string).ok_or_else(|| format!("`{key}` holds a non-string"))).collect()
}

fn parse_tier(t: &toml::Value) -> Result<Tier, String> {
    Ok(Tier {
        n: number(t, "n", 99)?,
        name: text(t, "name")?,
        floor: number(t, "floor", 100)?,
        measured: t.get("measured").and_then(toml::Value::as_bool).ok_or("`measured` must be true or false")?,
        workspace: text(t, "workspace")?,
        packages: strings(t, "packages")?,
        test_packages: strings(t, "test_packages")?,
        shards: number(t, "shards", 64)?,
        weekly: t.get("weekly").and_then(toml::Value::as_bool).ok_or("`weekly` must be true or false")?,
        mutate: strings(t, "mutate")?,
    })
}

pub fn parse(src: &str) -> Result<Config, String> {
    let doc: toml::Table = src.parse().map_err(|e| format!("tiers.toml: {e}"))?;
    let items = doc.get("tier").and_then(|v| v.as_array()).ok_or("tiers.toml has no [[tier]] entries")?;
    let mut tiers = items.iter().map(parse_tier).collect::<Result<Vec<_>, _>>()?;
    let mut pending = Vec::new();
    for p in doc.get("pending").and_then(|v| v.as_array()).into_iter().flatten() {
        pending.push(Pending { file: text(p, "file")?, reason: text(p, "reason")? });
    }
    validate(&tiers, &pending)?;
    tiers.sort_by_key(|t| t.n);
    Ok(Config { tiers, pending })
}

fn validate(tiers: &[Tier], pending: &[Pending]) -> Result<(), String> {
    let ns: BTreeSet<u32> = tiers.iter().map(|t| t.n).collect();
    if ns.len() != tiers.len() {
        return Err("tier numbers must be unique".into());
    }
    for t in tiers {
        if t.mutate.is_empty() || t.packages.is_empty() || t.test_packages.is_empty() {
            return Err(format!("tier {} needs mutate, packages and test_packages", t.n));
        }
        if t.shards == 0 {
            return Err(format!("tier {} needs at least one shard", t.n));
        }
        if let Some(g) = t.mutate.iter().find(|g| !within_workspace(&t.workspace, g)) {
            return Err(format!("tier {}: `{g}` is outside its workspace `{}`", t.n, t.workspace));
        }
    }
    if let Some(p) = pending.iter().find(|p| p.reason.trim().is_empty()) {
        return Err(format!("pending file {} needs a reason", p.file));
    }
    Ok(())
}

fn within_workspace(workspace: &str, glob_or_file: &str) -> bool {
    workspace == "." && !glob_or_file.starts_with("services/") || glob_or_file.starts_with(&format!("{workspace}/"))
}

/// The first tier (lowest number) whose `mutate` list matches `path`.
pub fn tier_of<'a>(tiers: &'a [Tier], path: &str) -> Option<&'a Tier> {
    tiers.iter().find(|t| t.mutate.iter().any(|g| glob::matches(g, path)))
}

/// The tiers a change selects: those with a mutated file among `changed`, in rank order. A file counts
/// for the first tier that owns it, so a file never selects two tiers. Pure, so it is tested.
pub fn select<'a>(tiers: &'a [Tier], changed: &[String]) -> Vec<(&'a Tier, Vec<String>)> {
    let mut out: Vec<(&Tier, Vec<String>)> = Vec::new();
    for f in changed.iter().filter(|f| f.ends_with(".rs")) {
        let Some(t) = tier_of(tiers, f) else { continue };
        match out.iter_mut().find(|(o, _)| o.n == t.n) {
            Some((_, files)) => files.push(f.clone()),
            None => out.push((t, vec![f.clone()])),
        }
    }
    out.sort_by_key(|(t, _)| t.n);
    out.iter_mut().for_each(|(_, files)| files.sort());
    out
}

/// Non-test Rust sources that must be in a tier or pending: `crates/*/src` and the API's `src`.
pub fn is_guarded(path: &str) -> bool {
    let src = glob::matches("crates/*/src/**", path) || glob::matches("services/foliolum-api/src/**", path);
    src && path.ends_with(".rs") && !path.split('/').any(|s| matches!(s, "tests" | "benches")) && !path.ends_with("/tests.rs")
}

/// Every file under `root` (repo-relative, `/` separated), skipping build output and DesignCraft.
pub fn repo_files(root: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if !matches!(e.file_name().to_str(), Some("target" | ".git" | "node_modules" | "upstream")) {
                    walk(root, &p, out);
                }
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// Guarded files in no tier and not pending, and pending files that a tier also lists.
pub fn unguarded(cfg: &Config, files: &[String]) -> Vec<String> {
    let mut bad: Vec<String> = files
        .iter()
        .filter(|f| is_guarded(f) && tier_of(&cfg.tiers, f).is_none() && !cfg.pending.iter().any(|p| &p.file == *f))
        .map(|f| format!("{f}: in no mutation tier and not pending (add it to mutation/tiers.toml)"))
        .collect();
    bad.extend(
        cfg.pending
            .iter()
            .filter(|p| tier_of(&cfg.tiers, &p.file).is_some())
            .map(|p| format!("{}: pending but also in a tier; drop the pending entry", p.file)),
    );
    bad
}

/// Globs of every tier ranked above `tier` in the same workspace, to exclude from it.
pub fn higher_globs(tiers: &[Tier], tier: &Tier) -> Vec<String> {
    tiers.iter().filter(|t| t.n < tier.n && t.workspace == tier.workspace).flat_map(|t| t.mutate.clone()).collect()
}

/// A path as the tier's workspace sees it: the workspace prefix stripped.
pub fn in_workspace(workspace: &str, path: &str) -> String {
    if workspace == "." { path.to_string() } else { path.strip_prefix(&format!("{workspace}/")).unwrap_or(path).to_string() }
}

#[cfg(test)]
/// Every weekly job as `(tier, "k/n")`, in order: the tiers marked `weekly` only.
pub fn weekly_jobs(tiers: &[Tier]) -> Vec<(u32, String)> {
    tiers.iter().filter(|t| t.weekly).flat_map(|t| (1..=t.shards).map(move |k| (t.n, format!("{k}/{}", t.shards)))).collect()
}

/// Parses `--shard k/n` against a tier's shard count.
pub fn parse_shard(tier: &Tier, s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("--shard needs k/n with 1 <= k <= n, got {s}");
    let (k, n) = s.split_once('/').ok_or_else(bad)?;
    let (k, n): (u32, u32) = (k.parse().map_err(|_| bad())?, n.parse().map_err(|_| bad())?);
    if k == 0 || k > n {
        return Err(bad());
    }
    if n != tier.shards {
        return Err(format!("tier {} is split into {} shards in mutation/tiers.toml, not {n}", tier.n, tier.shards));
    }
    Ok((k, n))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Score {
    pub caught: u64,
    pub missed: u64,
}

impl Score {
    /// Percent of viable mutants caught; 100 when there were none.
    pub fn percent(&self) -> f64 {
        let total = self.caught + self.missed;
        if total == 0 { 100.0 } else { self.caught as f64 * 100.0 / total as f64 }
    }
}

/// Checks a score against the tier floor. An unmeasured tier is report-only: the verdict is `Ok` with a
/// note saying the floor was not enforced. Returns the lines to print.
pub fn check_floor(tier: &Tier, s: &Score) -> Result<String, String> {
    let line = format!(
        "tier {} ({}): {:.1}% of mutants caught ({} caught, {} missed), floor {}% ({})",
        tier.n,
        tier.name,
        s.percent(),
        s.caught,
        s.missed,
        tier.floor,
        if tier.measured { "enforced" } else { "UNMEASURED: report only until the first full CI run sets it" }
    );
    if tier.measured && s.percent() < f64::from(tier.floor) { Err(line) } else { Ok(line) }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn real() -> Config {
        parse(include_str!("../../mutation/tiers.toml")).expect("the committed tiers.toml parses")
    }

    fn files(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_committed_tiers_are_ranked_and_bounded() {
        let c = real();
        assert_eq!(c.tiers.iter().map(|t| t.n).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        assert!(c.tiers.iter().all(|t| t.floor >= 70 && t.shards >= 1));
        // Tier 1 was measured by the first weekly run (2026-12-12, run 52: 100%). A tier is set measured only
        // after a full CI run has scored it and its floor is at least the standard's minimum.
        assert!(c.tiers.iter().filter(|t| t.n >= 3).all(|t| !t.measured), "tiers 3-6 are not measured until a full run scores them at or above 70");
        assert!(c.pending.iter().all(|p| !p.reason.is_empty()));
    }

    #[test]
    fn files_resolve_to_the_first_tier_that_lists_them() {
        let c = real();
        let n = |p: &str| tier_of(&c.tiers, p).map(|t| t.n);
        assert_eq!(n("services/foliolum-api/src/auth.rs"), Some(1));
        assert_eq!(n("services/foliolum-api/src/store.rs"), Some(2));
        assert_eq!(n("crates/foliolum-pub/src/escher.rs"), Some(3));
        assert_eq!(n("crates/foliolum-pub/src/tables.rs"), Some(4));
        assert_eq!(n("crates/foliolum-shell/src/pages.rs"), Some(5));
        assert_eq!(n("xtask/src/main.rs"), None);
        assert_eq!(n("services/foliolum-api/src/pg.rs"), Some(6));
    }

    #[test]
    fn selection_picks_only_tiers_with_a_changed_mutated_file() {
        let c = real();
        assert!(select(&c.tiers, &files(&["README.md", "xtask/src/main.rs", "crates/foliolum-pub/tests/read.rs", "docs/a.rs"])).is_empty());
        let sel = select(
            &c.tiers,
            &files(&[
                "crates/foliolum-pub/src/tables.rs",
                "services/foliolum-api/src/auth.rs",
                "crates/foliolum-pub/src/escher.rs",
                "crates/foliolum-pub/src/lib.rs",
            ]),
        );
        let shape: Vec<(u32, Vec<&str>)> = sel.iter().map(|(t, f)| (t.n, f.iter().map(String::as_str).collect())).collect();
        assert_eq!(
            shape,
            [
                (1, vec!["services/foliolum-api/src/auth.rs"]),
                (3, vec!["crates/foliolum-pub/src/escher.rs"]),
                (4, vec!["crates/foliolum-pub/src/lib.rs", "crates/foliolum-pub/src/tables.rs"])
            ]
        );
    }

    #[test]
    fn every_guarded_source_in_the_repo_is_in_a_tier_or_pending() {
        let found = repo_files(&crate::root());
        assert!(found.iter().any(|f| f.starts_with("crates/foliolum-pub/")), "the walk found no crates: {found:?}");
        let bad = unguarded(&real(), &found);
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn the_guard_flags_a_new_file_and_a_double_listed_pending_one() {
        let c = real();
        let bad = unguarded(
            &c,
            &files(&[
                "crates/foliolum-pub/src/new.rs",
                "crates/newcrate/src/lib.rs",
                "crates/foliolum-pub/tests/x.rs",
                "services/foliolum-api/src/pg.rs",
            ]),
        );
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains("newcrate"));
        let mut both = c.clone();
        both.pending.push(Pending { file: "crates/foliolum-pub/src/lib.rs".into(), reason: "x".into() });
        assert!(unguarded(&both, &[]).iter().any(|m| m.contains("pending but also in a tier")));
    }

    #[test]
    fn guarded_means_non_test_source_of_our_crates() {
        assert!(is_guarded("crates/foliolum-shell/src/lib.rs"));
        assert!(is_guarded("services/foliolum-api/src/auth.rs"));
        assert!(!is_guarded("crates/foliolum-pub/tests/read.rs"));
        assert!(!is_guarded("crates/foliolum-pub/src/tests.rs"));
        assert!(!is_guarded("xtask/src/main.rs"));
        assert!(!is_guarded("crates/foliolum-pub/src/notes.md"));
    }

    #[test]
    fn a_lower_tier_excludes_the_higher_tiers_of_its_workspace_only() {
        let c = real();
        let t4 = c.tiers.iter().find(|t| t.n == 4).unwrap();
        let g = higher_globs(&c.tiers, t4);
        assert!(g.contains(&"crates/foliolum-pub/src/escher.rs".to_string()));
        assert!(!g.iter().any(|g| g.starts_with("services/")));
        assert!(higher_globs(&c.tiers, &c.tiers[0]).is_empty());
        assert_eq!(in_workspace("services/foliolum-api", "services/foliolum-api/src/auth.rs"), "src/auth.rs");
        assert_eq!(in_workspace(".", "crates/a.rs"), "crates/a.rs");
    }

    #[test]
    fn weekly_jobs_expand_every_shard() {
        let jobs = weekly_jobs(&real().tiers);
        assert_eq!(jobs.len(), 4, "the weekly run is tiers 1 and 2 only");
        assert_eq!(jobs[0], (1, "1/1".to_string()));
        assert!(jobs.contains(&(2, "3/3".to_string())));
        assert!(!jobs.iter().any(|(t, _)| *t > 2), "tiers 3-5 run on changed lines and by hand");
    }

    #[test]
    fn shard_arguments_are_checked_against_the_tier() {
        let c = real();
        let t3 = &c.tiers[2];
        assert_eq!(parse_shard(t3, "2/8"), Ok((2, 8)));
        for bad in ["0/8", "9/8", "x/8", "25", "2/5"] {
            assert!(parse_shard(t3, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn percent_is_caught_over_viable_and_100_when_nothing_ran() {
        assert_eq!(Score { caught: 9, missed: 1 }.percent(), 90.0);
        assert_eq!(Score { caught: 0, missed: 0 }.percent(), 100.0);
    }

    #[test]
    fn an_unmeasured_floor_reports_and_a_measured_one_fails() {
        let mut t = real().tiers[0].clone();
        t.measured = false;
        let low = Score { caught: 1, missed: 9 };
        assert!(check_floor(&t, &low).unwrap().contains("UNMEASURED"));
        t.measured = true;
        assert!(check_floor(&t, &low).unwrap_err().contains("enforced"));
        assert!(check_floor(&t, &Score { caught: 99, missed: 1 }).is_ok());
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let one = |extra: &str| {
            format!(
                "[[tier]]\nn=1\nname=\"a\"\nfloor=50\nmeasured=false\nworkspace=\".\"\npackages=[\"p\"]\ntest_packages=[\"p\"]\nshards=1\nweekly=true\nmutate=[\"crates/x/src/a.rs\"]\n{extra}"
            )
        };
        assert!(parse(&one("")).is_ok());
        assert!(parse(&format!("{}{}", one(""), one(""))).is_err(), "duplicate n");
        assert!(parse(&one("").replace("floor=50", "floor=101")).is_err());
        assert!(parse(&one("").replace("shards=1", "shards=0")).is_err());
        assert!(parse(&one("").replace("packages=[\"p\"]\ntest", "packages=[]\ntest")).is_err());
        assert!(parse(&one("").replace("crates/x", "services/x")).is_err(), "outside the workspace");
        assert!(parse(&format!("{}[[pending]]\nfile=\"a\"\nreason=\" \"\n", one(""))).is_err());
        assert!(parse(&one("").replace("measured=false\n", "")).is_err());
        assert!(parse("").is_err());
    }
}
