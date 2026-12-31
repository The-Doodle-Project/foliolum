//! A parish's people and invite links, for its admins (#98), and what a link joins (#101).
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::Caller;
use crate::proofread::Ai;
use crate::store::{Guarded, Role, Store};
use crate::{ApiError, App, Res, St, TokenBody, hash, internal, member, now};

async fn admin<S: Store, A: Ai>(app: &App<S, A>, sub: &str, parish: Uuid) -> Res<()> {
    if member(app, sub, parish).await? != Role::Admin {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Only the parish's admins can do that."));
    }
    Ok(())
}

pub(crate) async fn list<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    admin(&app, &c.sub, id).await?;
    Ok(Json(json!({"members": app.store.members(id).await.map_err(internal)?})))
}

pub(crate) async fn remove<S: Store, A: Ai>(
    State(app): State<Arc<App<S, A>>>,
    Extension(c): Extension<Caller>,
    Path((id, sub)): Path<(Uuid, String)>,
) -> Res<StatusCode> {
    admin(&app, &c.sub, id).await?;
    match app.store.remove_member(&c.sub, id, &sub).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(Guarded::Refused) => Err(ApiError::new(StatusCode::CONFLICT, "An admin can't be removed. They can leave the parish themselves.")),
        Err(Guarded::Store(e)) => Err(internal(e)),
    }
}

pub(crate) async fn invites<S: Store, A: Ai>(State(app): St<S, A>, Extension(c): Extension<Caller>, Path(id): Path<Uuid>) -> Res<Json<Value>> {
    admin(&app, &c.sub, id).await?;
    let list: Vec<Value> = app
        .store
        .invites(id, now())
        .await
        .map_err(internal)?
        .into_iter()
        .map(|i| json!({"id": URL_SAFE_NO_PAD.encode(i.hash), "expires": i.expires, "uses_left": i.uses_left}))
        .collect();
    Ok(Json(json!({"invites": list})))
}

pub(crate) async fn revoke<S: Store, A: Ai>(
    State(app): St<S, A>,
    Extension(c): Extension<Caller>,
    Path((id, invite)): Path<(Uuid, String)>,
) -> Res<StatusCode> {
    admin(&app, &c.sub, id).await?;
    let gone = || ApiError::new(StatusCode::NOT_FOUND, "That invite link is already gone.");
    let hash = URL_SAFE_NO_PAD.decode(invite).map_err(|_| gone())?;
    if app.store.revoke_invite(id, &hash).await.map_err(internal)? { Ok(StatusCode::NO_CONTENT) } else { Err(gone()) }
}

/// The name of the parish a link joins, so the person can be asked before joining it.
pub(crate) async fn preview<S: Store, A: Ai>(State(app): St<S, A>, Json(b): Json<TokenBody>) -> Res<Json<Value>> {
    match app.store.invite_parish(hash(b.token.trim()), now()).await.map_err(internal)? {
        Some(name) => Ok(Json(json!({"name": name}))),
        None => Err(ApiError::new(StatusCode::GONE, "That invite link has expired or been used up. Ask for a new one.")),
    }
}
