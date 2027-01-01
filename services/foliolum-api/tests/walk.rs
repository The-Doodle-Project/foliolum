//! The live-feature walk: every persona goes through the API on demo data, and after each step the
//! store is read back and must match what the API said. It runs on the in-memory store, and on Postgres
//! where a database is given (see common/db.rs).
mod common;

use std::sync::{Arc, LazyLock};

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::db::{set_up, urls};
use common::{app_on, call, send, send_typed, serve_once, who};
use foliolum_api::App;
use foliolum_api::pg::Pg;
use foliolum_api::proofread::Relay;
use foliolum_api::store::{Memory, Role, Store};
use serde_json::{Value, json};
use uuid::Uuid;

/// One database serves every run, so the people are new each time.
fn persona(role: &str) -> String {
    static TAG: LazyLock<String> = LazyLock::new(|| Uuid::new_v4().simple().to_string());
    format!("{role}-{}", *TAG)
}

/// What the walk needs beyond the store's own interface: a second admin, which the API cannot make.
trait Promote: Store {
    async fn promote(&self, parish: Uuid, sub: &str);
}

impl Promote for Memory {
    async fn promote(&self, parish: Uuid, sub: &str) {
        self.make_admin(parish, sub);
    }
}

impl Promote for Pg {
    async fn promote(&self, parish: Uuid, sub: &str) {
        let (owner, _) = urls().expect("the Postgres walk only runs with a database");
        let (db, conn) = tokio_postgres::connect(&owner, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        let sql = "update memberships set role = 'admin' where parish_id = $1 and sub = $2";
        assert_eq!(db.execute(sql, &[&parish, &sub]).await.unwrap(), 1);
    }
}

static FOUNDER: LazyLock<String> = LazyLock::new(|| persona("founder"));
static MEMBER: LazyLock<String> = LazyLock::new(|| persona("member"));
static NEWCOMER: LazyLock<String> = LazyLock::new(|| persona("visitor"));
static OUTSIDER: LazyLock<String> = LazyLock::new(|| persona("outsider"));
const BULLETIN: &[u8] = b"{\"designcraft\":1,\"demo\":\"St. Example Parish bulletin\"}";

struct World<S: Store> {
    app: Arc<App<S, Relay>>,
    r: axum::Router,
    parish: Uuid,
    invite: String,
    template: Uuid,
}

async fn api<S: Store>(w: &World<S>, method: &str, path: &str, sub: &str, body: Option<Value>) -> (StatusCode, Value) {
    call(&w.r, method, path, Some(&who(sub)), body).await
}

fn id(v: &Value) -> Uuid {
    v.as_str().unwrap().parse().unwrap()
}

/// The relay answers the proofreader's one request with a single fix for "teh".
fn world<S: Store>(store: S) -> World<S> {
    let answer =
        json!({"choices": [{"message": {"content": r#"{"fixes":[{"find":"teh","replace":"the","why":"spelling"}]}"#}, "finish_reason": "stop"}]});
    let relay = Relay::new(&serve_once(answer.to_string()), "demo-key", "demo-model");
    let (app, r) = app_on(store, Some(relay));
    World { app, r, parish: Uuid::nil(), invite: String::new(), template: Uuid::nil() }
}

/// Persona 1: no token, no way in, except health and readiness.
async fn visitor<S: Store>(w: &World<S>) {
    let (p, t) = (Uuid::new_v4(), Uuid::new_v4());
    let doc = STANDARD.encode(BULLETIN);
    let routes: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", "/api/me".into(), None),
        ("POST", "/api/parishes".into(), Some(json!({"name": "St. Example Parish"}))),
        ("POST", format!("/api/parishes/{p}/invites"), None),
        ("DELETE", format!("/api/parishes/{p}/membership"), None),
        ("POST", "/api/invites/accept".into(), Some(json!({"token": "nope"}))),
        ("GET", format!("/api/parishes/{p}/templates"), None),
        ("POST", format!("/api/parishes/{p}/templates"), Some(json!({"name": "Bulletin", "document": doc}))),
        ("GET", format!("/api/templates/{t}"), None),
        ("DELETE", format!("/api/templates/{t}"), None),
        ("POST", "/api/proofread".into(), Some(json!({"text": "teh"}))),
        ("GET", format!("/api/proofread/{t}"), None),
    ];
    for (method, path, body) in routes {
        assert_eq!(call(&w.r, method, &path, None, body.clone()).await.0, StatusCode::UNAUTHORIZED, "{method} {path} without a token");
        let (s, _) = call(&w.r, method, &path, Some("not.a.token"), body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {path} with a bad token");
    }
    for open in ["/api/health", "/api/ready"] {
        assert_eq!(call(&w.r, "GET", open, None, None).await.0, StatusCode::OK, "{open}");
    }
    // Authentication comes before the body: a wrong content type, malformed JSON or an oversize
    // body is a 401 for someone who is not signed in, and its own refusal for someone who is.
    let big = json!({"name": "x", "padding": "b".repeat(70 * 1024)}).to_string();
    let bodies = [
        ("text/plain", "name=St".to_string(), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        ("application/json", "{not json".to_string(), StatusCode::BAD_REQUEST),
        ("application/json", json!({"wrong": 1}).to_string(), StatusCode::UNPROCESSABLE_ENTITY),
        ("application/json", big, StatusCode::PAYLOAD_TOO_LARGE),
    ];
    for path in ["/api/parishes", "/api/invites/accept", "/api/proofread"] {
        for (ct, body, signed_in) in &bodies {
            let anon = send_typed(&w.r, path, None, ct, body.clone()).await;
            assert_eq!(anon, StatusCode::UNAUTHORIZED, "{path} {ct} without a token");
            let bad = send_typed(&w.r, path, Some("not.a.token"), ct, body.clone()).await;
            assert_eq!(bad, StatusCode::UNAUTHORIZED, "{path} {ct} with a bad token");
            let known = send_typed(&w.r, path, Some(&who(&NEWCOMER)), ct, body.clone()).await;
            assert_eq!(known, *signed_in, "{path} {ct} signed in");
        }
    }
    // The store has no accessor for a parish count or users, and the refusals above leave nothing a
    // visitor could have created that memberships()/templates() would show, so there is no
    // before/after check here (a vacuous empty-store assert was dropped).
}

/// Persona 2: the founder starts a parish, becomes its admin and makes an invite link.
async fn founder<S: Store>(w: &mut World<S>) {
    let (s, me) = api(w, "GET", "/api/me", &FOUNDER, None).await;
    assert_eq!((s, me["parishes"].clone()), (StatusCode::OK, json!([])));
    assert_eq!(me["proofreading"], true);
    let (s, p) = api(w, "POST", "/api/parishes", &FOUNDER, Some(json!({"name": "St. Example Parish"}))).await;
    assert_eq!((s, p["role"].as_str()), (StatusCode::OK, Some("admin")));
    w.parish = id(&p["id"]);
    let (_, me) = api(w, "GET", "/api/me", &FOUNDER, None).await;
    assert_eq!(me["parishes"], json!([{"id": w.parish, "name": "St. Example Parish", "role": "admin"}]));
    assert_eq!(me["email"], format!("{}@example.org", *FOUNDER));
    assert_eq!(w.app.store.role(&FOUNDER, w.parish).await.unwrap(), Some(Role::Admin));
    assert_eq!(w.app.store.memberships(&FOUNDER).await.unwrap().len(), 1);
    assert_eq!(w.app.store.parishes_created(&FOUNDER).await.unwrap(), 1);

    let (s, inv) = api(w, "POST", &format!("/api/parishes/{}/invites", w.parish), &FOUNDER, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(inv["uses"], foliolum_api::limits::INVITE_USES);
    w.invite = inv["token"].as_str().unwrap().to_string();
    assert!(!w.invite.is_empty());
}

/// Persona 3: a second person finds no parish, accepts the invite and is a member.
async fn invited_member<S: Store>(w: &World<S>) {
    let (_, me) = api(w, "GET", "/api/me", &MEMBER, None).await;
    assert_eq!(me["parishes"], json!([]));
    assert!(w.app.store.memberships(&MEMBER).await.unwrap().is_empty());
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), None);

    let (s, joined) = api(w, "POST", "/api/invites/accept", &MEMBER, Some(json!({"token": w.invite}))).await;
    assert_eq!((s, joined["role"].as_str()), (StatusCode::OK, Some("member")));
    assert_eq!(id(&joined["id"]), w.parish);
    let (_, me) = api(w, "GET", "/api/me", &MEMBER, None).await;
    assert_eq!(me["parishes"], json!([{"id": w.parish, "name": "St. Example Parish", "role": "member"}]));
    let stored = w.app.store.memberships(&MEMBER).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!((stored[0].id, stored[0].role), (w.parish, Role::Member));
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), Some(Role::Member));
    // Each accept uses the invite up by one (25 in all, and the first was above): the 26th is gone.
    for n in 2..=foliolum_api::limits::INVITE_USES {
        let (s, _) = api(w, "POST", "/api/invites/accept", &MEMBER, Some(json!({"token": w.invite}))).await;
        assert_eq!(s, StatusCode::OK, "accept {n}");
    }
    let (s, _) = api(w, "POST", "/api/invites/accept", &MEMBER, Some(json!({"token": w.invite}))).await;
    assert_eq!(s, StatusCode::GONE);
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), Some(Role::Member));
    // The founder is still the admin, and a member may not invite.
    assert_eq!(w.app.store.role(&FOUNDER, w.parish).await.unwrap(), Some(Role::Admin));
    let (s, _) = api(w, "POST", &format!("/api/parishes/{}/invites", w.parish), &MEMBER, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Persona 4, first half: the admin saves a template and the member lists and downloads it.
async fn sharing<S: Store>(w: &mut World<S>) {
    let doc = STANDARD.encode(BULLETIN);
    let path = format!("/api/parishes/{}/templates", w.parish);
    let (s, t) = api(w, "POST", &path, &FOUNDER, Some(json!({"name": "Bulletin", "document": doc}))).await;
    assert_eq!((s, t["name"].as_str()), (StatusCode::OK, Some("Bulletin")));
    w.template = id(&t["id"]);
    let stored = w.app.store.template(w.template).await.unwrap().unwrap();
    assert_eq!((stored.parish, stored.saved_by_sub.as_str(), stored.document.as_slice()), (w.parish, FOUNDER.as_str(), BULLETIN));

    let (s, list) = api(w, "GET", &path, &MEMBER, None).await;
    assert_eq!(s, StatusCode::OK);
    let rows = w.app.store.templates(w.parish).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        list["templates"],
        json!([{"id": w.template, "name": "Bulletin", "saved_by": format!("Person {}", *FOUNDER), "updated": rows[0].updated, "size": BULLETIN.len(), "mine": false}])
    );

    let (s, got) = api(w, "GET", &format!("/api/templates/{}", w.template), &MEMBER, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(STANDARD.decode(got["document"].as_str().unwrap()).unwrap(), BULLETIN);
    assert_eq!(got["document"], doc);
    // The member did not save it, so the member may not delete it: only its last saver or an admin.
    let (s, _) = api(w, "DELETE", &format!("/api/templates/{}", w.template), &MEMBER, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(w.app.store.templates(w.parish).await.unwrap().len(), 1);
}

/// Persona 5: someone in no parish sees nothing of it, and changes nothing.
async fn outsider<S: Store>(w: &World<S>) {
    let p = w.parish;
    let before = w.app.store.templates(p).await.unwrap();
    let doc = STANDARD.encode(b"intruder");
    let attempts = [
        ("GET", format!("/api/parishes/{p}/templates"), None),
        ("POST", format!("/api/parishes/{p}/templates"), Some(json!({"name": "Mine", "document": doc}))),
        ("POST", format!("/api/parishes/{p}/invites"), None),
        ("DELETE", format!("/api/parishes/{p}/membership"), None),
        ("GET", format!("/api/templates/{}", w.template), None),
        ("DELETE", format!("/api/templates/{}", w.template), None),
    ];
    for (method, path, body) in attempts {
        // Not "forbidden": the parish and its template look the same as ones that are not there.
        assert_eq!(api(w, method, &path, &OUTSIDER, body).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(w.app.store.templates(p).await.unwrap(), before);
    assert_eq!(w.app.store.role(&OUTSIDER, p).await.unwrap(), None);
    assert!(w.app.store.memberships(&OUTSIDER).await.unwrap().is_empty());
    // A made-up invite does not get them in either.
    let (s, _) = api(w, "POST", "/api/invites/accept", &OUTSIDER, Some(json!({"token": "guess"}))).await;
    assert_eq!(s, StatusCode::GONE);
    assert_eq!(w.app.store.role(&OUTSIDER, p).await.unwrap(), None);
}

/// Persona 4, second half: the admin deletes the template and the parish has none left.
async fn admin_deletes<S: Store>(w: &World<S>) {
    let path = format!("/api/templates/{}", w.template);
    assert_eq!(api(w, "DELETE", &path, &FOUNDER, None).await.0, StatusCode::NO_CONTENT);
    assert!(w.app.store.templates(w.parish).await.unwrap().is_empty());
    assert!(w.app.store.template(w.template).await.unwrap().is_none());
    assert_eq!(api(w, "GET", &path, &MEMBER, None).await.0, StatusCode::NOT_FOUND);
    let (_, list) = api(w, "GET", &format!("/api/parishes/{}/templates", w.parish), &MEMBER, None).await;
    assert_eq!(list["templates"], json!([]));
}

/// Persona 6: the member proofreads against the local relay, collects the answer, and is refused
/// when the text or the request is too big.
async fn proofreader<S: Store>(w: &World<S>) {
    let (s, started) = api(w, "POST", "/api/proofread", &MEMBER, Some(json!({"text": "Join us after teh Mass."}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{started}");
    let path = format!("/api/proofread/{}", started["job"].as_str().unwrap());
    // Only whoever started the check can ask after it: anyone else is told it is unknown.
    for other in [&*OUTSIDER, &*FOUNDER] {
        assert_eq!(api(w, "GET", &path, other, None).await.0, StatusCode::NOT_FOUND, "{other} asking after the member's job");
    }
    let mut done = Value::Null;
    for _ in 0..400 {
        let (s, r) = api(w, "GET", &path, &MEMBER, None).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        if r["status"] != "running" {
            done = r;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_ne!(done, Value::Null, "proofread job timed out");
    assert_eq!(done["status"], "done", "{done}");
    let fix = &done["suggestions"][0];
    assert_eq!(
        (fix["start"].clone(), fix["end"].clone(), fix["original"].as_str(), fix["replacement"].as_str()),
        (json!(14), json!(17), Some("teh"), Some("the"))
    );
    // Collected, so gone; and nobody else could have collected it.
    assert_eq!(api(w, "GET", &path, &MEMBER, None).await.0, StatusCode::NOT_FOUND);
    let too_long = "a".repeat(foliolum_api::proofread::MAX_CHARS + 1);
    assert_eq!(api(w, "POST", "/api/proofread", &MEMBER, Some(json!({"text": too_long}))).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    // Short text, but a body past the 64 KiB layer: refused by the body limit, not by MAX_CHARS.
    let huge = json!({"text": "short", "padding": "b".repeat(70 * 1024)}).to_string();
    let (s, _) = send(&w.r, "POST", "/api/proofread", Some(&who(&MEMBER)), Some(huge)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    // Proofreading touched no membership.
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), Some(Role::Member));
}

/// Persona 7: the member leaves, and the parish is closed to them.
async fn leaver<S: Store>(w: &World<S>) {
    let path = format!("/api/parishes/{}/membership", w.parish);
    assert_eq!(api(w, "DELETE", &path, &MEMBER, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), None);
    assert!(w.app.store.memberships(&MEMBER).await.unwrap().is_empty());
    let (_, me) = api(w, "GET", "/api/me", &MEMBER, None).await;
    assert_eq!(me["parishes"], json!([]));
    let list = format!("/api/parishes/{}/templates", w.parish);
    assert_eq!(api(w, "GET", &list, &MEMBER, None).await.0, StatusCode::NOT_FOUND);
    // Leaving twice is refused; the founder is untouched.
    assert_eq!(api(w, "DELETE", &path, &MEMBER, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.app.store.role(&FOUNDER, w.parish).await.unwrap(), Some(Role::Admin));
}

/// Persona 8: an admin may leave while another admin remains, but the last admin may not.
async fn admins_leaving<S: Promote>(w: &World<S>) {
    let path = format!("/api/parishes/{}/membership", w.parish);
    // The founder is the only admin: refused, with a message that says what to do, and still admin.
    let (s, body) = api(w, "DELETE", &path, &FOUNDER, None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("only admin") && msg.contains("keep an admin"), "{msg}");
    assert_eq!(w.app.store.role(&FOUNDER, w.parish).await.unwrap(), Some(Role::Admin));
    // Two admins: the first may leave, the one left may not.
    let (_, inv) = api(w, "POST", &format!("/api/parishes/{}/invites", w.parish), &FOUNDER, None).await;
    let token = inv["token"].as_str().unwrap();
    assert_eq!(api(w, "POST", "/api/invites/accept", &MEMBER, Some(json!({"token": token}))).await.0, StatusCode::OK);
    w.app.store.promote(w.parish, &MEMBER).await;
    assert_eq!(api(w, "DELETE", &path, &FOUNDER, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.app.store.role(&FOUNDER, w.parish).await.unwrap(), None);
    assert_eq!(api(w, "DELETE", &path, &MEMBER, None).await.0, StatusCode::CONFLICT);
    assert_eq!(w.app.store.role(&MEMBER, w.parish).await.unwrap(), Some(Role::Admin));
}

async fn walk<S: Promote>(store: S) {
    let mut w = world(store);
    visitor(&w).await;
    founder(&mut w).await;
    invited_member(&w).await;
    sharing(&mut w).await;
    outsider(&w).await;
    admin_deletes(&w).await;
    proofreader(&w).await;
    leaver(&w).await;
    admins_leaving(&w).await;
}

#[tokio::test]
async fn every_persona_walks_the_api_and_the_store_agrees() {
    walk(Memory::default()).await;
}

#[tokio::test]
async fn every_persona_walks_the_api_and_postgres_agrees() {
    let Some((owner, app)) = urls() else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    set_up(&owner, &app).await;
    let store = Pg::new(app.parse().unwrap()).unwrap();
    store.migrate(&owner.parse().unwrap()).await.unwrap(); // marks the store ready
    walk(store).await;
}
