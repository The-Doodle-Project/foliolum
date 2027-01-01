//! The Postgres store when the database cannot be reached: every call says so instead of hanging or
//! pretending, readiness is false, and nothing it reports holds the password.
use foliolum_api::pg::{Pg, config, migrate};
use foliolum_api::store::{Guarded, InviteError, Store as _};
use uuid::Uuid;

const PASSWORD: &str = "p@ss/w:rd%20?#";

/// Settings for port 1, where nothing listens: the connection is refused at once.
fn nowhere() -> tokio_postgres::Config {
    let mut c = tokio_postgres::Config::new();
    c.host("127.0.0.1").port(1).dbname("foliolum").user("foliolum_app").password(PASSWORD);
    c
}

#[test]
fn settings_are_kept_as_given_with_no_url_escaping() {
    let c = config("foliolum-db", "foliolum", "foliolum_app", PASSWORD);
    assert_eq!(c.get_hosts(), [tokio_postgres::config::Host::Tcp("foliolum-db".into())]);
    assert_eq!(c.get_ports(), [5432]);
    assert_eq!((c.get_dbname(), c.get_user()), (Some("foliolum"), Some("foliolum_app")));
    assert_eq!(c.get_password(), Some(PASSWORD.as_bytes()));
    assert_eq!(c.get_connect_timeout(), Some(&std::time::Duration::from_secs(10)));
}

#[tokio::test]
async fn a_database_that_is_down_is_an_error_from_every_call() {
    let s = Pg::new(nowhere()).unwrap();
    assert!(!s.ready().await);
    let id = Uuid::new_v4();
    let errors = [
        ("upsert_user", s.upsert_user("a", "", "Ann").await.err()),
        ("memberships", s.memberships("a").await.err()),
        ("role", s.role("a", id).await.err()),
        ("parishes_created", s.parishes_created("a").await.err()),
        ("create_parish", as_store(s.create_parish("a", "St Brigid's").await.map(|_| ()))),
        ("members", s.members(id).await.err()),
        ("remove_member", as_store(s.remove_member("a", id, "b").await)),
        ("invites", s.invites(id, 0).await.err()),
        ("revoke_invite", s.revoke_invite(id, &[1; 32]).await.err()),
        ("invite_parish", s.invite_parish([1; 32], 0).await.err()),
        ("templates", s.templates(id).await.err()),
        ("put_template", s.put_template(id, "a", "Bulletin", b"x", 1, true).await.err()),
        ("template", s.template(id).await.err()),
        ("delete_template", s.delete_template(id, "a", true).await.err()),
        ("migrate", migrate(&nowhere()).await.err()),
        // Refused or Gone here would tell someone their invite is dead when the database is only down.
        ("create_invite", as_store(s.create_invite(id, "a", [1; 32], 1, 1).await)),
        ("leave", as_store(s.leave("a", id).await)),
        (
            "accept_invite",
            match s.accept_invite([1; 32], "a", 0).await {
                Err(InviteError::Store(e)) => Some(e),
                other => panic!("accept_invite: {other:?}"),
            },
        ),
    ];
    for (call, e) in errors {
        let e = e.unwrap_or_else(|| panic!("{call} succeeded with no database"));
        assert!(!e.trim().is_empty(), "{call} gave no reason");
        assert!(!e.contains(PASSWORD), "{call} gave away the password");
    }
}

fn as_store(r: Result<(), Guarded>) -> Option<String> {
    match r {
        Err(Guarded::Store(e)) => Some(e),
        other => panic!("not a store error: {other:?}"),
    }
}
