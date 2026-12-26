//! The service itself, run as a process: what it needs to start, what it answers while the database is
//! away, and that it stops cleanly when told to.
mod common;

use std::io::Read as _;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The settings a start needs. `db.invalid` never resolves (RFC 2606), so the database is always away.
const NEEDED: [(&str, &str); 5] = [
    ("FOLIOLUM_DB", "foliolum"),
    ("FOLIOLUM_APP_ROLE", "foliolum_app"),
    ("FOLIOLUM_APP_PASSWORD", "app-pw"),
    ("FOLIOLUM_OWNER_ROLE", "foliolum_owner"),
    ("FOLIOLUM_OWNER_PASSWORD", "owner-pw"),
];

/// The service with none of the caller's settings, and with `NEEDED` less `without`.
fn service(without: Option<&str>) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_foliolum-api"));
    for (k, _) in std::env::vars().filter(|(k, _)| ["FOLIOLUM_", "OTEL_", "RUST_LOG"].iter().any(|p| k.starts_with(p))) {
        c.env_remove(k);
    }
    c.envs(NEEDED.into_iter().filter(|(k, _)| Some(*k) != without));
    c.env("FOLIOLUM_DB_HOST", "db.invalid").env("FOLIOLUM_API_LISTEN", "127.0.0.1:0");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

/// Kills the process if the test ends before it does.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn start(mut c: Command) -> Running {
        Running(c.spawn().unwrap())
    }

    /// Its exit code and everything it printed, once it ends.
    fn end(&mut self) -> (Option<i32>, String) {
        let until = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(s) = self.0.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < until, "the service did not stop");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut out = String::new();
        self.0.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        self.0.stderr.take().unwrap().read_to_string(&mut out).unwrap();
        (status.code(), out)
    }

    fn terminate(&self) {
        // The shell's own kill: a slim image has no kill program.
        assert!(Command::new("sh").args(["-c", &format!("kill -TERM {}", self.0.id())]).status().unwrap().success());
    }
}

/// A port nothing is listening on (just now).
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn get(url: &str) -> Option<u16> {
    let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
    http.get(url).send().await.ok().map(|r| r.status().as_u16())
}

/// Asks `url` until it answers `want`.
async fn wait_for(url: &str, want: u16) {
    let mut last = None;
    for _ in 0..300 {
        last = get(url).await;
        if last == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{url} answered {last:?}, not {want}");
}

#[test]
fn a_missing_setting_stops_the_start_and_is_named() {
    for (name, _) in NEEDED {
        let (code, out) = Running::start(service(Some(name))).end();
        assert_eq!(code, Some(2), "without {name}: {out}");
        assert!(out.contains(&format!("foliolum-api: set {name}")), "without {name}: {out}");
        assert!(!out.contains("-pw"), "a password was printed: {out}");
    }
    // Blank is as good as missing.
    let mut blank = service(None);
    blank.env("FOLIOLUM_DB", "  ");
    assert_eq!(Running::start(blank).end().0, Some(2));
}

#[test]
fn an_address_in_use_stops_the_start_and_is_named() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap().to_string();
    let mut c = service(None);
    c.env("FOLIOLUM_API_LISTEN", &addr);
    let (code, out) = Running::start(c).end();
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains(&format!("listen on {addr}")), "{out}");
}

#[tokio::test]
async fn with_the_database_away_it_is_healthy_but_not_ready_and_stops_when_told() {
    let base = format!("127.0.0.1:{}", free_port());
    let mut c = service(None);
    c.env("FOLIOLUM_API_LISTEN", &base);
    let mut running = Running::start(c);
    wait_for(&format!("http://{base}/api/health"), 200).await;
    assert_eq!(get(&format!("http://{base}/api/ready")).await, Some(503));
    assert_eq!(get(&format!("http://{base}/api/me")).await, Some(401));
    running.terminate();
    let (code, out) = running.end();
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("proofreading is off"), "{out}");
    assert!(!out.contains("-pw"), "a password was printed: {out}");
}

/// The service on `base`, against the test database, migrating as `owner` and serving as `app`.
fn against(owner: &str, app: &str, base: &str) -> Command {
    let (owner, app): (tokio_postgres::Config, tokio_postgres::Config) = (owner.parse().unwrap(), app.parse().unwrap());
    assert_eq!(app.get_ports(), [5432], "the service always uses port 5432, so the test database must be there");
    let tokio_postgres::config::Host::Tcp(host) = &app.get_hosts()[0] else { panic!("a TCP host") };
    let pw = |c: &tokio_postgres::Config| String::from_utf8(c.get_password().unwrap().to_vec()).unwrap();
    let mut c = service(None);
    c.env("FOLIOLUM_API_LISTEN", base).env("FOLIOLUM_DB_HOST", host).env("FOLIOLUM_DB", app.get_dbname().unwrap());
    c.env("FOLIOLUM_APP_ROLE", app.get_user().unwrap()).env("FOLIOLUM_APP_PASSWORD", pw(&app));
    c.env("FOLIOLUM_OWNER_ROLE", owner.get_user().unwrap()).env("FOLIOLUM_OWNER_PASSWORD", pw(&owner));
    c
}

/// Against the test database: it migrates by itself, becomes ready and stops cleanly.
#[tokio::test]
async fn with_a_database_it_becomes_ready() {
    let Some((owner, app)) = common::db::urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    common::db::set_up(&owner, &app).await;
    let base = format!("127.0.0.1:{}", free_port());
    let mut c = against(&owner, &app, &base);
    c.env("FOLIOLUM_LLM_URL", "http://relay.invalid").env("FOLIOLUM_LLM_KEY", "k");
    let mut running = Running::start(c);
    wait_for(&format!("http://{base}/api/ready"), 200).await;
    running.terminate();
    let (code, out) = running.end();
    assert_eq!(code, Some(0), "{out}");
    assert!(!out.contains("proofreading is off"), "{out}");
}

/// The app role connects, but it may not change the schema, so every migration attempt fails while the
/// database itself answers. A release in that state must never count as ready.
#[tokio::test]
async fn with_a_failing_migration_it_is_healthy_but_never_ready() {
    let Some((owner, app)) = common::db::urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    common::db::set_up(&owner, &app).await;
    let base = format!("127.0.0.1:{}", free_port());
    let mut running = Running::start(against(&app, &app, &base));
    wait_for(&format!("http://{base}/api/health"), 200).await;
    for _ in 0..20 {
        assert_eq!(get(&format!("http://{base}/api/ready")).await, Some(503));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(get(&format!("http://{base}/api/health")).await, Some(200));
    running.terminate();
    let (code, out) = running.end();
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("migrations: "), "the failure was not logged: {out}");
}
