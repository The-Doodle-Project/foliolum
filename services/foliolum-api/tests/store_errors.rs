//! When the store fails, every route answers 500 with the same plain message, never the store's own
//! words, and what was there before is still there.
mod common;

use std::sync::Mutex;

use axum::http::StatusCode;
use common::{app_on, call, who};
use foliolum_api::proofread::Relay;
use foliolum_api::store::{
    Guarded, Invite, InviteError, Member, Membership, Memory, Result as StoreResult, Role, Saved, Store, Template, TemplateInfo,
};
use serde_json::{Value, json};
use uuid::Uuid;

const DETAIL: &str = "57P01: terminating connection of foliolum_app";

/// The in-memory store, with one method that can be told to fail.
#[derive(Default)]
struct Failing {
    inner: Memory,
    broken: Mutex<&'static str>,
}

impl Failing {
    fn break_only(&self, method: &'static str) {
        *self.broken.lock().unwrap() = method;
    }
    fn check(&self, method: &str) -> StoreResult<()> {
        if *self.broken.lock().unwrap() == method { Err(DETAIL.into()) } else { Ok(()) }
    }
}

impl Store for Failing {
    async fn upsert_user(&self, sub: &str, email: &str, name: &str) -> StoreResult<()> {
        self.check("upsert_user")?;
        self.inner.upsert_user(sub, email, name).await
    }
    async fn memberships(&self, sub: &str) -> StoreResult<Vec<Membership>> {
        self.check("memberships")?;
        self.inner.memberships(sub).await
    }
    async fn role(&self, sub: &str, parish: Uuid) -> StoreResult<Option<Role>> {
        self.check("role")?;
        self.inner.role(sub, parish).await
    }
    async fn parishes_created(&self, sub: &str) -> StoreResult<i64> {
        self.check("parishes_created")?;
        self.inner.parishes_created(sub).await
    }
    async fn create_parish(&self, sub: &str, name: &str) -> std::result::Result<Membership, Guarded> {
        self.check("create_parish").map_err(Guarded::Store)?;
        self.inner.create_parish(sub, name).await
    }
    async fn members(&self, parish: Uuid) -> StoreResult<Vec<Member>> {
        self.check("members")?;
        self.inner.members(parish).await
    }
    async fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> std::result::Result<(), Guarded> {
        self.check("remove_member").map_err(Guarded::Store)?;
        self.inner.remove_member(admin, parish, sub).await
    }
    async fn invites(&self, parish: Uuid, now: i64) -> StoreResult<Vec<Invite>> {
        self.check("invites")?;
        self.inner.invites(parish, now).await
    }
    async fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> StoreResult<bool> {
        self.check("revoke_invite")?;
        self.inner.revoke_invite(parish, hash).await
    }
    async fn invite_parish(&self, hash: [u8; 32], now: i64) -> StoreResult<Option<String>> {
        self.check("invite_parish")?;
        self.inner.invite_parish(hash, now).await
    }
    async fn create_invite(&self, parish: Uuid, sub: &str, hash: [u8; 32], expires: i64, uses: i32) -> Result<(), Guarded> {
        self.check("create_invite").map_err(Guarded::Store)?;
        // The caller stopped being an admin between the handler's check and the write.
        self.check("admin_just_left").map_err(|_| Guarded::Refused)?;
        self.inner.create_invite(parish, sub, hash, expires, uses).await
    }
    async fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> Result<Membership, InviteError> {
        self.check("accept_invite").map_err(InviteError::Store)?;
        self.inner.accept_invite(hash, sub, now).await
    }
    async fn leave(&self, sub: &str, parish: Uuid) -> Result<(), Guarded> {
        self.check("leave").map_err(Guarded::Store)?;
        self.inner.leave(sub, parish).await
    }
    async fn templates(&self, parish: Uuid) -> StoreResult<Vec<TemplateInfo>> {
        self.check("templates")?;
        self.inner.templates(parish).await
    }
    async fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> StoreResult<Saved> {
        self.check("put_template")?;
        self.inner.put_template(parish, sub, name, document, now, any).await
    }
    async fn template(&self, id: Uuid) -> StoreResult<Option<Template>> {
        self.check("template")?;
        self.inner.template(id).await
    }
    async fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> StoreResult<bool> {
        self.check("delete_template")?;
        self.inner.delete_template(id, sub, any).await
    }
    async fn ready(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn a_failing_store_is_a_plain_500_on_every_route_and_loses_nothing() {
    let (app, r) = app_on(Failing::default(), None::<Relay>);
    let a = who("a");
    let parish = app.store.create_parish("a", "St Brigid's").await.unwrap().id;
    let template = app.store.put_template(parish, "a", "Bulletin", b"one", 7, true).await.unwrap().id().unwrap();
    let (parishes, invites, accept) = ("/api/parishes".to_string(), format!("/api/parishes/{parish}/invites"), "/api/invites/accept".to_string());
    let (list, one, membership) =
        (format!("/api/parishes/{parish}/templates"), format!("/api/templates/{template}"), format!("/api/parishes/{parish}/membership"));
    let (members, member, invite) =
        (format!("/api/parishes/{parish}/members"), format!("/api/parishes/{parish}/members/b"), format!("/api/parishes/{parish}/invites/AAAA"));
    let preview = "/api/invites/preview".to_string();
    let new_parish = Some(json!({"name": "St Example"}));
    let save = Some(json!({"name": "Bulletin", "document": "dHdv"}));
    let cases: Vec<(&'static str, &str, &String, Option<Value>)> = vec![
        ("create_parish", "POST", &parishes, new_parish),
        ("role", "POST", &invites, None),
        ("create_invite", "POST", &invites, None),
        ("accept_invite", "POST", &accept, Some(json!({"token": "t"}))),
        ("role", "DELETE", &membership, None),
        ("leave", "DELETE", &membership, None),
        ("role", "GET", &list, None),
        ("templates", "GET", &list, None),
        ("put_template", "POST", &list, save),
        ("role", "GET", &members, None),
        ("members", "GET", &members, None),
        ("role", "DELETE", &member, None),
        ("remove_member", "DELETE", &member, None),
        ("role", "GET", &invites, None),
        ("invites", "GET", &invites, None),
        ("role", "DELETE", &invite, None),
        ("revoke_invite", "DELETE", &invite, None),
        ("invite_parish", "POST", &preview, Some(json!({"token": "t"}))),
        ("template", "GET", &one, None),
        ("role", "GET", &one, None),
        ("template", "DELETE", &one, None),
        ("role", "DELETE", &one, None),
        ("delete_template", "DELETE", &one, None),
    ];
    let me = "/api/me".to_string();
    let everywhere = cases.iter().map(|(_, m, p, b)| ("upsert_user", *m, *p, b.clone())).chain([("memberships", "GET", &me, None)]);
    for (broken, method, path, body) in everywhere.chain(cases.clone()) {
        app.store.break_only(broken);
        let (s, e) = call(&r, method, path, Some(&a), body).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{method} {path} with {broken} failing: {e}");
        assert_eq!(e, json!({"error": "Something went wrong on our side. Try again in a minute."}), "{method} {path} with {broken} failing");
    }
    app.store.break_only("");
    assert_eq!(app.store.role("a", parish).await.unwrap(), Some(Role::Admin));
    assert_eq!(app.store.parishes_created("a").await.unwrap(), 1);
    assert_eq!(app.store.template(template).await.unwrap().unwrap().document, b"one");
}

#[tokio::test]
async fn an_admin_who_stops_being_one_mid_request_gets_no_invite() {
    let (app, r) = app_on(Failing::default(), None::<Relay>);
    let parish = app.store.create_parish("a", "St Brigid's").await.unwrap().id;
    app.store.break_only("admin_just_left");
    let (s, e) = call(&r, "POST", &format!("/api/parishes/{parish}/invites"), Some(&who("a")), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(e["token"].is_null() && e["error"].as_str().unwrap().contains("admins"), "{e}");
}
