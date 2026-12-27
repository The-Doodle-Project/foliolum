//! Proofreading as a background job: how many run at once, what a waiting browser sees, and what an
//! answer nobody can use turns into. Then the reading of the model's answer itself.
mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{app_on, call, who};
use foliolum_api::proofread::{Ai, AiError, Checked, Relay, proofread, suggestions};
use foliolum_api::store::Memory;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

/// An AI that gives `answer` once it is let go (one permit per answer).
struct Held {
    go: Arc<Semaphore>,
    answer: &'static str,
}

impl Ai for Held {
    async fn complete(&self, _system: &str, _user: &str) -> Result<String, AiError> {
        self.go.acquire().await.unwrap().forget();
        Ok(self.answer.into())
    }
}

fn held(answer: &'static str) -> (Arc<Semaphore>, axum::Router) {
    let go = Arc::new(Semaphore::new(0));
    (go.clone(), app_on(Memory::default(), Some(Held { go, answer })).1)
}

async fn start(r: &axum::Router, sub: &str) -> (StatusCode, Value) {
    call(r, "POST", "/api/proofread", Some(&who(sub)), Some(json!({"text": "teh"}))).await
}

async fn ask(r: &axum::Router, sub: &str, started: &Value) -> Value {
    let (s, v) = call(r, "GET", &format!("/api/proofread/{}", started["job"].as_str().unwrap()), Some(&who(sub)), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

/// Asks until the job has finished.
async fn finish(r: &axum::Router, sub: &str, started: &Value) -> Value {
    for _ in 0..400 {
        let v = ask(r, sub, started).await;
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the check never finished");
}

#[tokio::test]
async fn two_checks_run_at_once_a_third_is_told_to_wait_and_a_finished_one_makes_room() {
    let (go, r) = held(r#"{"fixes":[]}"#);
    let (s, one) = start(&r, "a").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, two) = start(&r, "b").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, busy) = start(&r, "c").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(busy["error"].as_str().unwrap().contains("busy"), "{busy}");
    // Asking does not end a running job: it can be asked after again.
    for _ in 0..2 {
        assert_eq!(ask(&r, "a", &one).await, json!({"status": "running"}));
    }
    go.add_permits(2);
    for (sub, job) in [("a", &one), ("b", &two)] {
        assert_eq!(finish(&r, sub, job).await, json!({"status": "done", "suggestions": []}));
    }
    // The jobs hold their slots a moment past their answers.
    tokio::task::yield_now().await;
    assert_eq!(start(&r, "c").await.0, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn an_answer_nobody_can_use_fails_the_job_without_showing_it() {
    let (go, r) = held("Certainly! SECRET ramblings, no JSON.");
    let (_, job) = start(&r, "a").await;
    go.add_permits(1);
    let v = finish(&r, "a", &job).await;
    assert_eq!(v["status"], "failed");
    let msg = v["error"].as_str().unwrap();
    assert!(msg.contains("didn't make sense") && !msg.contains("SECRET"), "{msg}");
}

#[tokio::test]
async fn without_a_relay_proofreading_is_off_and_the_app_is_told() {
    let r = app_on(Memory::default(), None::<Relay>).1;
    let (s, e) = start(&r, "a").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(e["error"].as_str().unwrap().contains("isn't available"), "{e}");
    assert_eq!(call(&r, "GET", "/api/me", Some(&who("a")), None).await.1["proofreading"], false);
}

#[tokio::test]
async fn blank_text_never_reaches_the_model() {
    struct Never;
    impl Ai for Never {
        async fn complete(&self, _: &str, _: &str) -> Result<String, AiError> {
            panic!("asked about blank text")
        }
    }
    assert_eq!(proofread(&Never, " \n\t ").await, Ok(Checked::default()));
}

#[test]
fn an_answer_is_read_only_if_it_holds_a_fixes_list() {
    for bad in ["", "}{", "} then {", r#"{"fixes":"none"}"#, r#"{"other":[]}"#, r#"{"fixes":["#] {
        assert_eq!(suggestions("teh", bad), Err(AiError::Bad("no fixes object".into())), "{bad:?}");
    }
    // Models often wrap it in a code fence.
    assert_eq!(suggestions("teh", "```json\n{\"fixes\":[]}\n```"), Ok(vec![]));
}

#[test]
fn a_fix_may_delete_words_or_lack_a_reason_but_must_say_what_it_changes() {
    let s = suggestions("the the Mass", r#"{"fixes":[{"find":"the the","replace":"the"},{"replace":"x"},{"find":" Mass"}]}"#).unwrap();
    assert_eq!(s.len(), 2);
    assert_eq!((s[0].replacement.as_str(), s[0].reason.as_str()), ("the", ""));
    assert_eq!((s[1].original.as_str(), s[1].replacement.as_str()), (" Mass", ""));
}

#[test]
fn an_answer_is_cut_to_60_fixes_and_a_reason_to_120_characters() {
    let words: Vec<String> = (100..170).map(|n| format!("w{n}")).collect();
    let why = "é".repeat(200);
    let fixes: Vec<Value> = words.iter().map(|w| json!({"find": w, "replace": "x", "why": why})).collect();
    let s = suggestions(&words.join(" "), &json!({ "fixes": fixes }).to_string()).unwrap();
    assert_eq!(s.len(), 60);
    assert_eq!(s[59].original, "w159");
    assert!(s.iter().all(|x| x.reason.chars().count() == 120));
}

#[tokio::test]
async fn a_list_cut_at_the_most_that_is_shown_says_there_were_more() {
    for (count, more) in [(60, Value::Null), (61, Value::Bool(true))] {
        let fixes: Vec<Value> = (0..count).map(|_| json!({"find": "teh", "replace": "the"})).collect();
        let (go, r) = held(json!({ "fixes": fixes }).to_string().leak());
        let (_, job) = start(&r, "a").await;
        go.add_permits(1);
        let v = finish(&r, "a", &job).await;
        assert_eq!((&v["status"], &v["more"]), (&json!("done"), &more), "{count}");
    }
}
