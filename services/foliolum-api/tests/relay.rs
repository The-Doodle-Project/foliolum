//! The relay client against a one-shot HTTP server made here: what it sends, and how each kind of
//! answer is read.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

use foliolum_api::proofread::{Ai, AiError, MAX_TOKENS, Relay};
use serde_json::{Value, json};

/// Serves one request with `status` and `body`; the request it got comes back on the channel.
fn serve(status: u16, body: String) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = sock.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got).to_string();
            if let Some(split) = text.find("\r\n\r\n") {
                let len = text[..split]
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if got.len() >= split + 4 + len || n == 0 {
                    break;
                }
            } else if n == 0 {
                break;
            }
        }
        tx.send(String::from_utf8_lossy(&got).to_string()).unwrap();
        let resp =
            format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        sock.write_all(resp.as_bytes()).unwrap();
    });
    (url, rx)
}

async fn ask(status: u16, body: Value) -> (Result<String, AiError>, String) {
    ask_raw(status, body.to_string()).await
}

async fn ask_raw(status: u16, body: String) -> (Result<String, AiError>, String) {
    let (url, rx) = serve(status, body);
    let relay = Relay::new(&url, "s3cret-key", "the-model");
    let out = relay.complete("be brief", "hello there").await;
    // A client that never connects must fail the assertion, not hang the test (a mutant that skips the call).
    (out, rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_default())
}

fn choice(content: &str, reasoning: Option<&str>, finish: &str) -> Value {
    let mut message = json!({"content": content});
    if let Some(r) = reasoning {
        message["reasoning_content"] = json!(r);
    }
    json!({"choices": [{"message": message, "finish_reason": finish}]})
}

#[tokio::test]
async fn the_answer_is_the_message_content_and_the_request_is_the_chat_call() {
    let (out, req) = ask(200, choice("the answer", None, "stop")).await;
    assert_eq!(out, Ok("the answer".to_string()));
    assert!(req.starts_with("POST /v1/chat/completions "), "{req}");
    assert!(req.to_ascii_lowercase().contains("authorization: bearer s3cret-key"), "{req}");
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["model"], "the-model");
    assert_eq!(body["max_tokens"], MAX_TOKENS);
    assert_eq!(body["temperature"], 0);
    assert_eq!(body["messages"][0], json!({"role": "system", "content": "be brief"}));
    assert_eq!(body["messages"][1], json!({"role": "user", "content": "hello there"}));
}

#[tokio::test]
async fn an_answer_cut_off_by_the_token_limit_is_still_read_when_it_has_content() {
    // Content present, finish_reason "length": a (truncated) answer, not "ran out before answering".
    assert_eq!(ask(200, choice("partial", None, "length")).await.0, Ok("partial".to_string()));
}

#[tokio::test]
async fn an_empty_content_falls_back_to_the_reasoning_beside_it() {
    assert_eq!(ask(200, choice("  ", Some("from reasoning"), "stop")).await.0, Ok("from reasoning".to_string()));
}

#[tokio::test]
async fn running_out_of_tokens_before_answering_is_a_bad_answer() {
    assert_eq!(ask(200, choice("", Some("thinking..."), "length")).await.0, Err(AiError::Bad("ran out of tokens".into())));
    assert_eq!(ask(200, choice("", None, "length")).await.0, Err(AiError::Bad("ran out of tokens".into())));
}

#[tokio::test]
async fn nothing_to_read_is_unavailable() {
    assert_eq!(ask(200, choice("", None, "stop")).await.0, Err(AiError::Unavailable));
    assert_eq!(ask(200, json!({"choices": []})).await.0, Err(AiError::Unavailable));
}

#[tokio::test]
async fn an_error_status_is_unavailable_whatever_the_body_says() {
    for status in [429, 500, 503, 302] {
        assert_eq!(ask(status, choice("looks fine", None, "stop")).await.0, Err(AiError::Unavailable), "{status}");
    }
    assert_eq!(ask(201, choice("fine", None, "stop")).await.0, Ok("fine".to_string()));
}

#[tokio::test]
async fn an_answer_that_is_not_json_is_bad() {
    assert_eq!(ask_raw(200, "<html>".into()).await.0, Err(AiError::Bad("not JSON".into())));
}

#[tokio::test]
async fn a_relay_that_is_not_there_is_unavailable() {
    // Port 1 is never listening, so the connection is refused at once.
    let url = "http://127.0.0.1:1";
    assert_eq!(Relay::new(url, "k", "m").complete("s", "u").await, Err(AiError::Unavailable));
}
