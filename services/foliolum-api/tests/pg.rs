//! The Postgres store against a real database made by deploy/doodlessd/db-init/01-roles.sh.
//! Skipped unless FOLIOLUM_TEST_OWNER_URL and FOLIOLUM_TEST_APP_URL are set (see README.md).
//! With FOLIOLUM_TEST_ADMIN_URL (a superuser, as CI's Postgres service) the test makes the two roles
//! itself, with the grants of db-init/01-roles.sh (not its connection limits), so no psql is needed. The admin URL must
//! name the same database as the owner URL. The foliolum-api coverage floor assumes this test ran, so a coverage run
//! without the three URLs measures lower and a ratchet must only be taken from CI.
use foliolum_api::pg::{Pg, migrate};
use foliolum_api::store::{Guarded, InviteError, Role, Store};

fn urls() -> Option<(String, String)> {
    Some((std::env::var("FOLIOLUM_TEST_OWNER_URL").ok()?, std::env::var("FOLIOLUM_TEST_APP_URL").ok()?))
}

/// The roles and schema grants of db-init/01-roles.sh, made over a superuser connection. Idempotent.
async fn make_roles(admin_url: &str, owner: &str, app: &str) {
    let (owner, app): (tokio_postgres::Config, tokio_postgres::Config) = (owner.parse().unwrap(), app.parse().unwrap());
    let db = owner.get_dbname().unwrap().to_string();
    let pw = |c: &tokio_postgres::Config| String::from_utf8(c.get_password().unwrap().to_vec()).unwrap();
    let (o, a) = (owner.get_user().unwrap(), app.get_user().unwrap());
    let (client, conn) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    let sql = format!(
        "do $$ begin
           if not exists (select from pg_roles where rolname = '{o}') then create role {o} login password '{op}'; end if;
           if not exists (select from pg_roles where rolname = '{a}') then create role {a} login password '{ap}'; end if;
         end $$;
         alter database {db} owner to {o};
         revoke connect on database {db} from public;
         grant connect on database {db} to {o}, {a};
         revoke all on schema public from public;
         alter schema public owner to {o};
         grant usage on schema public to {a};",
        op = pw(&owner),
        ap = pw(&app)
    );
    client.batch_execute(&sql).await.unwrap();
}

/// The roles (when an admin URL is given) and the schema. One test at a time: the tests share a database.
async fn set_up(owner: &str, app: &str) {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _held = LOCK.lock().await;
    if let Ok(admin) = std::env::var("FOLIOLUM_TEST_ADMIN_URL") {
        make_roles(&admin, owner, app).await;
    }
    migrate(&owner.parse().unwrap()).await.unwrap();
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

    let id = s.put_template(p.id, &b, "Bulletin", b"one", now, true).await.unwrap().unwrap();
    assert_eq!(s.put_template(p.id, &a, "Bulletin", b"two!", now + 5, true).await.unwrap().unwrap(), id, "same name replaces");
    assert_eq!(s.put_template(p.id, "someone-else", "Bulletin", b"no", now + 6, false).await.unwrap(), None, "not theirs");
    let list = s.templates(p.id).await.unwrap();
    assert_eq!(list[0].saved_by_sub, a);
    assert_eq!((list.len(), list[0].saved_by.as_str(), list[0].size, list[0].updated), (1, "Ann B", 4, now + 5));
    let t = s.template(id).await.unwrap().unwrap();
    assert_eq!((t.parish, t.document.as_slice(), t.saved_by_sub.as_str()), (p.id, b"two!".as_slice(), a.as_str()));
    s.delete_template(id).await.unwrap();
    assert!(s.template(id).await.unwrap().is_none());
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
    s.put_template(p.id, &sub, "Bulletin", b"one", 1_900_000_000, true).await.unwrap().unwrap();
    let (client, conn) = tokio_postgres::connect(&owner, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    client.batch_execute(include_str!("../migrations/0002_no_email_as_name.sql")).await.unwrap();
    let stored = client.query_one("select name from users where sub = $1", &[&sub]).await.unwrap();
    assert_eq!(stored.get::<_, String>(0), "");
    // An older image writes the email again after the migration: the list still never returns it.
    s.upsert_user(&sub, "m@example.org", "m@example.org").await.unwrap();
    assert_eq!(s.templates(p.id).await.unwrap()[0].saved_by, "");
}
