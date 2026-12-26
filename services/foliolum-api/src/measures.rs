//! What Foliolum reports about itself beyond request spans: counts only, never who, which or what.
//!
//! `foliolum.saves` (counter, `result` = `ok` or `error`) is saves of shared templates, the only thing
//! people save here: their documents stay on their own computers. So the backend has no open documents
//! and no live editing to report either.
use axum::extract::{MatchedPath, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter};

/// The route a template is saved to (POST).
pub const TEMPLATES: &str = "/api/parishes/{id}/templates";

#[derive(Clone)]
pub struct Measures {
    saves: Counter<u64>,
}

impl Measures {
    /// Both results start at 0, so "none failed" can be told from "not reported".
    pub fn new(meter: &Meter) -> Measures {
        let saves = meter.u64_counter("foliolum.saves").with_description("Shared template saves").build();
        for result in ["ok", "error"] {
            saves.add(0, &[KeyValue::new("result", result)]);
        }
        Measures { saves }
    }
}

/// `ok` for a save that was kept, `error` for one we lost. A save we turned down (signed out, not a
/// member, too big, a name someone else holds) is neither.
fn result(status: StatusCode) -> Option<&'static str> {
    if status.is_success() {
        Some("ok")
    } else if status.is_server_error() {
        Some("error")
    } else {
        None
    }
}

/// Counts template saves by how they were answered. It goes outside the sign-in check, so a save lost
/// because the database is down there counts too.
pub async fn count_saves(State(m): State<Measures>, req: Request, next: Next) -> Response {
    let save = req.method() == Method::POST && req.extensions().get::<MatchedPath>().is_some_and(|p| p.as_str() == TEMPLATES);
    let res = next.run(req).await;
    if let Some(r) = result(res.status()).filter(|_| save) {
        m.saves.add(1, &[KeyValue::new("result", r)]);
    }
    res
}
