//! The HTTP API end to end, on the in-memory store, with ID tokens signed by a key made here.
mod common;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{AUD, ISS, app_on, call, keys, token};
use foliolum_api::proofread::{Ai, AiError};
use foliolum_api::store::Memory;
use jsonwebtoken::{Algorithm, Header, encode};
use serde_json::{Value, json};

/// An AI that fixes "teh" and can be told to be away.
struct Fake {
    away: bool,
}

impl Ai for Fake {
    async fn complete(&self, _system: &str, user: &str) -> Result<String, AiError> {
        if self.away {
            return Err(AiError::Unavailable);
        }
        Ok(if user.contains("teh") { r#"{"fixes":[{"find":"teh","replace":"the","why":"spelling"}]}"#.into() } else { r#"{"fixes":[]}"#.into() })
    }
}

fn app(away: bool) -> axum::Router {
    app_on(Memory::default(), Some(Fake { away })).1
}

#[tokio::test]
async fn sign_in_is_required_and_checked() {
    let app = app(false);
    assert_eq!(call(&app, "GET", "/api/health", None, None).await.0, StatusCode::OK);
    assert_eq!(call(&app, "GET", "/api/me", None, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "GET", "/api/me", Some(&token("a", "other-app", 300)), None).await.0, StatusCode::UNAUTHORIZED, "another client's token");
    assert_eq!(call(&app, "GET", "/api/me", Some(&token("a", AUD, -300)), None).await.0, StatusCode::UNAUTHORIZED, "expired");
    assert_eq!(call(&app, "GET", "/api/me", Some("not.a.token"), None).await.0, StatusCode::UNAUTHORIZED);
    // GHSA type confusion (jsonwebtoken < 10.3): an exp or nbf of the wrong JSON type must not
    // count as absent.
    let mut h = Header::new(Algorithm::RS256);
    h.kid = Some("k1".into());
    let far = "99999999999";
    for claims in
        [json!({"iss": ISS, "aud": AUD, "sub": "a", "exp": far}), json!({"iss": ISS, "aud": AUD, "sub": "a", "exp": 9_999_999_999i64, "nbf": far})]
    {
        let t = encode(&h, &claims, &keys().0).unwrap();
        assert_eq!(call(&app, "GET", "/api/me", Some(&t), None).await.0, StatusCode::UNAUTHORIZED, "{claims}");
    }
    let (s, me) = call(&app, "GET", "/api/me", Some(&token("a", AUD, 300)), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(me["sub"], "a");
    assert_eq!(me["name"], "Person a");
    assert_eq!(me["parishes"], json!([]));
}

#[tokio::test]
async fn a_parish_shares_templates_with_the_people_it_invites() {
    let app = app(false);
    let (a, b, c) = (token("a", AUD, 300), token("b", AUD, 300), token("c", AUD, 300));
    let (s, p) = call(&app, "POST", "/api/parishes", Some(&a), Some(json!({"name": " St Brigid's "}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((p["name"].as_str(), p["role"].as_str()), (Some("St Brigid's"), Some("admin")));
    let pid = p["id"].as_str().unwrap().to_string();
    assert_eq!(call(&app, "POST", "/api/parishes", Some(&a), Some(json!({"name": "  "}))).await.0, StatusCode::BAD_REQUEST);

    // b isn't in it yet.
    assert_eq!(call(&app, "GET", &format!("/api/parishes/{pid}/templates"), Some(&b), None).await.0, StatusCode::NOT_FOUND);
    let (_, inv) = call(&app, "POST", &format!("/api/parishes/{pid}/invites"), Some(&a), None).await;
    let invite = inv["token"].as_str().unwrap().to_string();
    let (s, joined) = call(&app, "POST", "/api/invites/accept", Some(&b), Some(json!({"token": invite}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(joined["role"], "member");
    assert_eq!(call(&app, "POST", "/api/invites/accept", Some(&b), Some(json!({"token": "wrong"}))).await.0, StatusCode::GONE);
    // A member can't invite.
    assert_eq!(call(&app, "POST", &format!("/api/parishes/{pid}/invites"), Some(&b), None).await.0, StatusCode::FORBIDDEN);

    let doc = STANDARD.encode(b"{\"designcraft\":1}");
    let (s, t) = call(&app, "POST", &format!("/api/parishes/{pid}/templates"), Some(&b), Some(json!({"name": "Bulletin", "document": doc}))).await;
    assert_eq!(s, StatusCode::OK);
    let tid = t["id"].as_str().unwrap().to_string();
    // Saving the same name again replaces it.
    let (_, t2) = call(&app, "POST", &format!("/api/parishes/{pid}/templates"), Some(&a), Some(json!({"name": "Bulletin", "document": doc}))).await;
    assert_eq!(t2["id"], tid);
    let (_, list) = call(&app, "GET", &format!("/api/parishes/{pid}/templates"), Some(&a), None).await;
    assert_eq!(list["templates"].as_array().unwrap().len(), 1);
    assert_eq!(list["templates"][0]["saved_by"], "Person a");
    assert_eq!(list["templates"][0]["mine"], true);
    let (_, as_b) = call(&app, "GET", &format!("/api/parishes/{pid}/templates"), Some(&b), None).await;
    assert_eq!(as_b["templates"][0]["mine"], false);
    let (s, got) = call(&app, "GET", &format!("/api/templates/{tid}"), Some(&b), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(got["document"], doc);
    // a saved it last, so b, a member, can't replace it (#98).
    let replace = json!({"name": "Bulletin", "document": doc});
    assert_eq!(call(&app, "POST", &format!("/api/parishes/{pid}/templates"), Some(&b), Some(replace)).await.0, StatusCode::FORBIDDEN);
    // c, outside the parish, can't see or delete it.
    assert_eq!(call(&app, "GET", &format!("/api/templates/{tid}"), Some(&c), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "DELETE", &format!("/api/templates/{tid}"), Some(&c), None).await.0, StatusCode::NOT_FOUND);
    // b saved it first, but a saved it last; b is only a member.
    assert_eq!(call(&app, "DELETE", &format!("/api/templates/{tid}"), Some(&b), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "DELETE", &format!("/api/templates/{tid}"), Some(&a), None).await.0, StatusCode::NO_CONTENT);
    let bad = json!({"name": "X", "document": "not base64!!"});
    assert_eq!(call(&app, "POST", &format!("/api/parishes/{pid}/templates"), Some(&a), Some(bad)).await.0, StatusCode::BAD_REQUEST);

    // b leaves.
    assert_eq!(call(&app, "DELETE", &format!("/api/parishes/{pid}/membership"), Some(&b), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", "/api/me", Some(&b), None).await.1["parishes"], json!([]));
}

/// Starts a check and asks after it until it finishes: the final answer.
async fn proofread(app: &axum::Router, who: &str, text: &str) -> Value {
    let (s, r) = call(app, "POST", "/api/proofread", Some(who), Some(json!({"text": text}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let job = r["job"].as_str().unwrap().to_string();
    for _ in 0..200 {
        let (s, r) = call(app, "GET", &format!("/api/proofread/{job}"), Some(who), None).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        if r["status"] != "running" {
            // Collected: it's gone now.
            assert_eq!(call(app, "GET", &format!("/api/proofread/{job}"), Some(who), None).await.0, StatusCode::NOT_FOUND);
            return r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the check never finished");
}

#[tokio::test]
async fn proofreading_suggests_and_degrades() {
    let app = app(false);
    let a = token("a", AUD, 300);
    assert_eq!(call(&app, "POST", "/api/proofread", None, Some(json!({"text": "teh"}))).await.0, StatusCode::UNAUTHORIZED);
    let r = proofread(&app, &a, "Join us after teh Mass.").await;
    assert_eq!(r["status"], "done");
    assert_eq!(r["suggestions"][0]["start"], 14);
    assert_eq!(r["suggestions"][0]["replacement"], "the");
    // Someone else's job, and one that doesn't exist, are both unknown.
    let (_, started) = call(&app, "POST", "/api/proofread", Some(&a), Some(json!({"text": "teh"}))).await;
    let job = started["job"].as_str().unwrap();
    assert_eq!(call(&app, "GET", &format!("/api/proofread/{job}"), Some(&token("b", AUD, 300)), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "GET", &format!("/api/proofread/{}", uuid::Uuid::new_v4()), Some(&a), None).await.0, StatusCode::NOT_FOUND);
    // One check at a time for each account (#100), so let this one finish.
    while call(&app, "GET", &format!("/api/proofread/{job}"), Some(&a), None).await.1["status"] == "running" {
        tokio::task::yield_now().await;
    }
    let long = "a".repeat(foliolum_api::proofread::MAX_CHARS + 1);
    assert_eq!(call(&app, "POST", "/api/proofread", Some(&a), Some(json!({"text": long}))).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    for _ in 2..foliolum_api::limits::PROOFREADS_PER_HOUR {
        proofread(&app, &a, "fine").await;
    }
    assert_eq!(call(&app, "POST", "/api/proofread", Some(&a), Some(json!({"text": "fine"}))).await.0, StatusCode::TOO_MANY_REQUESTS);
    // A relay that is down: the job fails, with a message the dialog can show.
    let away = self::app(true);
    let r = proofread(&away, &a, "teh").await;
    assert_eq!(r["status"], "failed");
    assert!(r["error"].as_str().unwrap().contains("isn't available"));
}
