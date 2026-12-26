//! The test database: its URLs from the environment, and its roles and schema.
use foliolum_api::pg::migrate;

pub fn urls() -> Option<(String, String)> {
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
pub async fn set_up(owner: &str, app: &str) {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _held = LOCK.lock().await;
    if let Ok(admin) = std::env::var("FOLIOLUM_TEST_ADMIN_URL") {
        make_roles(&admin, owner, app).await;
    }
    migrate(&owner.parse().unwrap()).await.unwrap();
}
