//! The sign-in verifier against a JWKS served on a loopback port: key loading, the refetch throttle and
//! which claim becomes the caller's name. These are the cases mutation tier 1 (`src/auth.rs`) needs.
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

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
