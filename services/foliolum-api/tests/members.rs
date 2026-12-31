//! Who is in a parish, and its invite links: only admins see or change them.
mod common;

use axum::http::StatusCode;
use common::{app_on, call, who};
use foliolum_api::proofread::{Ai, AiError};
use foliolum_api::store::Memory;
use serde_json::{Value, json};

struct Quiet;

impl Ai for Quiet {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        Ok(r#"{"fixes":[]}"#.into())
    }
}

fn app() -> axum::Router {
    app_on(Memory::default(), Some(Quiet)).1
}

/// Ann's parish: its id and an invite token for it.
async fn parish(app: &axum::Router) -> (String, String) {
    let (_, p) = call(app, "POST", "/api/parishes", Some(&who("ann")), Some(json!({"name": "St Brigid's"}))).await;
    let id = p["id"].as_str().unwrap().to_string();
    let (_, i) = call(app, "POST", &format!("/api/parishes/{id}/invites"), Some(&who("ann")), None).await;
    (id, i["token"].as_str().unwrap().to_string())
}

async fn join(app: &axum::Router, sub: &str, token: &str) -> StatusCode {
    call(app, "POST", "/api/invites/accept", Some(&who(sub)), Some(json!({"token": token}))).await.0
}

async fn get(app: &axum::Router, sub: &str, path: String) -> (StatusCode, Value) {
    call(app, "GET", &path, Some(&who(sub)), None).await
}

async fn delete(app: &axum::Router, sub: &str, path: String) -> StatusCode {
    call(app, "DELETE", &path, Some(&who(sub)), None).await.0
}

#[tokio::test]
async fn an_admin_sees_the_members_and_removes_one_who_cannot_rejoin_with_an_old_link() {
    let app = app();
    let (id, token) = parish(&app).await;
    assert_eq!(join(&app, "bob", &token).await, StatusCode::OK);

    let members = format!("/api/parishes/{id}/members");
    let (s, v) = get(&app, "ann", members.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["members"], json!([{"sub": "ann", "name": "Person ann", "role": "admin"}, {"sub": "bob", "name": "Person bob", "role": "member"}]));

    assert_eq!(delete(&app, "ann", format!("{members}/bob")).await, StatusCode::NO_CONTENT);
    assert_eq!(get(&app, "bob", format!("/api/parishes/{id}/templates")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(join(&app, "bob", &token).await, StatusCode::GONE, "removing someone ends the outstanding links");
}

#[tokio::test]
async fn members_and_outsiders_cannot_manage_the_parish() {
    let app = app();
    let (id, token) = parish(&app).await;
    join(&app, "bob", &token).await;
    let base = format!("/api/parishes/{id}");
    for (sub, want) in [("bob", StatusCode::FORBIDDEN), ("eve", StatusCode::NOT_FOUND)] {
        assert_eq!(get(&app, sub, format!("{base}/members")).await.0, want, "{sub}");
        assert_eq!(get(&app, sub, format!("{base}/invites")).await.0, want, "{sub}");
        assert_eq!(delete(&app, sub, format!("{base}/members/ann")).await, want, "{sub}");
        assert_eq!(delete(&app, sub, format!("{base}/invites/AAAA")).await, want, "{sub}");
    }
}

#[tokio::test]
async fn an_admin_is_not_removed() {
    let app = app();
    let (id, _) = parish(&app).await;
    assert_eq!(delete(&app, "ann", format!("/api/parishes/{id}/members/ann")).await, StatusCode::CONFLICT);
}

#[tokio::test]
async fn an_admin_lists_the_invite_links_and_revokes_one() {
    let app = app();
    let (id, token) = parish(&app).await;
    let invites = format!("/api/parishes/{id}/invites");
    let (s, v) = get(&app, "ann", invites.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["invites"].as_array().unwrap().len(), 1);
    assert_eq!(v["invites"][0]["uses_left"], 25);
    let link = v["invites"][0]["id"].as_str().unwrap();
    assert_ne!(link, token, "the list never gives the link itself back");

    assert_eq!(delete(&app, "ann", format!("{invites}/{link}")).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(&app, "ann", format!("{invites}/{link}")).await, StatusCode::NOT_FOUND);
    assert_eq!(join(&app, "bob", &token).await, StatusCode::GONE);
}

#[tokio::test]
async fn one_parishs_admin_cannot_revoke_anothers_link() {
    let app = app();
    let (id, _) = parish(&app).await;
    let (_, v) = get(&app, "ann", format!("/api/parishes/{id}/invites")).await;
    let link = v["invites"][0]["id"].as_str().unwrap().to_string();
    let (_, p) = call(&app, "POST", "/api/parishes", Some(&who("eve")), Some(json!({"name": "Other"}))).await;
    let other = p["id"].as_str().unwrap();
    assert_eq!(delete(&app, "eve", format!("/api/parishes/{other}/invites/{link}")).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_link_says_which_parish_it_joins_without_joining() {
    let app = app();
    let (_, token) = parish(&app).await;
    let (s, v) = call(&app, "POST", "/api/invites/preview", Some(&who("bob")), Some(json!({"token": token}))).await;
    assert_eq!((s, v["name"].as_str()), (StatusCode::OK, Some("St Brigid's")));
    let (_, me) = get(&app, "bob", "/api/me".into()).await;
    assert_eq!(me["parishes"], json!([]), "looking is not joining");
    let (s, _) = call(&app, "POST", "/api/invites/preview", Some(&who("bob")), Some(json!({"token": "nope"}))).await;
    assert_eq!(s, StatusCode::GONE);
}
