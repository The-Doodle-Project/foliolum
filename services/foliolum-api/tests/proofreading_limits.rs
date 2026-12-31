//! Who gets one of the two proofreading slots.
mod common;

use axum::http::StatusCode;
use common::{app_on, call, who};
use foliolum_api::proofread::{Ai, AiError};
use foliolum_api::store::Memory;
use serde_json::json;

/// A relay that never answers, so every check stays running.
struct Stuck;

impl Ai for Stuck {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        std::future::pending().await
    }
}

/// One that answers at once.
struct Quick;

impl Ai for Quick {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        Ok(r#"{"fixes":[]}"#.into())
    }
}

async fn start(r: &axum::Router, sub: &str) -> (StatusCode, serde_json::Value) {
    call(r, "POST", "/api/proofread", Some(&who(sub)), Some(json!({"text": "teh"}))).await
}

#[tokio::test]
async fn one_account_has_one_check_running() {
    let r = app_on(Memory::default(), Some(Stuck)).1;
    assert_eq!(start(&r, "a").await.0, StatusCode::ACCEPTED);
    let (s, e) = start(&r, "a").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert!(e["error"].as_str().unwrap().contains("still running"), "{e}");
    assert_eq!(start(&r, "b").await.0, StatusCode::ACCEPTED, "the other slot is someone else's");
}

/// Runs `n` checks to their end for `sub`.
async fn used(r: &axum::Router, sub: &str, n: usize) {
    for _ in 0..n {
        let (s, started) = start(r, sub).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{started}");
        let path = format!("/api/proofread/{}", started["job"].as_str().unwrap());
        while call(r, "GET", &path, Some(&who(sub)), None).await.1["status"] == "running" {
            tokio::task::yield_now().await;
        }
    }
}

/// Answers at once unless the text says to hang.
struct Picky;

impl Ai for Picky {
    async fn complete(&self, system: &str, user: &str) -> Result<String, AiError> {
        if user.contains("hang") { std::future::pending().await } else { Quick.complete(system, user).await }
    }
}

#[tokio::test]
async fn the_last_slot_is_kept_for_someone_who_has_not_been_checking_much() {
    let r = app_on(Memory::default(), Some(Picky)).1;
    used(&r, "heavy", 10).await;
    let (s, _) = call(&r, "POST", "/api/proofread", Some(&who("other")), Some(json!({"text": "hang"}))).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(start(&r, "heavy").await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(start(&r, "light").await.0, StatusCode::ACCEPTED);
}
