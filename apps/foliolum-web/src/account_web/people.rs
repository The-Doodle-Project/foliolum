//! The calls for signing out, joining a parish, and an admin's members and invite links.
use serde_json::json;

use super::{api, busy, done, fetch, now, remember};
use crate::account::{self, State, state};

/// Signs this browser out, and ends the refresh token at Claviger so a copy of it is no use.
pub(super) fn sign_out() {
    remember(None);
    let token = {
        let mut st = state();
        let token = st.tokens.take().map(|t| t.refresh_token).filter(|t| !t.is_empty());
        let (open, last_parish) = (st.open, std::mem::take(&mut st.last_parish));
        *st = State { open, last_parish, ..State::default() };
        st.message = "Signed out.".into();
        token
    };
    if let Some(token) = token {
        revoke(token);
    }
}

/// Ends a refresh token at Claviger.
pub(super) fn revoke(token: String) {
    wasm_bindgen_futures::spawn_local(async move {
        let body = account::revoke_request(&token);
        let (status, _) = fetch("POST", account::REVOKE, Some("application/x-www-form-urlencoded"), Some(body), None).await;
        if !(200..300).contains(&status) {
            log::warn!("account: the sign-in could not be ended at Claviger ({status})");
        }
    });
}

pub(super) fn preview_invite(token: String, ctx: egui::Context) {
    wasm_bindgen_futures::spawn_local(async move {
        match api("POST", "invites/preview", Some(json!({"token": token}))).await {
            Ok(v) => state().join = Some((token, v["name"].as_str().unwrap_or("a parish").to_string())),
            Err(e) => {
                let mut st = state();
                st.invite = None;
                st.message = e;
            }
        }
        ctx.request_repaint();
    });
}

/// A parish's members and invite links.
pub(super) async fn load_people(parish: String, ctx: &egui::Context) {
    let r = async {
        let members = api("GET", &format!("parishes/{parish}/members"), None).await?;
        let invites = api("GET", &format!("parishes/{parish}/invites"), None).await?;
        let unexpected = |e: serde_json::Error| format!("Foliolum's server sent something unexpected: {e}");
        let members = serde_json::from_value(members["members"].clone()).map_err(unexpected)?;
        let mut invites: Vec<account::InviteLink> = serde_json::from_value(invites["invites"].clone()).map_err(unexpected)?;
        for i in &mut invites {
            i.days_left = (i.expires - now() + 86_399).max(0) / 86_400;
        }
        state().people = Some(account::People { parish: parish.clone(), members, invites });
        Ok(())
    }
    .await;
    done(ctx, r);
}

/// Removes a member or revokes a link, then shows the parish's people as they are now.
pub(super) fn end_something(path: String, words: &str, parish: String, ctx: egui::Context) {
    busy(words);
    wasm_bindgen_futures::spawn_local(async move {
        let r = api("DELETE", &path, None).await.map(|_| ());
        done(&ctx, r);
        load_people(parish, &ctx).await;
    });
}
