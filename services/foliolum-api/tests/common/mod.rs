//! Shared by the API tests: ID tokens signed by a key made here, and a way to call the router.
#![allow(dead_code)]
pub mod db;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use foliolum_api::auth::Verifier;
use foliolum_api::proofread::Ai;
use foliolum_api::store::Store;
use foliolum_api::{App, router};
use http_body_util::BodyExt as _;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, encode};
use rsa::pkcs1::EncodeRsaPrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

pub const ISS: &str = "https://sso.example/oidc";
pub const AUD: &str = "foliolum-app";

pub fn keys() -> &'static (EncodingKey, DecodingKey) {
    static K: OnceLock<(EncodingKey, DecodingKey)> = OnceLock::new();
    K.get_or_init(|| {
        let private = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let pem = private.to_pkcs1_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let public = private.to_public_key();
        let n = URL_SAFE_NO_PAD.encode(public.n().to_bytes_be());
        let e = URL_SAFE_NO_PAD.encode(public.e().to_bytes_be());
        (EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap(), DecodingKey::from_rsa_components(&n, &e).unwrap())
    })
}

pub fn token(sub: &str, aud: &str, exp_in: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let mut h = Header::new(Algorithm::RS256);
    h.kid = Some("k1".into());
    let claims = json!({"iss": ISS, "aud": aud, "sub": sub, "exp": now + exp_in, "iat": now, "email": format!("{sub}@example.org"), "name": format!("Person {sub}")});
    encode(&h, &claims, &keys().0).unwrap()
}

/// A valid token for `sub`.
pub fn who(sub: &str) -> String {
    token(sub, AUD, 300)
}

/// The app on `store`, and its router.
pub fn app_on<S: Store, A: Ai>(store: S, ai: Option<A>) -> (Arc<App<S, A>>, axum::Router) {
    let verifier = Verifier::fixed(ISS, AUD, HashMap::from([("k1".to_string(), keys().1.clone())]));
    let app = Arc::new(App::new(store, verifier, ai));
    let r = router(app.clone());
    (app, r)
}

/// Sends a request with a raw body.
pub async fn send(app: &axum::Router, method: &str, path: &str, who: Option<&str>, body: Option<String>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(t) = who {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req.header("content-type", "application/json").body(Body::from(b)).unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Sends a request with a raw body and the given content type.
pub async fn send_typed(app: &axum::Router, path: &str, who: Option<&str>, content_type: &str, body: String) -> StatusCode {
    let mut req = Request::builder().method("POST").uri(path).header("content-type", content_type);
    if let Some(t) = who {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap().status()
}

pub async fn call(app: &axum::Router, method: &str, path: &str, who: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    send(app, method, path, who, body.map(|b| b.to_string())).await
}

/// A one-shot HTTP server on 127.0.0.1 (any free port) that answers its first request with a 200
/// and `body`; its base URL.
pub fn serve_once(body: String) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = sock.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got).to_string();
            let Some(split) = text.find("\r\n\r\n") else {
                if n == 0 {
                    break;
                }
                continue;
            };
            let len = text[..split]
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            if got.len() >= split + 4 + len || n == 0 {
                break;
            }
        }
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        sock.write_all(resp.as_bytes()).unwrap();
    });
    url
}
