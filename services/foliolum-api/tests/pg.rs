//! The Postgres store against a real database made by deploy/doodlessd/db-init/01-roles.sh.
//! Without FOLIOLUM_TEST_OWNER_URL and FOLIOLUM_TEST_APP_URL (see README.md) the database tests skip, or fail
//! when CI is set (common/db.rs).
//! With FOLIOLUM_TEST_ADMIN_URL (a superuser, as CI's Postgres service) the test makes the two roles
//! itself, with the grants of db-init/01-roles.sh (not its connection limits), so no psql is needed. The admin URL must
//! name the same database as the owner URL. The foliolum-api coverage floor assumes this test ran, so a coverage run
//! without the three URLs measures lower and a ratchet must only be taken from CI.
mod common;

use common::db::{database, set_up, urls};
use foliolum_api::limits::TEMPLATES_PER_PARISH;
use foliolum_api::pg::{Pg, migrate};
use foliolum_api::store::{Guarded, InviteError, Membership, Role, Saved, Store};

#[test]
fn in_ci_a_missing_database_is_a_failure_and_not_a_skip() {
    let url = || Some("postgres://x".to_string());
    for (owner, app) in [(None, None), (url(), None), (None, url())] {
        assert!(database(owner.clone(), app.clone(), Some("true"), false).is_err());
        assert_eq!(database(owner.clone(), app.clone(), Some("true"), true), Ok(None), "a job that says it has none");
        for ci in [None, Some(""), Some("false"), Some("0")] {
            assert_eq!(database(owner.clone(), app.clone(), ci, false), Ok(None), "{ci:?}");
        }
    }
    assert!(database(url(), url(), Some("true"), false).unwrap().is_some());
}

#[tokio::test]
async fn the_postgres_store_keeps_parishes_and_templates() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let owner_config: tokio_postgres::Config = owner.parse().unwrap();
    migrate(&owner_config).await.unwrap(); // applying again is a no-op
    let s = Pg::new(app_url.parse().unwrap()).unwrap();
    assert!(!s.ready().await, "not ready before its migrations have run");
    s.migrate(&owner_config).await.unwrap();
    assert!(s.ready().await);
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (a, b) = (format!("a-{tag}"), format!("b-{tag}"));
    s.upsert_user(&a, "a@example.org", "Ann").await.unwrap();
    s.upsert_user(&b, "b@example.org", "Bea").await.unwrap();
    s.upsert_user(&a, "a@example.org", "Ann B").await.unwrap();
    let p = s.create_parish(&a, "St Brigid's").await.unwrap();
    assert_eq!(s.parishes_created(&a).await.unwrap(), 1);
    assert_eq!(s.role(&a, p.id).await.unwrap(), Some(Role::Admin));
    assert_eq!(s.role(&b, p.id).await.unwrap(), None);

    let now = 1_900_000_000;
    let hash = |n: u8| {
        let mut h = [n; 32];
        h[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        h
    };
    let (h7, h8, h9) = (hash(7), hash(8), hash(9));
    s.create_invite(p.id, &a, h7, now + 100, 1).await.unwrap();
    assert!(matches!(s.accept_invite(h7, &b, now + 200).await, Err(InviteError::Gone)), "expired");
    assert_eq!(s.accept_invite(h7, &b, now).await.unwrap().role, Role::Member);
    assert!(matches!(s.accept_invite(h7, &a, now).await, Err(InviteError::Gone)), "used up");
    assert_eq!(s.memberships(&b).await.unwrap()[0].name, "St Brigid's");

    let id = s.put_template(p.id, &b, "Bulletin", b"one", now, true).await.unwrap().id().unwrap();
    assert_eq!(s.put_template(p.id, &a, "Bulletin", b"two!", now + 5, true).await.unwrap().id().unwrap(), id, "same name replaces");
    assert_eq!(s.put_template(p.id, "someone-else", "Bulletin", b"no", now + 6, false).await.unwrap(), Saved::NotTheirs, "not theirs");
    let list = s.templates(p.id).await.unwrap();
    assert_eq!(list[0].saved_by_sub, a);
    assert_eq!((list.len(), list[0].saved_by.as_str(), list[0].size, list[0].updated), (1, "Ann B", 4, now + 5));
    let t = s.template(id).await.unwrap().unwrap();
    assert_eq!((t.parish, t.document.as_slice(), t.saved_by_sub.as_str()), (p.id, b"two!".as_slice(), a.as_str()));
    assert!(!s.delete_template(id, &b, false).await.unwrap(), "not the last to save it");
    assert!(s.delete_template(id, &a, false).await.unwrap());
    assert!(s.template(id).await.unwrap().is_none());
    assert!(!s.delete_template(id, &a, true).await.unwrap(), "already gone");
    s.leave(&b, p.id).await.unwrap();
    assert!(s.memberships(&b).await.unwrap().is_empty());

    // Only an admin of the parish may invite, and a refused invite leaves no row behind.
    let c = format!("c-{tag}");
    s.upsert_user(&c, "c@example.org", "Cy").await.unwrap();
    s.create_invite(p.id, &a, h9, now + 100, 1).await.unwrap();
    assert_eq!(s.accept_invite(h9, &c, now).await.unwrap().role, Role::Member);
    assert!(matches!(s.create_invite(p.id, &c, h8, now + 100, 1).await, Err(Guarded::Refused)), "a member who is not an admin");
    assert!(matches!(s.create_invite(p.id, &b, h8, now + 100, 1).await, Err(Guarded::Refused)), "left member");
    let d = format!("d-{tag}");
    s.upsert_user(&d, "d@example.org", "Di").await.unwrap();
    assert!(matches!(s.create_invite(p.id, &d, h8, now + 100, 1).await, Err(Guarded::Refused)), "outsider");
    assert!(matches!(s.accept_invite(h8, &d, now).await, Err(InviteError::Gone)), "no invite row was made");

    // The only admin cannot leave (the API has no way to promote a second admin yet).
    assert!(matches!(s.leave(&a, p.id).await, Err(Guarded::Refused)), "only admin");
    assert_eq!(s.role(&a, p.id).await.unwrap(), Some(Role::Admin));

    // The service's role reads and writes rows, nothing more.
    let (client, conn) = tokio_postgres::connect(&app_url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    assert!(client.batch_execute("create table nope (x int)").await.is_err());
    assert!(client.batch_execute("drop table templates").await.is_err());
}

/// #93: names that are emails, stored before the fix, are blanked by migration 0002; real names stay.
#[tokio::test]
async fn migration_0002_blanks_an_email_stored_as_a_name() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = Pg::new(app_url.parse().unwrap()).unwrap();
    let sub = format!("m-{}", uuid::Uuid::new_v4().simple());
    s.upsert_user(&sub, "m@example.org", "m@example.org").await.unwrap();
    let p = s.create_parish(&sub, "St Brigid's").await.unwrap();
    s.put_template(p.id, &sub, "Bulletin", b"one", 1_900_000_000, true).await.unwrap().id().unwrap();
    let (client, conn) = tokio_postgres::connect(&owner, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    client.batch_execute(include_str!("../migrations/0002_no_email_as_name.sql")).await.unwrap();
    let stored = client.query_one("select name from users where sub = $1", &[&sub]).await.unwrap();
    assert_eq!(stored.get::<_, String>(0), "");
    // An older image writes the email again after the migration: the list still never returns it.
    s.upsert_user(&sub, "m@example.org", "m@example.org").await.unwrap();
    assert_eq!(s.templates(p.id).await.unwrap()[0].saved_by, "");
}

/// A connection as the schema's owner, for what the API cannot do (such as making a second admin).
async fn as_owner(url: &str) -> tokio_postgres::Client {
    let (client, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    client
}

/// A person and the parish they started.
async fn founder(s: &Pg, who: &str) -> (String, uuid::Uuid) {
    let sub = format!("{who}-{}", uuid::Uuid::new_v4().simple());
    s.upsert_user(&sub, "", who).await.unwrap();
    let p = s.create_parish(&sub, "St Brigid's").await.unwrap();
    (sub, p.id)
}

fn new_hash() -> [u8; 32] {
    let mut h = [0; 32];
    h[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    h
}

/// Without the row lock both would see two admins, both would go, and nobody could run the parish.
#[tokio::test(flavor = "multi_thread")]
async fn two_admins_leaving_at_once_leave_one_behind() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let db = as_owner(&owner).await;
    for round in 0..10 {
        let (a, p) = founder(&s, "a").await;
        let b = format!("b-{}", uuid::Uuid::new_v4().simple());
        s.upsert_user(&b, "", "Bea").await.unwrap();
        db.execute("insert into memberships (parish_id, sub, role) values ($1, $2, 'admin')", &[&p, &b]).await.unwrap();
        let leave = |who: String| {
            let s = s.clone();
            tokio::spawn(async move { s.leave(&who, p).await })
        };
        let (one, two) = (leave(a.clone()), leave(b.clone()));
        let (one, two) = (one.await.unwrap(), two.await.unwrap());
        let refused = [&one, &two].into_iter().filter(|r| matches!(r, Err(Guarded::Refused))).count();
        assert_eq!((refused, one.is_ok() || two.is_ok()), (1, true), "round {round}: {one:?} {two:?}");
        let left = [s.role(&a, p).await.unwrap(), s.role(&b, p).await.unwrap()];
        assert_eq!(left.iter().flatten().collect::<Vec<_>>(), [&Role::Admin], "round {round}");
    }
}

/// The last use of an invite lets one person in, however many arrive together.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_use_of_an_invite_lets_one_person_in() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let (a, p) = founder(&s, "a").await;
    let hash = new_hash();
    s.create_invite(p, &a, hash, 2_000, 1).await.unwrap();
    let mut tries = Vec::new();
    for i in 0..6 {
        let sub = format!("g{i}-{}", uuid::Uuid::new_v4().simple());
        s.upsert_user(&sub, "", "Guest").await.unwrap();
        let s = s.clone();
        tries.push(tokio::spawn(async move { (s.accept_invite(hash, &sub, 1_000).await, sub) }));
    }
    let (mut joined, mut members) = (0, 0);
    for t in tries {
        let (r, sub) = t.await.unwrap();
        assert!(matches!(r, Ok(_) | Err(InviteError::Gone)), "{r:?}");
        joined += usize::from(r.is_ok());
        members += usize::from(s.role(&sub, p).await.unwrap().is_some());
    }
    assert_eq!((joined, members), (1, 1));
}

#[tokio::test]
async fn an_admin_who_opens_an_invite_stays_an_admin() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = Pg::new(app_url.parse().unwrap()).unwrap();
    let (a, p) = founder(&s, "a").await;
    let hash = new_hash();
    s.create_invite(p, &a, hash, 2_000, 1).await.unwrap();
    assert_eq!(s.accept_invite(hash, &a, 1_000).await.unwrap().role, Role::Admin);
    assert_eq!(s.role(&a, p).await.unwrap(), Some(Role::Admin));
}

/// The error names the rule that was broken, never the person or the row (it goes to the log), and a
/// parish that fails half way is not left behind.
#[tokio::test]
async fn a_refused_write_says_why_without_the_row_and_leaves_nothing() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = Pg::new(app_url.parse().unwrap()).unwrap();
    let (a, p) = founder(&s, "a").await;
    let stranger = format!("stranger-{}", uuid::Uuid::new_v4().simple());

    let long = "Private".repeat(30);
    let failed = |r: Result<Membership, Guarded>| match r {
        Err(Guarded::Store(e)) => e,
        other => panic!("not a store failure: {other:?}"),
    };
    let e = failed(s.create_parish(&a, &long).await);
    assert!(e.starts_with("23514: "), "a check violation: {e}");
    assert!(!e.contains("Private"), "{e}");
    assert_eq!(s.parishes_created(&a).await.unwrap(), 1);

    let e = failed(s.create_parish(&stranger, "St Brigid's").await);
    assert!(e.starts_with("23503: ") && !e.contains(&stranger), "a foreign key violation: {e}");
    assert_eq!(s.parishes_created(&stranger).await.unwrap(), 0);
    let e = s.put_template(p, &stranger, "Bulletin", b"x", 1, true).await.unwrap_err();
    assert!(e.starts_with("23503: ") && !e.contains(&stranger), "{e}");
    assert!(s.templates(p).await.unwrap().is_empty());

    // The join fails for someone never recorded, and the invite keeps the use it had.
    let hash = new_hash();
    s.create_invite(p, &a, hash, 2_000, 1).await.unwrap();
    let e = s.accept_invite(hash, &stranger, 1_000).await;
    assert!(matches!(&e, Err(InviteError::Store(m)) if m.starts_with("23503: ")), "{e:?}");
    let (b, _) = founder(&s, "b").await;
    assert_eq!(s.accept_invite(hash, &b, 1_000).await.unwrap().role, Role::Member);
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_arriving_together_cannot_pass_the_template_limit() {
    let Some((owner, app_url)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let (a, p) = founder(&s, "a").await;
    for i in 0..TEMPLATES_PER_PARISH - 1 {
        s.put_template(p, &a, &format!("t{i}"), b"x", 1, true).await.unwrap().id().unwrap();
    }
    let tries: Vec<_> = (0..6)
        .map(|i| {
            let (s, a) = (s.clone(), a.clone());
            tokio::spawn(async move { s.put_template(p, &a, &format!("new{i}"), b"x", 1, true).await.unwrap() })
        })
        .collect();
    let (mut saved, mut full) = (0, 0);
    for t in tries {
        match t.await.unwrap() {
            Saved::As(_) => saved += 1,
            Saved::Full => full += 1,
            Saved::NotTheirs | Saved::OverQuota => panic!("every name is new and small"),
        }
    }
    assert_eq!((saved, full), (1, 5));
    assert_eq!(s.templates(p).await.unwrap().len(), TEMPLATES_PER_PARISH);
    // A full parish can still replace what it has.
    assert!(matches!(s.put_template(p, &a, "t0", b"y", 2, true).await.unwrap(), Saved::As(_)));
}

#[tokio::test]
async fn people_and_invite_links_are_managed_and_the_limits_hold_in_the_database() {
    let Some((owner, app_url)) = urls() else { return };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let (admin, p) = founder(&s, "a").await;
    let bob = format!("bob-{}", uuid::Uuid::new_v4().simple());
    s.upsert_user(&bob, "bob@example.org", "Bob").await.unwrap();
    let now = 1_000_000_000;
    let hash = new_hash();
    s.create_invite(p, &admin, hash, now + 100, 3).await.unwrap();
    assert_eq!(s.invite_parish(hash, now).await.unwrap().as_deref(), Some("St Brigid's"));
    assert_eq!(s.invite_parish(hash, now + 100).await.unwrap(), None, "expired");
    s.accept_invite(hash, &bob, now).await.unwrap();
    let people = s.members(p).await.unwrap();
    assert_eq!(people.iter().map(|m| (m.sub.as_str(), m.role)).collect::<Vec<_>>(), [(admin.as_str(), Role::Admin), (bob.as_str(), Role::Member)]);
    let links = s.invites(p, now).await.unwrap();
    assert_eq!(links.iter().map(|i| (i.hash.clone(), i.expires, i.uses_left)).collect::<Vec<_>>(), [(hash.to_vec(), now + 100, 2)]);

    assert!(matches!(s.remove_member(&bob, p, &admin).await, Err(Guarded::Refused)), "a member removes nobody");
    assert!(matches!(s.remove_member(&admin, p, &admin).await, Err(Guarded::Refused)), "an admin is not removed");
    s.remove_member(&admin, p, &bob).await.unwrap();
    assert_eq!(s.role(&bob, p).await.unwrap(), None);
    assert!(s.invites(p, now).await.unwrap().is_empty(), "removing someone ends the links");

    let other = new_hash();
    s.create_invite(p, &admin, other, now + 100, 3).await.unwrap();
    assert!(!s.revoke_invite(uuid::Uuid::new_v4(), &other).await.unwrap(), "not that parish's");
    assert!(s.revoke_invite(p, &other).await.unwrap());
    assert!(!s.revoke_invite(p, &other).await.unwrap());

    // Parishes per person, when the requests arrive at once.
    let tries: Vec<_> = (0..8)
        .map(|_| {
            let (s, admin) = (s.clone(), admin.clone());
            tokio::spawn(async move { s.create_parish(&admin, "More").await })
        })
        .collect();
    let mut started = Vec::new();
    for t in tries {
        started.push(t.await.unwrap());
    }
    assert_eq!(started.iter().filter(|r| r.is_ok()).count(), 4, "one was started already");
    assert!(started.iter().all(|r| matches!(r, Ok(_) | Err(Guarded::Refused))));
}

#[tokio::test]
async fn one_accounts_templates_have_a_quota_across_parishes() {
    let Some((owner, app_url)) = urls() else { return };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let (a, p) = founder(&s, "a").await;
    let q = s.create_parish(&a, "Second").await.unwrap().id;
    let big = vec![0u8; 8 * 1024 * 1024];
    for i in 0..25 {
        let saved = s.put_template(if i % 2 == 0 { p } else { q }, &a, &format!("t{i}"), &big, 1, true).await.unwrap();
        assert!(matches!(saved, Saved::As(_)), "{i}: {saved:?}");
    }
    assert_eq!(s.put_template(q, &a, "one more", &big, 2, true).await.unwrap(), Saved::OverQuota);
    assert!(s.templates(q).await.unwrap().iter().all(|t| t.name != "one more"));
    assert!(matches!(s.put_template(p, &a, "t0", &big, 3, true).await.unwrap(), Saved::As(_)), "replacing is not adding");
}

/// Someone being removed who opens their link at the same moment must still end up outside, and
/// neither request may fail on the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_and_a_rejoin_at_once_leave_the_person_outside() {
    let Some((owner, app_url)) = urls() else { return };
    set_up(&owner, &app_url).await;
    let s = std::sync::Arc::new(Pg::new(app_url.parse().unwrap()).unwrap());
    let (admin, p) = founder(&s, "a").await;
    for round in 0..60 {
        let bob = format!("bob{round}-{}", uuid::Uuid::new_v4().simple());
        s.upsert_user(&bob, "", "Bob").await.unwrap();
        let hash = new_hash();
        s.create_invite(p, &admin, hash, 2_000_000_000, 5).await.unwrap();
        s.accept_invite(hash, &bob, 1_000_000_000).await.unwrap();
        let (s1, b1) = (s.clone(), bob.clone());
        let rejoin = tokio::spawn(async move { s1.accept_invite(hash, &b1, 1_000_000_000).await });
        let (s2, a2, b2) = (s.clone(), admin.clone(), bob.clone());
        let remove = tokio::spawn(async move { s2.remove_member(&a2, p, &b2).await });
        let (rejoin, remove) = (rejoin.await.unwrap(), remove.await.unwrap());
        assert!(remove.is_ok(), "round {round}: {remove:?}");
        assert!(!matches!(rejoin, Err(InviteError::Store(_))), "round {round}: {rejoin:?}");
        assert_eq!(s.role(&bob, p).await.unwrap(), None, "round {round}");
    }
}
