//! Who is calling: the Claviger ID token in `Authorization: Bearer …`, checked against Claviger's
//! JWKS (RS256), its issuer and Foliolum's client id. Claviger says who someone is; which parish
//! they belong to is ours ([`crate::store`]). The email is not verified (no mail is sent yet), so
//! nothing here grants anything by email.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub sub: String,
    pub email: String,
    pub name: String,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    preferred_username: String,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    #[serde(default)]
    kid: String,
    #[serde(default)]
    kty: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    e: String,
}

pub struct Verifier {
    issuer: String,
    client_id: String,
    jwks_url: Option<String>,
    http: reqwest::Client,
    /// Never held while the JWKS is being asked, so reading a held key does not wait for the network.
    keys: RwLock<Keys>,
    /// Held by the one request that is asking the JWKS; holds when it was last asked, whatever came of it.
    fetching: Mutex<Option<Instant>>,
    /// How old the loaded keys may get before they are fetched again.
    max_age: Duration,
    /// The least time between two fetches.
    retry: Duration,
}

/// The signing keys as last read from the JWKS.
#[derive(Default)]
struct Keys {
    known: HashMap<String, DecodingKey>,
    /// When `known` was read.
    loaded: Option<Instant>,
}

/// So that a key withdrawn at Claviger stops being believed within the hour.
const MAX_AGE: Duration = Duration::from_secs(3600);
/// How often an unknown key id, or old keys, may send us back to the JWKS.
const REFETCH: Duration = Duration::from_secs(60);

impl Verifier {
    pub fn new(issuer: &str, client_id: &str, jwks_url: &str) -> Verifier {
        Verifier {
            issuer: issuer.into(),
            client_id: client_id.into(),
            jwks_url: Some(jwks_url.into()),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default(),
            keys: RwLock::default(),
            fetching: Mutex::default(),
            max_age: MAX_AGE,
            retry: REFETCH,
        }
    }

    /// A verifier that knows only `keys` and never fetches (the tests).
    pub fn fixed(issuer: &str, client_id: &str, keys: HashMap<String, DecodingKey>) -> Verifier {
        let keys = RwLock::new(Keys { known: keys, ..Keys::default() });
        Verifier {
            issuer: issuer.into(),
            client_id: client_id.into(),
            jwks_url: None,
            http: reqwest::Client::new(),
            keys,
            fetching: Mutex::default(),
            max_age: MAX_AGE,
            retry: REFETCH,
        }
    }

    /// Other ages than an hour and a minute (the tests).
    pub fn with_ages(mut self, max_age: Duration, retry: Duration) -> Verifier {
        (self.max_age, self.retry) = (max_age, retry);
        self
    }

    /// The key `kid` names: from memory while the keys are young, else after asking the JWKS again.
    /// While one request is asking, the others use an old key they hold, and wait only for one they don't.
    async fn key(&self, kid: &str) -> Option<DecodingKey> {
        let Some(url) = self.jwks_url.as_ref() else { return self.held_key(kid).await };
        if let Some(k) = self.young_key(kid).await {
            return Some(k);
        }
        let held = self.held_key(kid).await;
        let mut tried = match (self.fetching.try_lock(), held) {
            (Ok(turn), _) => turn,
            (Err(_), Some(k)) => return Some(k),
            (Err(_), None) => self.fetching.lock().await,
        };
        if tried.is_none_or(|at| at.elapsed() >= self.retry) {
            *tried = Some(Instant::now());
            self.refetch(url).await;
        }
        self.held_key(kid).await
    }

    /// The held key `kid` names, however old.
    async fn held_key(&self, kid: &str) -> Option<DecodingKey> {
        self.keys.read().await.known.get(kid).cloned()
    }

    /// The held key `kid` names, while the keys are not due to be read again.
    async fn young_key(&self, kid: &str) -> Option<DecodingKey> {
        let keys = self.keys.read().await;
        keys.loaded.filter(|at| at.elapsed() < self.max_age)?;
        keys.known.get(kid).cloned()
    }

    /// Asks the JWKS again. The keys held stay in use unless it answers with a list that has keys in it.
    async fn refetch(&self, url: &str) {
        if let Some(fresh) = self.fetch(url).await {
            *self.keys.write().await = Keys { known: fresh, loaded: Some(Instant::now()) };
        }
    }

    /// The RSA signing keys the JWKS at `url` lists now, by key id, or None (logged) if it can't be read
    /// or lists none.
    async fn fetch(&self, url: &str) -> Option<HashMap<String, DecodingKey>> {
        let keys = self.load(url).await.inspect_err(|e| tracing::warn!("JWKS: {e}")).ok()?;
        if keys.is_empty() {
            tracing::warn!("JWKS: no signing keys listed; keeping any held");
            return None;
        }
        Some(keys)
    }

    async fn load(&self, url: &str) -> reqwest::Result<HashMap<String, DecodingKey>> {
        let jwks: Jwks = self.http.get(url).send().await?.error_for_status()?.json().await?;
        let rsa = jwks.keys.into_iter().filter(|k| k.kty == "RSA");
        let keys: HashMap<_, _> = rsa.filter_map(|k| Some((k.kid, DecodingKey::from_rsa_components(&k.n, &k.e).ok()?))).collect();
        tracing::info!("loaded {} signing keys from the JWKS", keys.len());
        Ok(keys)
    }

    /// The caller a bearer token names, or None if it isn't a valid Foliolum ID token.
    pub async fn verify(&self, token: &str) -> Option<Caller> {
        let header = decode_header(token).ok()?;
        if header.alg != Algorithm::RS256 {
            return None;
        }
        let key = self.key(header.kid.as_deref().unwrap_or("")).await?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_issuer(&[&self.issuer]);
        v.set_audience(&[&self.client_id]);
        v.leeway = 30;
        // Not-before too (off by default), so a token that isn't valid yet, or whose nbf is malformed, is refused.
        v.validate_nbf = true;
        let c = decode::<Claims>(token, &key, &v).ok()?.claims;
        if c.sub.is_empty() {
            return None;
        }
        // Other parish members see this name, so an email is never used as one (#93). Empty means no name.
        let name = [c.name, c.preferred_username].into_iter().find(|n| !n.is_empty() && !n.contains('@')).unwrap_or_default();
        Some(Caller { sub: c.sub, email: c.email, name: name.chars().take(120).collect() })
    }
}
