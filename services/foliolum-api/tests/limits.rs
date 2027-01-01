//! The API's limits and edges, pinned exactly: names, template sizes and counts, body limits,
//! invite expiry, proofreading sizes, readiness. Literal numbers on purpose: the constants in
//! `foliolum_api::limits` must not be able to move the test with them.
mod common;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{app_on, call, send, who};
use foliolum_api::limits;
use foliolum_api::proofread::{Ai, AiError};
use foliolum_api::store::{
    Guarded, Invite, InviteError, Member, Membership, Memory, Result as StoreResult, Role, Saved, Store, Template, TemplateInfo,
};
use serde_json::{Value, json};
use uuid::Uuid;

struct Quiet;

impl Ai for Quiet {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        Ok(r#"{"fixes":[]}"#.into())
    }
}

/// A store that is up, except that it says it is not ready.
struct Down(Memory);

impl Store for Down {
    async fn upsert_user(&self, sub: &str, email: &str, name: &str) -> StoreResult<()> {
        self.0.upsert_user(sub, email, name).await
    }
    async fn memberships(&self, sub: &str) -> StoreResult<Vec<Membership>> {
        self.0.memberships(sub).await
    }
    async fn role(&self, sub: &str, parish: Uuid) -> StoreResult<Option<Role>> {
        self.0.role(sub, parish).await
    }
    async fn parishes_created(&self, sub: &str) -> StoreResult<i64> {
        self.0.parishes_created(sub).await
    }
    async fn create_parish(&self, sub: &str, name: &str) -> std::result::Result<Membership, Guarded> {
        self.0.create_parish(sub, name).await
    }
    async fn members(&self, parish: Uuid) -> StoreResult<Vec<Member>> {
        self.0.members(parish).await
    }
    async fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> std::result::Result<(), Guarded> {
        self.0.remove_member(admin, parish, sub).await
    }
    async fn invites(&self, parish: Uuid, now: i64) -> StoreResult<Vec<Invite>> {
        self.0.invites(parish, now).await
    }
    async fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> StoreResult<bool> {
        self.0.revoke_invite(parish, hash).await
    }
    async fn invite_parish(&self, hash: [u8; 32], now: i64) -> StoreResult<Option<String>> {
        self.0.invite_parish(hash, now).await
    }
    async fn create_invite(&self, parish: Uuid, sub: &str, hash: [u8; 32], expires: i64, uses: i32) -> Result<(), Guarded> {
        self.0.create_invite(parish, sub, hash, expires, uses).await
    }
    async fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> Result<Membership, InviteError> {
        self.0.accept_invite(hash, sub, now).await
    }
    async fn leave(&self, sub: &str, parish: Uuid) -> Result<(), Guarded> {
        self.0.leave(sub, parish).await
    }
    async fn templates(&self, parish: Uuid) -> StoreResult<Vec<TemplateInfo>> {
        self.0.templates(parish).await
    }
    async fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> StoreResult<Saved> {
        self.0.put_template(parish, sub, name, document, now, any).await
    }
    async fn template(&self, id: Uuid) -> StoreResult<Option<Template>> {
        self.0.template(id).await
    }
    async fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> StoreResult<bool> {
        self.0.delete_template(id, sub, any).await
    }
    async fn ready(&self) -> bool {
        false
    }
}

fn router() -> axum::Router {
    app_on(Memory::default(), Some(Quiet)).1
}

/// A parish started by `sub`: its id.
async fn parish(r: &axum::Router, sub: &str) -> String {
    let (s, p) = call(r, "POST", "/api/parishes", Some(&who(sub)), Some(json!({"name": "St Brigid's"}))).await;
    assert_eq!(s, StatusCode::OK);
    p["id"].as_str().unwrap().to_string()
}

/// POST a template of `bytes` zero bytes under `name`.
async fn put(r: &axum::Router, pid: &str, sub: &str, name: &str, bytes: usize) -> (StatusCode, Value) {
    let doc = STANDARD.encode(vec![0u8; bytes]);
    call(r, "POST", &format!("/api/parishes/{pid}/templates"), Some(&who(sub)), Some(json!({"name": name, "document": doc}))).await
}

#[test]
fn the_limits_are_what_the_docs_say() {
    assert_eq!(limits::TEMPLATE_BYTES, 8 * 1024 * 1024);
    assert_eq!(limits::PROOFREAD_KEEP_SECS, 900);
}

#[tokio::test]
async fn readiness_follows_the_store() {
    assert_eq!(call(&router(), "GET", "/api/ready", None, None).await.0, StatusCode::OK);
    let down = app_on(Down(Memory::default()), Some(Quiet)).1;
    assert_eq!(call(&down, "GET", "/api/ready", None, None).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(call(&down, "GET", "/api/health", None, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn names_may_be_up_to_120_characters_without_control_characters() {
    let r = router();
    let a = who("a");
    let make = |n: String| json!({ "name": n });
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("x".repeat(119)))).await.0, StatusCode::OK);
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("x".repeat(120)))).await.0, StatusCode::OK);
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("x".repeat(121)))).await.0, StatusCode::BAD_REQUEST);
    // Characters, not bytes.
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("é".repeat(120)))).await.0, StatusCode::OK);
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("a\u{7}b".into()))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&r, "POST", "/api/parishes", Some(&a), Some(make("   ".into()))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_person_may_start_five_parishes() {
    let r = router();
    for _ in 0..5 {
        parish(&r, "a").await;
    }
    let (s, e) = call(&r, "POST", "/api/parishes", Some(&who("a")), Some(json!({"name": "Sixth"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    parish(&r, "b").await;
    let (_, me) = call(&r, "GET", "/api/me", Some(&who("a")), None).await;
    assert_eq!(me["parishes"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn an_invite_lasts_14_days_and_is_25_uses() {
    let r = router();
    let pid = parish(&r, "a").await;
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (s, inv) = call(&r, "POST", &format!("/api/parishes/{pid}/invites"), Some(&who("a")), None).await;
    let after = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert_eq!(s, StatusCode::OK);
    let expires = inv["expires"].as_i64().unwrap();
    assert!(before > 1_700_000_000, "the clock is a real one");
    assert!((before + 14 * 86_400..=after + 14 * 86_400).contains(&expires), "{expires} vs {before}");
    assert_eq!(inv["uses"], 25);
}

#[tokio::test]
async fn templates_may_be_up_to_8_mib_and_not_empty() {
    let r = router();
    let pid = parish(&r, "a").await;
    let eight = 8 * 1024 * 1024;
    let (s, e) = put(&r, &pid, "a", "Big", eight).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    let (s, e) = put(&r, &pid, "a", "Bigger", eight + 1).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(e["error"].as_str().unwrap().contains("8 MB"), "{e}");
    let (s, e) = put(&r, &pid, "a", "Empty", 0).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    let (_, list) = call(&r, "GET", &format!("/api/parishes/{pid}/templates"), Some(&who("a")), None).await;
    assert_eq!(list["templates"].as_array().unwrap().len(), 1);
    assert_eq!(list["templates"][0]["size"], eight);
}

#[tokio::test]
async fn the_template_body_limit_stops_a_request_just_over_8_mib_of_base64() {
    let r = router();
    let pid = parish(&r, "a").await;
    // 8 MiB * 4 / 3 + 64 KiB is 11,250,346 bytes. The framework's refusal is plain text, not the
    // API's JSON, which tells it apart from the handler's own size check.
    let doc = "A".repeat(11_250_400);
    let body = json!({"name": "Huge", "document": doc}).to_string();
    let (s, e) = send(&r, "POST", &format!("/api/parishes/{pid}/templates"), Some(&who("a")), Some(body)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(e, Value::Null, "refused by the body limit, before the handler");
    // Between the 8 MiB document and the body limit: the layer lets it through and the handler refuses it
    // as too big (8.4 MB decoded). This tells `64 * 1024` from `64 + 1024` in the limit.
    let doc = "A".repeat(11_200_000);
    let body = json!({"name": "Big", "document": doc}).to_string();
    let (s, e) = send(&r, "POST", &format!("/api/parishes/{pid}/templates"), Some(&who("a")), Some(body)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(e["error"].as_str().is_some_and(|m| m.contains("8 MB")), "refused by the handler, not the layer: {e}");
}

#[tokio::test]
async fn other_routes_take_bodies_up_to_64_kib() {
    let r = router();
    // Over 1 KiB, under 64 KiB: a token this long is just an unknown invite.
    let (s, _) = call(&r, "POST", "/api/invites/accept", Some(&who("a")), Some(json!({"token": "t".repeat(3000)}))).await;
    assert_eq!(s, StatusCode::GONE);
    let (s, _) = call(&r, "POST", "/api/invites/accept", Some(&who("a")), Some(json!({"token": "t".repeat(70_000)}))).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_parish_keeps_up_to_200_templates_and_a_saved_name_can_still_be_replaced() {
    let (app, r) = app_on(Memory::default(), Some(Quiet));
    let m = app.store.create_parish("a", "St Brigid's").await.unwrap();
    let pid = m.id.to_string();
    for i in 0..200 {
        app.store.put_template(m.id, "a", &format!("t{i}"), b"x", 0, true).await.unwrap();
    }
    let (s, e) = put(&r, &pid, "a", "one too many", 1).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert!(e["error"].as_str().unwrap().contains("200"), "{e}");
    let (s, e) = put(&r, &pid, "a", "t7", 1).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(app.store.templates(m.id).await.unwrap().len(), 200);
}

#[tokio::test]
async fn someone_who_saved_a_template_last_may_delete_it_and_it_is_gone() {
    let (app, r) = app_on(Memory::default(), Some(Quiet));
    let pid = parish(&r, "a").await;
    let (_, inv) = call(&r, "POST", &format!("/api/parishes/{pid}/invites"), Some(&who("a")), None).await;
    let join = call(&r, "POST", "/api/invites/accept", Some(&who("b")), Some(json!({"token": inv["token"]}))).await;
    assert_eq!(join.0, StatusCode::OK);
    let (_, t) = put(&r, &pid, "b", "Mine", 3).await;
    let tid = t["id"].as_str().unwrap().to_string();
    assert_eq!(call(&r, "DELETE", &format!("/api/templates/{tid}"), Some(&who("b")), None).await.0, StatusCode::NO_CONTENT);
    assert!(app.store.template(tid.parse().unwrap()).await.unwrap().is_none());
    assert_eq!(call(&r, "GET", &format!("/api/templates/{tid}"), Some(&who("b")), None).await.0, StatusCode::NOT_FOUND);
}

/// Starts a check: its job.
async fn start(r: &axum::Router, sub: &str, text: &str) -> (StatusCode, Value) {
    let out = call(r, "POST", "/api/proofread", Some(&who(sub)), Some(json!({"text": text}))).await;
    // Let the job run and free its slot (the test runtime has one thread).
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    out
}

#[tokio::test]
async fn proofreading_takes_up_to_6000_characters_and_a_job_outlives_the_next_start() {
    let r = router();
    let (s, e) = start(&r, "a", &"a".repeat(6000)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{e}");
    let (s, e) = start(&r, "a", &"a".repeat(6001)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    // A longer text than 1 KiB is fine, and the first job is still there to collect afterwards.
    let (s, first) = start(&r, "b", &"b".repeat(3000)).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, second) = start(&r, "b", "second").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    for job in [first, second] {
        let path = format!("/api/proofread/{}", job["job"].as_str().unwrap());
        let (s, got) = call(&r, "GET", &path, Some(&who("b")), None).await;
        assert_eq!(s, StatusCode::OK, "{got}");
    }
}
