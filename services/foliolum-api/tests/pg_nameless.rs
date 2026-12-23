//! #93 end to end: an account with no name signs in over HTTP, saves a template, and another
//! member of the parish sees no name and no email. Real Postgres; skipped without the URLs (pg.rs).
mod common;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{AUD, ISS, app_on, call, keys, who};
use foliolum_api::pg::{Pg, migrate};
use foliolum_api::proofread::{Ai, AiError};
use jsonwebtoken::{Algorithm, Header, encode};
use serde_json::{Value, json};

struct NoAi;

impl Ai for NoAi {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        unreachable!("this test never proofreads")
    }
}

fn signed(mut claims: Value) -> String {
    claims["iss"] = json!(ISS);
    claims["aud"] = json!(AUD);
    claims["exp"] = json!(9_999_999_999i64);
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("k1".into());
    encode(&header, &claims, &keys().0).unwrap()
}

#[tokio::test]
async fn a_nameless_account_is_listed_without_its_email() {
    let (Ok(owner), Ok(app_url)) = (std::env::var("FOLIOLUM_TEST_OWNER_URL"), std::env::var("FOLIOLUM_TEST_APP_URL")) else {
        eprintln!("skipped: no FOLIOLUM_TEST_OWNER_URL / FOLIOLUM_TEST_APP_URL");
        return;
    };
    migrate(&owner.parse().unwrap()).await.unwrap();
    let (_, app) = app_on(Pg::new(app_url.parse().unwrap()).unwrap(), None::<NoAi>);
    let other = who(&format!("o-{}", uuid::Uuid::new_v4().simple()));
    // No name claim at all, and a name claim that is the email.
    for name_is_email in [false, true] {
        let sub = format!("n-{}", uuid::Uuid::new_v4().simple());
        let mut claims = json!({"sub": sub, "email": "nameless@example.org"}); // scan:allow (made-up fixture)
        if name_is_email {
            claims["name"] = claims["email"].clone();
        }
        let nameless = signed(claims);
        assert_eq!(call(&app, "GET", "/api/me", Some(&nameless), None).await.1["name"], "");
        let (_, parish) = call(&app, "POST", "/api/parishes", Some(&nameless), Some(json!({"name": "St. Example"}))).await;
        let parish = parish["id"].as_str().unwrap().to_string();
        let (_, invite) = call(&app, "POST", &format!("/api/parishes/{parish}/invites"), Some(&nameless), None).await;
        let accept = json!({"token": invite["token"]});
        assert_eq!(call(&app, "POST", "/api/invites/accept", Some(&other), Some(accept)).await.0, StatusCode::OK);
        let templates = format!("/api/parishes/{parish}/templates");
        let doc = json!({"name": "Bulletin", "document": STANDARD.encode(b"{}")});
        assert_eq!(call(&app, "POST", &templates, Some(&nameless), Some(doc)).await.0, StatusCode::OK);
        let (status, list) = call(&app, "GET", &templates, Some(&other), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["templates"][0]["saved_by"], "");
        assert!(!list.to_string().contains('@'), "{list}");
    }
}
