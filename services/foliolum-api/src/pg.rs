//! The [`Store`] in Postgres. The service runs as the least-privilege `foliolum_app` role; the
//! schema is made by `foliolum_owner` ([`migrate`]), which the stack's db-init/01-roles.sh creates.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use tokio_postgres::NoTls;
use uuid::Uuid;

use crate::limits::{ACCOUNT_BYTES, PARISHES_PER_PERSON, TEMPLATES_PER_PARISH};
use crate::store::{Guarded, Invite, InviteError, Member, Membership, Result, Role, Saved, Store, Template, TemplateInfo};

const MIGRATIONS: &[(&str, &str)] =
    &[("0001_init", include_str!("../migrations/0001_init.sql")), ("0002_no_email_as_name", include_str!("../migrations/0002_no_email_as_name.sql"))];

trait Detail {
    fn detail(&self) -> String;
}
impl Detail for tokio_postgres::Error {
    // "db error" alone says nothing; the server's message says what went wrong (never row data).
    fn detail(&self) -> String {
        match self.as_db_error() {
            Some(db) => format!("{}: {}", db.code().code(), db.message()),
            None => self.to_string(),
        }
    }
}
impl Detail for deadpool_postgres::PoolError {
    fn detail(&self) -> String {
        match self {
            deadpool_postgres::PoolError::Backend(e) => e.detail(),
            e => e.to_string(),
        }
    }
}
impl Detail for deadpool_postgres::BuildError {
    fn detail(&self) -> String {
        self.to_string()
    }
}

fn err(e: impl Detail) -> String {
    e.detail()
}

/// Applies the migrations not yet applied, as the owner role.
pub async fn migrate(config: &tokio_postgres::Config) -> Result<()> {
    let (client, conn) = config.connect(NoTls).await.map_err(err)?;
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            tracing::warn!("migration connection: {e}");
        }
    });
    client
        .batch_execute("create table if not exists schema_migrations (name text primary key, applied_at timestamptz not null default now())")
        .await
        .map_err(err)?;
    for (name, sql) in MIGRATIONS {
        apply(&client, name, sql).await?;
    }
    Ok(())
}

/// Applies one migration and records it, in one transaction, unless it is recorded already.
async fn apply(client: &tokio_postgres::Client, name: &str, sql: &str) -> Result<()> {
    if client.query_opt("select 1 from schema_migrations where name = $1", &[&name]).await.map_err(err)?.is_some() {
        return Ok(());
    }
    client.batch_execute(&format!("begin; {sql}; insert into schema_migrations (name) values ('{name}'); commit;")).await.map_err(err)?;
    tracing::info!("applied migration {name}");
    Ok(())
}

/// Connection settings from parts, so a password needs no URL escaping.
pub fn config(host: &str, db: &str, user: &str, password: &str) -> tokio_postgres::Config {
    let mut c = tokio_postgres::Config::new();
    c.host(host)
        .port(5432)
        .dbname(db)
        .user(user)
        .password(password)
        .application_name("foliolum-api")
        .connect_timeout(std::time::Duration::from_secs(10));
    c
}

/// The pool, and whether [`Pg::migrate`] has succeeded. Clones share both.
#[derive(Clone)]
pub struct Pg(Pool, Arc<AtomicBool>);

impl Pg {
    pub fn new(config: tokio_postgres::Config) -> Result<Pg> {
        let manager = Manager::from_config(config, NoTls, ManagerConfig { recycling_method: RecyclingMethod::Fast });
        Ok(Pg(Pool::builder(manager).max_size(8).build().map_err(err)?, Arc::default()))
    }

    /// [`migrate`], after which the store may report ready. It stays so: a later database fault shows
    /// in the query `ready` makes, not here.
    pub async fn migrate(&self, owner: &tokio_postgres::Config) -> Result<()> {
        migrate(owner).await?;
        self.1.store(true, Ordering::Release);
        Ok(())
    }

    async fn client(&self) -> Result<deadpool_postgres::Object> {
        self.0.get().await.map_err(err)
    }
}

/// The bytes `sub` keeps in templates other than this one. Locked for the person, always after the
/// parish's lock, so their saves in two parishes cannot both take the last of the quota.
async fn account_bytes_elsewhere(tx: &deadpool_postgres::Transaction<'_>, sub: &str, parish: Uuid, name: &str) -> Result<u64> {
    let detail = |e: tokio_postgres::Error| e.detail();
    tx.execute("select pg_advisory_xact_lock(hashtextextended($1::text, 2))", &[&sub]).await.map_err(detail)?;
    let sql = "select coalesce(sum(length(document)), 0)::bigint from templates where saved_by = $1 and not (parish_id = $2 and name = $3)";
    let kept: i64 = tx.query_one(sql, &[&sub, &parish, &name]).await.map_err(detail)?.get(0);
    Ok(kept as u64)
}

fn role(s: &str) -> Role {
    Role::parse(s).unwrap_or(Role::Member)
}

impl Store for Pg {
    async fn upsert_user(&self, sub: &str, email: &str, name: &str) -> Result<()> {
        self.client()
            .await?
            .execute(
                "insert into users (sub, email, name) values ($1, $2, $3)
                 on conflict (sub) do update set email = excluded.email, name = excluded.name, seen_at = now()",
                &[&sub, &email, &name],
            )
            .await
            .map_err(err)?;
        Ok(())
    }

    async fn memberships(&self, sub: &str) -> Result<Vec<Membership>> {
        let rows = self
            .client()
            .await?
            .query("select p.id, p.name, m.role from memberships m join parishes p on p.id = m.parish_id where m.sub = $1 order by p.name", &[&sub])
            .await
            .map_err(err)?;
        Ok(rows.iter().map(|r| Membership { id: r.get(0), name: r.get(1), role: role(r.get(2)) }).collect())
    }

    async fn role(&self, sub: &str, parish: Uuid) -> Result<Option<Role>> {
        let row =
            self.client().await?.query_opt("select role from memberships where parish_id = $1 and sub = $2", &[&parish, &sub]).await.map_err(err)?;
        Ok(row.map(|r| role(r.get(0))))
    }

    async fn parishes_created(&self, sub: &str) -> Result<i64> {
        let row = self.client().await?.query_one("select count(*) from parishes where created_by = $1", &[&sub]).await.map_err(err)?;
        Ok(row.get(0))
    }

    async fn create_parish(&self, sub: &str, name: &str) -> std::result::Result<Membership, Guarded> {
        let store = |e: tokio_postgres::Error| Guarded::Store(e.detail());
        let id = Uuid::new_v4();
        let mut client = self.client().await.map_err(Guarded::Store)?;
        let tx = client.transaction().await.map_err(store)?;
        // One at a time per person, so two cannot both take the last place.
        tx.execute("select pg_advisory_xact_lock(hashtextextended($1::text, 1))", &[&sub]).await.map_err(store)?;
        let started: i64 = tx.query_one("select count(*) from parishes where created_by = $1", &[&sub]).await.map_err(store)?.get(0);
        if started >= PARISHES_PER_PERSON {
            return Err(Guarded::Refused);
        }
        tx.execute("insert into parishes (id, name, created_by) values ($1, $2, $3)", &[&id, &name, &sub]).await.map_err(store)?;
        tx.execute("insert into memberships (parish_id, sub, role) values ($1, $2, 'admin')", &[&id, &sub]).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(Membership { id, name: name.into(), role: Role::Admin })
    }

    async fn members(&self, parish: Uuid) -> Result<Vec<Member>> {
        let sql = "select m.sub, case when u.name like '%@%' then '' else u.name end as shown, m.role
                   from memberships m join users u on u.sub = m.sub where m.parish_id = $1
                   order by m.role <> 'admin', shown, m.sub";
        let rows = self.client().await?.query(sql, &[&parish]).await.map_err(err)?;
        Ok(rows.iter().map(|r| Member { sub: r.get(0), name: r.get(1), role: role(r.get(2)) }).collect())
    }

    async fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> std::result::Result<(), Guarded> {
        let store = |e: tokio_postgres::Error| Guarded::Store(e.detail());
        let mut client = self.client().await.map_err(Guarded::Store)?;
        let tx = client.transaction().await.map_err(store)?;
        let admins = tx
            .query("select sub from memberships where parish_id = $1 and role = 'admin' order by sub for update", &[&parish])
            .await
            .map_err(store)?;
        let is_admin = |who: &str| admins.iter().any(|r| r.get::<_, String>(0) == who);
        if !is_admin(admin) || is_admin(sub) {
            return Err(Guarded::Refused);
        }
        // The links go first: a join in flight holds its link's row and then writes the membership, so
        // this takes the two in the same order, and waits for it or makes it find the link gone.
        let there = "delete from invites where parish_id = $1 and exists (select 1 from memberships where parish_id = $1 and sub = $2)";
        tx.execute(there, &[&parish, &sub]).await.map_err(store)?;
        tx.execute("delete from memberships where parish_id = $1 and sub = $2", &[&parish, &sub]).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(())
    }

    async fn invites(&self, parish: Uuid, now: i64) -> Result<Vec<Invite>> {
        let sql = "select token_hash, extract(epoch from expires_at)::bigint, uses_left from invites
                   where parish_id = $1 and expires_at > to_timestamp($2::bigint) and uses_left > 0 order by expires_at, token_hash";
        let rows = self.client().await?.query(sql, &[&parish, &now]).await.map_err(err)?;
        Ok(rows.iter().map(|r| Invite { hash: r.get(0), expires: r.get(1), uses_left: r.get(2) }).collect())
    }

    async fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> Result<bool> {
        let sql = "delete from invites where parish_id = $1 and token_hash = $2";
        Ok(self.client().await?.execute(sql, &[&parish, &hash]).await.map_err(err)? > 0)
    }

    async fn invite_parish(&self, hash: [u8; 32], now: i64) -> Result<Option<String>> {
        let sql = "select p.name from invites i join parishes p on p.id = i.parish_id
                   where i.token_hash = $1 and i.expires_at > to_timestamp($2::bigint) and i.uses_left > 0";
        let row = self.client().await?.query_opt(sql, &[&hash.as_slice(), &now]).await.map_err(err)?;
        Ok(row.map(|r| r.get(0)))
    }

    async fn create_invite(&self, parish: Uuid, sub: &str, hash: [u8; 32], expires: i64, uses: i32) -> std::result::Result<(), Guarded> {
        let client = self.client().await.map_err(Guarded::Store)?;
        // One statement: the invite exists only if the creator is an admin of the parish.
        let made = client
            .execute(
                "insert into invites (token_hash, parish_id, created_by, expires_at, uses_left)
                 select $1::bytea, $2::uuid, $3::text, to_timestamp($4::bigint), $5::integer
                 where exists (select 1 from memberships where parish_id = $2 and sub = $3 and role = 'admin')",
                &[&hash.as_slice(), &parish, &sub, &expires, &uses],
            )
            .await
            .map_err(|e| Guarded::Store(err(e)))?;
        if made == 0 { Err(Guarded::Refused) } else { Ok(()) }
    }

    async fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> std::result::Result<Membership, InviteError> {
        let store = |e: tokio_postgres::Error| InviteError::Store(e.detail());
        let mut client = self.client().await.map_err(InviteError::Store)?;
        let tx = client.transaction().await.map_err(store)?;
        let row = tx
            .query_opt(
                "update invites set uses_left = uses_left - 1
                 where token_hash = $1 and uses_left > 0 and expires_at > to_timestamp($2::bigint)
                 returning parish_id",
                &[&hash.as_slice(), &now],
            )
            .await
            .map_err(store)?;
        let Some(row) = row else { return Err(InviteError::Gone) };
        let parish: Uuid = row.get(0);
        tx.execute("insert into memberships (parish_id, sub, role) values ($1, $2, 'member') on conflict do nothing", &[&parish, &sub])
            .await
            .map_err(store)?;
        let row = tx
            .query_one(
                "select p.name, m.role from memberships m join parishes p on p.id = m.parish_id where m.parish_id = $1 and m.sub = $2",
                &[&parish, &sub],
            )
            .await
            .map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(Membership { id: parish, name: row.get(0), role: role(row.get(1)) })
    }

    async fn leave(&self, sub: &str, parish: Uuid) -> std::result::Result<(), Guarded> {
        let store = |e: tokio_postgres::Error| Guarded::Store(e.detail());
        let mut client = self.client().await.map_err(Guarded::Store)?;
        let tx = client.transaction().await.map_err(store)?;
        // Lock the parish's admin rows so two admins leaving at once cannot both pass the check.
        let admins = tx
            .query("select sub from memberships where parish_id = $1 and role = 'admin' order by sub for update", &[&parish])
            .await
            .map_err(store)?;
        let is_admin = admins.iter().any(|r| r.get::<_, String>(0) == sub);
        if is_admin && admins.len() == 1 {
            tx.rollback().await.map_err(store)?;
            return Err(Guarded::Refused);
        }
        tx.execute("delete from memberships where parish_id = $1 and sub = $2", &[&parish, &sub]).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(())
    }

    async fn templates(&self, parish: Uuid) -> Result<Vec<TemplateInfo>> {
        let rows = self
            .client()
            .await?
            .query(
                "select t.id, t.name, case when u.name like '%@%' then '' else coalesce(u.name, '') end, extract(epoch from t.updated_at)::bigint, length(t.document)::bigint, t.saved_by
                 from templates t left join users u on u.sub = t.saved_by where t.parish_id = $1 order by t.name",
                &[&parish],
            )
            .await
            .map_err(err)?;
        Ok(rows
            .iter()
            .map(|r| TemplateInfo {
                id: r.get(0),
                name: r.get(1),
                saved_by: r.get(2),
                updated: r.get(3),
                size: r.get(4),
                saved_by_sub: r.get(5),
                mine: false,
            })
            .collect())
    }

    async fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> Result<Saved> {
        let detail = |e: tokio_postgres::Error| e.detail();
        let mut client = self.client().await?;
        let tx = client.transaction().await.map_err(detail)?;
        // One save at a time in a parish, so two cannot both take the last place. An advisory lock,
        // because the service's role may not lock the parish's row.
        tx.execute("select pg_advisory_xact_lock(hashtextextended($1::uuid::text, 0))", &[&parish]).await.map_err(detail)?;
        let kept = tx
            .query_one("select count(*), coalesce(bool_or(name = $2), false) from templates where parish_id = $1", &[&parish, &name])
            .await
            .map_err(detail)?;
        if !kept.get::<_, bool>(1) && kept.get::<_, i64>(0) >= TEMPLATES_PER_PARISH as i64 {
            return Ok(Saved::Full);
        }
        let over = account_bytes_elsewhere(&tx, sub, parish, name).await? + document.len() as u64 > ACCOUNT_BYTES;
        let row = tx
            .query_opt(
                "insert into templates (id, parish_id, name, saved_by, updated_at, document) values ($1, $2, $3, $4, to_timestamp($5::bigint), $6)
                 on conflict (parish_id, name) do update set saved_by = excluded.saved_by, updated_at = excluded.updated_at, document = excluded.document
                 where $7 or templates.saved_by = excluded.saved_by
                 returning id",
                &[&Uuid::new_v4(), &parish, &name, &sub, &now, &document, &any],
            )
            .await
            .map_err(detail)?;
        match row {
            None => Ok(Saved::NotTheirs),
            // Dropping the transaction undoes the write.
            Some(_) if over => Ok(Saved::OverQuota),
            Some(r) => {
                tx.commit().await.map_err(detail)?;
                Ok(Saved::As(r.get(0)))
            }
        }
    }

    async fn template(&self, id: Uuid) -> Result<Option<Template>> {
        let row =
            self.client().await?.query_opt("select parish_id, name, saved_by, document from templates where id = $1", &[&id]).await.map_err(err)?;
        Ok(row.map(|r| Template { parish: r.get(0), name: r.get(1), saved_by_sub: r.get(2), document: r.get(3) }))
    }

    async fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> Result<bool> {
        let sql = "delete from templates where id = $1 and ($3 or saved_by = $2)";
        let gone = self.client().await?.execute(sql, &[&id, &sub, &any]).await.map_err(err)?;
        Ok(gone > 0)
    }

    async fn ready(&self) -> bool {
        if !self.1.load(Ordering::Acquire) {
            return false;
        }
        match self.client().await {
            Ok(c) => c.query_one("select 1", &[]).await.is_ok(),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Migrated, and then the database goes away: the flag stays set, so only the query can say so.
    #[tokio::test]
    async fn a_migrated_store_is_not_ready_once_the_database_is_unreachable() {
        let mut nowhere = tokio_postgres::Config::new();
        nowhere.host("127.0.0.1").port(1).dbname("foliolum").user("foliolum_app");
        let s = Pg::new(nowhere).unwrap();
        s.1.store(true, Ordering::Release);
        assert!(!s.ready().await);
    }
}
