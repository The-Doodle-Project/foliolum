//! Foliolum's backend, served same-origin at app.foliolum.app/api (the app image's nginx passes
//! `/api/` here). See `README.md` beside this crate.
pub mod auth;
pub mod measures;
mod members;
pub mod pg;
pub mod proofread;
pub mod store;
pub mod telemetry;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use auth::{Caller, Verifier};
use measures::Measures;
use proofread::{Ai, AiError};
use store::{Guarded, InviteError, Role, Saved, Store};

/// Limits, kept small: this serves parish offices, not a public API.
pub mod limits {
    /// Parishes one person may start.
    pub const PARISHES_PER_PERSON: i64 = 5;
    pub const TEMPLATES_PER_PARISH: usize = 200;
    /// A template's .designcraft bytes.
    pub const TEMPLATE_BYTES: usize = 8 * 1024 * 1024;
    pub const NAME_CHARS: usize = 120;
    pub const INVITE_DAYS: i64 = 14;
    pub const INVITE_USES: i32 = 25;
    /// Template bytes one account may keep saved, across its parishes.
    pub const ACCOUNT_BYTES: u64 = 200 * 1024 * 1024;
    /// Template requests worked on at once: each holds tens of MB, and the service has 128 MB.
    pub const TEMPLATE_REQUESTS_AT_ONCE: usize = 2;
    /// The last free proofreading slot is kept for someone with no more than this many checks this hour.
    pub const PROOFREADS_BEFORE_YIELDING: usize = 10;
    /// Proofreading requests per person per hour (the relay's own limit is per app).
    pub const PROOFREADS_PER_HOUR: usize = 40;
    /// Proofreading requests in flight at once, matching the relay's limit for this app.
    pub const PROOFREADS_AT_ONCE: usize = 2;
    /// How long a finished proofreading job's answer waits to be collected.
    pub const PROOFREAD_KEEP_SECS: u64 = 15 * 60;
}

/// A proofreading check running in the background (#72): the browser starts it, then asks after
/// it every few seconds, so no request waits on the model (Cloudflare ends any request at 100 s).
/// Jobs live in memory: a restart loses them, and the browser is told to try again.
struct Job {
    sub: String,
    at: Instant,
    state: JobState,
}

enum JobState {
    Running,
    Done(proofread::Checked),
    Failed(String),
}

pub struct App<S, A> {
    pub store: S,
    pub verifier: Verifier,
    /// None when no relay is configured: proofreading answers 503.
    pub ai: Option<A>,
    /// Goes nowhere unless telemetry was set up first (`telemetry::init`).
    pub measures: Measures,
    proofreads: Mutex<HashMap<String, VecDeque<Instant>>>,
    in_flight: Arc<tokio::sync::Semaphore>,
    jobs: Mutex<HashMap<Uuid, Job>>,
    templates_busy: tokio::sync::Semaphore,
}

impl<S: Store, A: Ai> App<S, A> {
    pub fn new(store: S, verifier: Verifier, ai: Option<A>) -> App<S, A> {
        App {
            store,
            verifier,
            ai,
            measures: Measures::new(&opentelemetry::global::meter("foliolum-api")),
            proofreads: Mutex::default(),
            in_flight: Arc::new(tokio::sync::Semaphore::new(limits::PROOFREADS_AT_ONCE)),
            jobs: Mutex::default(),
            templates_busy: tokio::sync::Semaphore::new(limits::TEMPLATE_REQUESTS_AT_ONCE),
        }
    }

    /// One more proofread for `sub` this hour, if they have any left: how many that makes.
    fn proofread_allowed(&self, sub: &str) -> Option<usize> {
        let mut all = self.proofreads.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        all.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < Duration::from_secs(3600)));
        let q = all.entry(sub.to_string()).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(3600)) {
            q.pop_front();
        }
        if q.len() >= limits::PROOFREADS_PER_HOUR {
            return None;
        }
        q.push_back(now);
        Some(q.len())
    }

    fn checking(&self, sub: &str) -> bool {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.values()
            .any(|j| j.sub == sub && matches!(j.state, JobState::Running) && j.at.elapsed() < Duration::from_secs(limits::PROOFREAD_KEEP_SECS))
    }

    /// A slot for one more check, or why not. One account has one check running, and the last free
    /// slot goes only to someone who has not been checking much, so two accounts can't hold the service.
    fn proofread_slot(&self, sub: &str) -> Res<tokio::sync::OwnedSemaphorePermit> {
        if self.checking(sub) {
            return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "Your last check is still running. Try again when it finishes."));
        }
        let Some(used) = self.proofread_allowed(sub) else {
            return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "That's a lot of proofreading for one hour. Try again a little later."));
        };
        let busy = || ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Proofreading is busy. Try again in a moment.");
        if used > limits::PROOFREADS_BEFORE_YIELDING && self.in_flight.available_permits() < limits::PROOFREADS_AT_ONCE {
            return Err(busy());
        }
        self.in_flight.clone().try_acquire_owned().map_err(|_| busy())
    }
}

pub struct ApiError(StatusCode, String);

impl ApiError {
    fn new(status: StatusCode, msg: impl Into<String>) -> ApiError {
        ApiError(status, msg.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

fn internal(e: String) -> ApiError {
    tracing::error!("store: {e}");
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on our side. Try again in a minute.")
}

type Res<T> = Result<T, ApiError>;
type St<S, A> = State<Arc<App<S, A>>>;

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

/// The signed-in caller, recorded in `users`.
async fn caller<S: Store, A: Ai>(app: &App<S, A>, headers: &HeaderMap) -> Res<Caller> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Sign in first."))?;
    let c =
        app.verifier.verify(token.trim()).await.ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Your sign-in has run out. Sign in again."))?;
    app.store.upsert_user(&c.sub, &c.email, &c.name).await.map_err(internal)?;
    Ok(c)
}

async fn member<S: Store, A: Ai>(app: &App<S, A>, sub: &str, parish: Uuid) -> Res<Role> {
    app.store.role(sub, parish).await.map_err(internal)?.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "You're not in that parish."))
}

fn name(raw: &str, what: &str) -> Res<String> {
    let n = raw.trim();
    if n.is_empty() || n.chars().count() > limits::NAME_CHARS || n.chars().any(char::is_control) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, format!("Give the {what} a name of up to {} characters.", limits::NAME_CHARS)));
    }
    Ok(n.to_string())
}

/// Signs the caller in before anything else sees the request, so a body that is the wrong type,
/// malformed or too big (the handlers' extractors) is never looked at for someone who is not
/// signed in: they get 401, always.
async fn authenticate<S: Store, A: Ai>(State(app): St<S, A>, mut req: Request, next: Next) -> Response {
    match caller(&app, req.headers()).await {
        Ok(c) => {
            req.extensions_mut().insert(c);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

/// A few template requests at a time: the body is read only once there is room for it.
async fn template_turn<S: Store, A: Ai>(State(app): St<S, A>, req: Request, next: Next) -> Response {
    match tokio::time::timeout(Duration::from_secs(20), app.templates_busy.acquire()).await {
        Ok(Ok(_turn)) => next.run(req).await,
        _ => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Foliolum's server is busy. Try again in a moment.").into_response(),
    }
}

pub fn router<S: Store, A: Ai>(app: Arc<App<S, A>>) -> Router {
    let turn = middleware::from_fn_with_state(app.clone(), template_turn::<S, A>);
    let signed_in = Router::new()
        .route("/api/me", get(me::<S, A>))
        .route("/api/parishes", post(create_parish::<S, A>))
        .route("/api/parishes/{id}/invites", get(members::invites::<S, A>).post(create_invite::<S, A>))
        .route("/api/parishes/{id}/invites/{invite}", delete(members::revoke::<S, A>))
        .route("/api/parishes/{id}/members", get(members::list::<S, A>))
        .route("/api/parishes/{id}/members/{sub}", delete(members::remove::<S, A>))
        .route("/api/invites/preview", post(members::preview::<S, A>))
        .route("/api/parishes/{id}/membership", delete(leave::<S, A>))
        .route("/api/invites/accept", post(accept_invite::<S, A>))
        .route(
            measures::TEMPLATES,
            get(list_templates::<S, A>)
                .post(put_template::<S, A>)
                .layer(DefaultBodyLimit::max(limits::TEMPLATE_BYTES * 4 / 3 + 64 * 1024))
                .layer(turn.clone()),
        )
        .route("/api/templates/{id}", get(get_template::<S, A>).delete(delete_template::<S, A>).layer(turn))
        .route("/api/proofread", post(proofread::<S, A>).layer(DefaultBodyLimit::max(64 * 1024)))
        .route("/api/proofread/{id}", get(proofread_job::<S, A>))
        .route_layer(middleware::from_fn_with_state(app.clone(), authenticate::<S, A>))
        .route_layer(middleware::from_fn_with_state(app.measures.clone(), measures::count_saves));
    Router::new()
        .route("/api/health", get(|| async { "ok\n" }))
        .route("/api/ready", get(ready::<S, A>))
        .merge(signed_in)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(app)
}

async fn ready<S: Store, A: Ai>(State(app): St<S, A>) -> StatusCode {
    if app.store.ready().await { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }
}

async fn me<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>) -> Res<Json<Value>> {
    let parishes = app.store.memberships(&c.sub).await.map_err(internal)?;
    Ok(Json(json!({"sub": c.sub, "email": c.email, "name": c.name, "parishes": parishes, "proofreading": app.ai.is_some()})))
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

async fn create_parish<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Json(b): Json<NameBody>) -> Res<Json<Value>> {
    let n = name(&b.name, "parish")?;
    match app.store.create_parish(&c.sub, &n).await {
        Ok(m) => Ok(Json(json!(m))),
        Err(Guarded::Refused) => Err(ApiError::new(StatusCode::CONFLICT, format!("You can start up to {} parishes.", limits::PARISHES_PER_PERSON))),
        Err(Guarded::Store(e)) => Err(internal(e)),
    }
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

async fn create_invite<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    if member(&app, &c.sub, id).await? != Role::Admin {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Only the parish's admins can invite people."));
    }
    let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>());
    let expires = now() + limits::INVITE_DAYS * 86_400;
    match app.store.create_invite(id, &c.sub, hash(&token), expires, limits::INVITE_USES).await {
        Ok(()) => {}
        Err(Guarded::Refused) => return Err(ApiError::new(StatusCode::FORBIDDEN, "Only the parish's admins can invite people.")),
        Err(Guarded::Store(e)) => return Err(internal(e)),
    }
    Ok(Json(json!({"token": token, "expires": expires, "uses": limits::INVITE_USES})))
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

async fn accept_invite<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Json(b): Json<TokenBody>) -> Res<Json<Value>> {
    match app.store.accept_invite(hash(b.token.trim()), &c.sub, now()).await {
        Ok(m) => Ok(Json(json!(m))),
        Err(InviteError::Gone) => Err(ApiError::new(StatusCode::GONE, "That invite link has expired or been used up. Ask for a new one.")),
        Err(InviteError::Store(e)) => Err(internal(e)),
    }
}

async fn leave<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<StatusCode> {
    member(&app, &c.sub, id).await?;
    match app.store.leave(&c.sub, id).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(Guarded::Refused) => {
            Err(ApiError::new(StatusCode::CONFLICT, "You're this parish's only admin, and a parish has to keep an admin, so you can't leave it."))
        }
        Err(Guarded::Store(e)) => Err(internal(e)),
    }
}

async fn list_templates<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    member(&app, &c.sub, id).await?;
    let mut templates = app.store.templates(id).await.map_err(internal)?;
    for t in &mut templates {
        t.mine = t.saved_by_sub == c.sub;
    }
    Ok(Json(json!({"templates": templates})))
}

#[derive(Deserialize)]
struct TemplateBody {
    name: String,
    /// The .designcraft file, base64.
    document: String,
}

async fn put_template<S: Store, A: Ai>(
    State(app): St<S, A>,
    Extension(c): Extension<Caller>,
    Path(id): Path<Uuid>,
    Json(b): Json<TemplateBody>,
) -> Res<Json<Value>> {
    let role = member(&app, &c.sub, id).await?;
    let n = name(&b.name, "template")?;
    let doc = STANDARD.decode(b.document.as_bytes()).map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "The template didn't arrive whole."))?;
    if doc.is_empty() || doc.len() > limits::TEMPLATE_BYTES {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("A template can be up to {} MB.", limits::TEMPLATE_BYTES >> 20)));
    }
    // The delete rule, for replacing too (#98): otherwise a member overwrites a template and then may delete it.
    // The store checks it, and the limit, in the write itself, so two saves at once can't get past either.
    let refused = |status, why: String| Err(ApiError::new(status, why));
    match app.store.put_template(id, &c.sub, &n, &doc, now(), role != Role::Member).await.map_err(internal)? {
        Saved::As(tid) => Ok(Json(json!({"id": tid, "name": n}))),
        Saved::NotTheirs => {
            refused(StatusCode::FORBIDDEN, "Someone else saved a template with that name. Pick another name, or ask a parish admin.".into())
        }
        Saved::Full => {
            refused(StatusCode::CONFLICT, format!("A parish can keep up to {} templates. Delete one first.", limits::TEMPLATES_PER_PARISH))
        }
        Saved::OverQuota => {
            refused(StatusCode::CONFLICT, format!("Your saved templates would pass {} MB. Delete some you saved first.", limits::ACCOUNT_BYTES >> 20))
        }
    }
}

async fn get_template<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, "That template isn't there any more.");
    let t = app.store.template(id).await.map_err(internal)?.ok_or_else(not_found)?;
    if app.store.role(&c.sub, t.parish).await.map_err(internal)?.is_none() {
        return Err(not_found());
    }
    Ok(Json(json!({"id": id, "name": t.name, "document": STANDARD.encode(&t.document)})))
}

async fn delete_template<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<StatusCode> {
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, "That template isn't there any more.");
    let t = app.store.template(id).await.map_err(internal)?.ok_or_else(not_found)?;
    let role = app.store.role(&c.sub, t.parish).await.map_err(internal)?.ok_or_else(not_found)?;
    if app.store.delete_template(id, &c.sub, role != Role::Member).await.map_err(internal)? {
        return Ok(StatusCode::NO_CONTENT);
    }
    // Nothing was deleted: it has gone already, or it isn't theirs to delete.
    app.store.template(id).await.map_err(internal)?.ok_or_else(not_found)?;
    Err(ApiError::new(StatusCode::FORBIDDEN, "Only whoever saved it last, or a parish admin, can delete it."))
}

#[derive(Deserialize)]
struct TextBody {
    text: String,
}

const UNAVAILABLE: &str = "Proofreading isn't available right now. Try again later.";

/// Starts a check: 202 with the job to ask after at `GET /api/proofread/{job}`.
async fn proofread<S: Store, A: Ai>(
    State(app): St<S, A>,
    Extension(c): Extension<Caller>,
    Json(b): Json<TextBody>,
) -> Res<(StatusCode, Json<Value>)> {
    let unavailable = || ApiError::new(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
    if app.ai.is_none() {
        return Err(unavailable());
    }
    if b.text.chars().count() > proofread::MAX_CHARS {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Proofread up to {} characters at a time: select one text box.", proofread::MAX_CHARS),
        ));
    }
    let slot = app.proofread_slot(&c.sub)?;
    let id = Uuid::new_v4();
    {
        let mut jobs = app.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.retain(|_, j| j.at.elapsed() < Duration::from_secs(limits::PROOFREAD_KEEP_SECS));
        jobs.insert(id, Job { sub: c.sub, at: Instant::now(), state: JobState::Running });
    }
    let worker = app.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let Some(ai) = worker.ai.as_ref() else { return };
        let state = match proofread::proofread(ai, &b.text).await {
            Ok(s) => JobState::Done(s),
            Err(AiError::Unavailable) => JobState::Failed(UNAVAILABLE.into()),
            Err(AiError::Bad(why)) => {
                tracing::warn!("proofread: unusable answer ({why})");
                JobState::Failed("The proofreader's answer didn't make sense. Try again, or check a shorter piece of text.".into())
            }
        };
        if let Some(j) = worker.jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id) {
            j.at = Instant::now();
            j.state = state;
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({"job": id}))))
}

/// A check's progress: `running`, `done` with its suggestions, or `failed` with why (always 200,
/// so the message is never replaced on the way). A finished job is gone once collected; 404 for
/// one that is unknown, someone else's, or lost to a restart.
async fn proofread_job<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    let mut jobs = app.jobs.lock().unwrap_or_else(|e| e.into_inner());
    let gone = || ApiError::new(StatusCode::NOT_FOUND, "That check was lost (Foliolum's server restarted). Proofread again.");
    match jobs.get(&id) {
        Some(j) if j.sub == c.sub => {}
        _ => return Err(gone()),
    }
    if matches!(jobs.get(&id).map(|j| &j.state), Some(JobState::Running)) {
        return Ok(Json(json!({"status": "running"})));
    }
    Ok(Json(match jobs.remove(&id).map(|j| j.state) {
        Some(JobState::Done(c)) => {
            let mut done = json!({"status": "done", "suggestions": c.suggestions});
            if c.more {
                done["more"] = json!(true);
            }
            done
        }
        Some(JobState::Failed(e)) => json!({"status": "failed", "error": e}),
        _ => return Err(gone()),
    }))
}
