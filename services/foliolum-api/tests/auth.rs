//! The sign-in verifier against a JWKS served on a loopback port: key loading, the refetch throttle and
//! which claim becomes the caller's name. These are the cases mutation tier 1 (`src/auth.rs`) needs.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

use axum::Router;
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use foliolum_api::auth::{Caller, Verifier};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use rsa::pkcs1::EncodeRsaPrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use serde_json::{Value, json};

const ISS: &str = "https://sso.example/oidc";
const AUD: &str = "foliolum-app";

/// The signing key and its public half as JWK `n` and `e`.
fn key() -> &'static (EncodingKey, String, String) {
    static K: OnceLock<(EncodingKey, String, String)> = OnceLock::new();
    K.get_or_init(|| {
        let private = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let pem = private.to_pkcs1_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let public = private.to_public_key();
        let n = URL_SAFE_NO_PAD.encode(public.n().to_bytes_be());
        let e = URL_SAFE_NO_PAD.encode(public.e().to_bytes_be());
        (EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap(), n, e)
    })
}

fn token(kid: &str, claims: Value) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let mut h = Header::new(Algorithm::RS256);
    h.kid = Some(kid.into());
    let mut c = json!({"iss": ISS, "aud": AUD, "sub": "s1", "exp": now + 300, "iat": now});
    c.as_object_mut().unwrap().extend(claims.as_object().unwrap().clone());
    encode(&h, &c, &key().0).unwrap()
}

/// Serves `jwks` on 127.0.0.1 (port 0: the runners share a network namespace) and counts the fetches.
async fn jwks_server(jwks: Value) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = Router::new().route(
        "/jwks",
        get(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let body = jwks.clone();
            async move { axum::Json(body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/jwks"), hits)
}

fn rsa_jwk(kid: &str) -> Value {
    json!({"kid": kid, "kty": "RSA", "n": key().1, "e": key().2})
}

#[tokio::test]
async fn rsa_keys_load_from_the_jwks_and_other_key_types_are_skipped() {
    // An EC entry under the same kid must not stand in for the RSA key, and must not be loaded at all.
    let (url, hits) = jwks_server(json!({"keys": [rsa_jwk("k1"), {"kid": "e1", "kty": "EC", "n": key().1, "e": key().2}]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    let who = v.verify(&token("k1", json!({"email": "a@example.org", "name": "Ann"}))).await;
    assert_eq!(who, Some(Caller { sub: "s1".into(), email: "a@example.org".into(), name: "Ann".into() }));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(v.verify(&token("e1", json!({}))).await, None, "a non-RSA JWK is never a signing key");
}

#[tokio::test]
async fn an_unknown_key_id_fetches_the_jwks_at_most_once_a_minute() {
    let (url, hits) = jwks_server(json!({"keys": [rsa_jwk("k1")]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    for _ in 0..3 {
        assert_eq!(v.verify(&token("nope", json!({}))).await, None);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1, "a stream of bad key ids must not hammer the identity provider");
    // A known key after that is served from what was loaded, with no new fetch.
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_name_is_the_name_claim_then_the_username_and_never_an_email() {
    let (url, _) = jwks_server(json!({"keys": [rsa_jwk("k1")]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    let name = |claims: Value| {
        let t = token("k1", claims);
        let v = &v;
        async move { v.verify(&t).await.map(|c| c.name) }
    };
    let all = json!({"name": "Ann Smith", "preferred_username": "asmith", "email": "a@example.org"});
    assert_eq!(name(all).await.as_deref(), Some("Ann Smith"));
    assert_eq!(name(json!({"preferred_username": "asmith", "email": "a@example.org"})).await.as_deref(), Some("asmith"));
    assert_eq!(name(json!({"email": "a@example.org"})).await.as_deref(), Some(""));
    let email_as_name = json!({"name": "a@example.org", "preferred_username": "asmith", "email": "a@example.org"});
    assert_eq!(name(email_as_name).await.as_deref(), Some("asmith"));
    assert_eq!(name(json!({"preferred_username": "a@example.org"})).await.as_deref(), Some(""));
}

/// A server that answers every request with `status` and `body`, and counts them.
async fn answering(status: u16, body: &'static str) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let status = axum::http::StatusCode::from_u16(status).unwrap();
    let app = Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async move { (status, body) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, hits)
}

#[tokio::test]
async fn nobody_gets_in_while_the_keys_cannot_be_read_and_a_failure_is_not_retried_at_once() {
    for (status, body) in [(500, r#"{"keys":[]}"#), (200, "<html>"), (200, r#"{"keys":"none"}"#)] {
        let (url, hits) = answering(status, body).await;
        let v = Verifier::new(ISS, AUD, &url);
        for _ in 0..3 {
            assert_eq!(v.verify(&token("k1", json!({}))).await, None, "{status} {body}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "{status} {body}");
    }
    // Port 1 is never listening.
    assert_eq!(Verifier::new(ISS, AUD, "http://127.0.0.1:1/jwks").verify(&token("k1", json!({}))).await, None);
}

#[tokio::test]
async fn an_unreadable_key_does_not_hide_the_good_ones() {
    let bad = json!({"kid": "bad", "kty": "RSA", "n": "!!", "e": "!!"});
    let (url, _) = jwks_server(json!({"keys": [bad, {"kid": "bare"}, rsa_jwk("k1")]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    assert_eq!(v.verify(&token("bad", json!({}))).await, None);
}

#[tokio::test]
async fn only_an_rs256_token_from_our_issuer_that_names_someone_is_believed() {
    let (url, _) = jwks_server(json!({"keys": [rsa_jwk("k1")]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let claims = json!({"iss": ISS, "aud": AUD, "sub": "s1", "exp": now + 300});
    // The classic confusion: an HMAC "signed" with the public key, which anyone can read.
    for secret in [key().1.as_bytes(), b"".as_slice()] {
        let mut h = Header::new(Algorithm::HS256);
        h.kid = Some("k1".into());
        let forged = encode(&h, &claims, &EncodingKey::from_secret(secret)).unwrap();
        assert_eq!(v.verify(&forged).await, None);
    }
    let mut h = Header::new(Algorithm::RS512);
    h.kid = Some("k1".into());
    assert_eq!(v.verify(&encode(&h, &claims, &key().0).unwrap()).await, None, "another algorithm, though the right key");
    let no_kid = encode(&Header::new(Algorithm::RS256), &claims, &key().0).unwrap();
    assert_eq!(v.verify(&no_kid).await, None, "no key id");

    for (why, wrong) in [
        ("another issuer", json!({"iss": "https://evil.example/oidc"})),
        ("nobody", json!({"sub": ""})),
        ("not valid yet", json!({"nbf": now + 120})),
        ("expired past the leeway", json!({"exp": now - 60})),
    ] {
        assert_eq!(v.verify(&token("k1", wrong)).await, None, "{why}");
    }
    // Clocks differ a little: 30 seconds either way is let through.
    for ok in [json!({"exp": now - 10}), json!({"nbf": now + 10})] {
        assert!(v.verify(&token("k1", ok.clone())).await.is_some(), "{ok}");
    }
    // Someone else's signature on otherwise good claims.
    let good = token("k1", json!({}));
    let other = token("k1", json!({"sub": "s2"}));
    let spliced = format!("{}.{}", good.rsplit_once('.').unwrap().0, other.rsplit_once('.').unwrap().1);
    assert_eq!(v.verify(&spliced).await, None);
}

#[tokio::test]
async fn a_very_long_name_is_cut_to_120_characters() {
    let (url, _) = jwks_server(json!({"keys": [rsa_jwk("k1")]})).await;
    let v = Verifier::new(ISS, AUD, &url);
    let who = v.verify(&token("k1", json!({"name": "é".repeat(500)}))).await.unwrap();
    assert_eq!(who.name, "é".repeat(120));
}

/// Serves whatever `jwks` holds at the time of asking.
async fn changing(jwks: Arc<Mutex<Value>>) -> String {
    let app = Router::new().fallback(move || {
        let body = jwks.lock().unwrap().clone();
        async move { axum::Json(body) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn a_withdrawn_key_stops_working_once_the_keys_are_old() {
    let jwks = Arc::new(Mutex::new(json!({"keys": [rsa_jwk("k1")]})));
    let v = Verifier::new(ISS, AUD, &changing(jwks.clone()).await).with_ages(Duration::ZERO, Duration::ZERO);
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    *jwks.lock().unwrap() = json!({"keys": [rsa_jwk("k2")]});
    assert_eq!(v.verify(&token("k1", json!({}))).await, None);
    assert!(v.verify(&token("k2", json!({}))).await.is_some());
}

#[tokio::test]
async fn young_keys_are_served_from_memory_and_old_ones_are_read_again() {
    let (url, hits) = jwks_server(json!({"keys": [rsa_jwk("k1")]})).await;
    // No retry pause, so only the keys' age can keep a second call from fetching.
    let v = Verifier::new(ISS, AUD, &url).with_ages(Duration::from_secs(5), Duration::ZERO);
    for _ in 0..2 {
        assert!(v.verify(&token("k1", json!({}))).await.is_some());
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1, "young keys are not asked for again");
    tokio::time::sleep(Duration::from_millis(5100)).await;
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    assert_eq!(hits.load(Ordering::SeqCst), 2, "old keys are");
}

#[tokio::test]
async fn an_empty_or_unreadable_key_list_does_not_replace_good_keys() {
    let jwks = Arc::new(Mutex::new(json!({"keys": [rsa_jwk("k1")]})));
    let v = Verifier::new(ISS, AUD, &changing(jwks.clone()).await).with_ages(Duration::ZERO, Duration::ZERO);
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    for bad in [json!({"keys": []}), json!({"keys": [{"kid": "e1", "kty": "EC"}]}), json!({"oops": true})] {
        *jwks.lock().unwrap() = bad.clone();
        assert!(v.verify(&token("k1", json!({}))).await.is_some(), "{bad}");
    }
}

/// Answers its first request at once with `k1`; later ones wait for a permit, then list `k1` and `k2`.
async fn stalling(gate: Arc<Semaphore>) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = Router::new().fallback(move || {
        let first = counter.fetch_add(1, Ordering::SeqCst) == 0;
        let gate = gate.clone();
        async move {
            if first {
                return axum::Json(json!({"keys": [rsa_jwk("k1")]}));
            }
            gate.acquire().await.unwrap().forget();
            axum::Json(json!({"keys": [rsa_jwk("k1"), rsa_jwk("k2")]}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, hits)
}

#[tokio::test]
async fn a_stuck_fetch_holds_up_only_those_who_need_its_answer() {
    let gate = Arc::new(Semaphore::new(0));
    let (url, hits) = stalling(gate.clone()).await;
    let v = Arc::new(Verifier::new(ISS, AUD, &url).with_ages(Duration::ZERO, Duration::ZERO));
    assert!(v.verify(&token("k1", json!({}))).await.is_some());
    let ask = |kid: &str| {
        let (v, t) = (v.clone(), token(kid, json!({})));
        tokio::spawn(async move { v.verify(&t).await })
    };
    let refetching = ask("k1");
    while hits.load(Ordering::SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The key is held, if old: no waiting.
    let held = tokio::time::timeout(Duration::from_secs(2), ask("k1")).await;
    assert!(held.expect("a held key waited for the fetch").unwrap().is_some());
    // A key id not yet held waits for the answer instead of being turned away.
    let unknown = ask("k2");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!unknown.is_finished());
    gate.add_permits(10);
    assert!(unknown.await.unwrap().is_some());
    assert!(refetching.await.unwrap().is_some());
}
