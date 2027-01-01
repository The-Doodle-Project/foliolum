//! A save or a delete that lands between a handler's reads and its write. [`Racing`] is the in-memory
//! store with a second person who acts just after such a read.
mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use common::{app_on, call, who};
use foliolum_api::limits;
use foliolum_api::proofread::Relay;
use foliolum_api::store::{Guarded, Invite, InviteError, Member, Membership, Memory, Result, Role, Saved, Store, Template, TemplateInfo};
use serde_json::json;
use uuid::Uuid;

#[derive(Default)]
struct Racing {
    inner: Memory,
    /// An admin saves over a template just after it is next read.
    replace_on_read: AtomicBool,
    /// Someone else saves a new template just after the list is next read.
    save_on_list: AtomicBool,
}

impl Store for Racing {
    async fn upsert_user(&self, sub: &str, email: &str, name: &str) -> Result<()> {
        self.inner.upsert_user(sub, email, name).await
    }
    async fn memberships(&self, sub: &str) -> Result<Vec<Membership>> {
        self.inner.memberships(sub).await
    }
    async fn role(&self, sub: &str, parish: Uuid) -> Result<Option<Role>> {
        self.inner.role(sub, parish).await
    }
    async fn parishes_created(&self, sub: &str) -> Result<i64> {
        self.inner.parishes_created(sub).await
    }
    async fn create_parish(&self, sub: &str, name: &str) -> std::result::Result<Membership, Guarded> {
        self.inner.create_parish(sub, name).await
    }
    async fn members(&self, parish: Uuid) -> Result<Vec<Member>> {
        self.inner.members(parish).await
    }
    async fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> std::result::Result<(), Guarded> {
        self.inner.remove_member(admin, parish, sub).await
    }
    async fn invites(&self, parish: Uuid, now: i64) -> Result<Vec<Invite>> {
        self.inner.invites(parish, now).await
    }
    async fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> Result<bool> {
        self.inner.revoke_invite(parish, hash).await
    }
    async fn invite_parish(&self, hash: [u8; 32], now: i64) -> Result<Option<String>> {
        self.inner.invite_parish(hash, now).await
    }
    async fn create_invite(&self, parish: Uuid, sub: &str, hash: [u8; 32], expires: i64, uses: i32) -> std::result::Result<(), Guarded> {
        self.inner.create_invite(parish, sub, hash, expires, uses).await
    }
    async fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> std::result::Result<Membership, InviteError> {
        self.inner.accept_invite(hash, sub, now).await
    }
    async fn leave(&self, sub: &str, parish: Uuid) -> std::result::Result<(), Guarded> {
        self.inner.leave(sub, parish).await
    }
    async fn templates(&self, parish: Uuid) -> Result<Vec<TemplateInfo>> {
        let before = self.inner.templates(parish).await;
        if self.save_on_list.swap(false, Ordering::SeqCst) {
            self.inner.put_template(parish, "admin", "Raced in", b"x", 1, true).await?;
        }
        before
    }
    async fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> Result<Saved> {
        self.inner.put_template(parish, sub, name, document, now, any).await
    }
    async fn template(&self, id: Uuid) -> Result<Option<Template>> {
        let before = self.inner.template(id).await?;
        if let Some(t) = &before
            && self.replace_on_read.swap(false, Ordering::SeqCst)
        {
            self.inner.put_template(t.parish, "admin", &t.name, b"the admin's", 2, true).await?;
        }
        Ok(before)
    }
    async fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> Result<bool> {
        self.inner.delete_template(id, sub, any).await
    }
    async fn ready(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn a_member_cannot_delete_a_version_saved_while_they_were_deleting() {
    let (app, r) = app_on(Racing::default(), None::<Relay>);
    let parish = app.store.inner.create_parish("admin", "P").await.unwrap().id;
    app.store.inner.create_invite(parish, "admin", [1; 32], i64::MAX, 1).await.unwrap();
    app.store.inner.accept_invite([1; 32], "member", 0).await.unwrap();
    let id = app.store.inner.put_template(parish, "member", "Bulletin", b"mine", 1, true).await.unwrap().id().unwrap();
    app.store.replace_on_read.store(true, Ordering::SeqCst);
    let (status, _) = call(&r, "DELETE", &format!("/api/templates/{id}"), Some(&who("member")), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(app.store.inner.template(id).await.unwrap().unwrap().document, b"the admin's");
}

#[tokio::test]
async fn a_save_that_lands_meanwhile_counts_toward_the_limit() {
    let (app, r) = app_on(Racing::default(), None::<Relay>);
    let parish = app.store.inner.create_parish("admin", "P").await.unwrap().id;
    for i in 0..limits::TEMPLATES_PER_PARISH - 1 {
        app.store.inner.put_template(parish, "admin", &format!("t{i}"), b"x", 1, true).await.unwrap();
    }
    app.store.save_on_list.store(true, Ordering::SeqCst);
    let path = format!("/api/parishes/{parish}/templates");
    for name in ["One", "Two"] {
        call(&r, "POST", &path, Some(&who("admin")), Some(json!({"name": name, "document": "eA=="}))).await;
    }
    assert_eq!(app.store.inner.templates(parish).await.unwrap().len(), limits::TEMPLATES_PER_PARISH);
}
