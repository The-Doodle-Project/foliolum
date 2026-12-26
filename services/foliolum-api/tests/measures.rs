//! `foliolum.saves` counts template saves by result, starting from 0, and carries nothing else.
mod common;

use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::post;
use axum::{Router, body::Body, http::Request};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{ISS, app_on, call, keys, who};
use foliolum_api::auth::Verifier;
use foliolum_api::measures::{Measures, TEMPLATES, count_saves};
use foliolum_api::proofread::Relay;
use foliolum_api::store::Memory;
use foliolum_api::{App, router};
use opentelemetry::metrics::MeterProvider as _;
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt as _;

struct Meters(SdkMeterProvider, InMemoryMetricExporter);

impl Meters {
    fn new() -> Meters {
        let exporter = InMemoryMetricExporter::default();
        Meters(SdkMeterProvider::builder().with_periodic_exporter(exporter.clone()).build(), exporter)
    }

    fn measures(&self) -> Measures {
        Measures::new(&self.0.meter("test"))
    }

    /// Every number reported now, by metric name and attributes.
    fn read(&self) -> BTreeMap<String, u64> {
        self.1.reset();
        self.0.force_flush().unwrap();
        let mut out = BTreeMap::new();
        for rm in self.1.get_finished_metrics().unwrap() {
            for m in rm.scope_metrics().flat_map(|s| s.metrics()) {
                let AggregatedMetrics::U64(MetricData::Sum(sum)) = m.data() else { panic!("{} is not a counter", m.name()) };
                assert!(sum.is_monotonic());
                for p in sum.data_points() {
                    let attrs: Vec<String> = p.attributes().map(|a| format!("{}={}", a.key, a.value)).collect();
                    out.insert(format!("{}{{{}}}", m.name(), attrs.join(",")), p.value());
                }
            }
        }
        out
    }
}

fn saves(ok: u64, error: u64) -> BTreeMap<String, u64> {
    BTreeMap::from([("foliolum.saves{result=ok}".to_string(), ok), ("foliolum.saves{result=error}".to_string(), error)])
}

#[test]
fn both_results_are_reported_from_the_start() {
    let meters = Meters::new();
    let _measures = meters.measures();
    assert_eq!(meters.read(), saves(0, 0));
}

#[tokio::test]
async fn a_kept_save_counts_and_a_refused_one_does_not() {
    let meters = Meters::new();
    let verifier = Verifier::fixed(ISS, common::AUD, HashMap::from([("k1".to_string(), keys().1.clone())]));
    let mut app = App::new(Memory::default(), verifier, None::<Relay>);
    app.measures = meters.measures();
    let r = router(Arc::new(app));
    let a = who("a");
    let (_, p) = call(&r, "POST", "/api/parishes", Some(&a), Some(json!({"name": "St Brigid's"}))).await;
    let path = format!("/api/parishes/{}/templates", p["id"].as_str().unwrap());
    let body = json!({"name": "Bulletin", "document": STANDARD.encode(b"x")});
    assert_eq!(meters.read(), saves(0, 0), "starting a parish is not a save");

    assert_eq!(call(&r, "POST", &path, Some(&a), Some(body.clone())).await.0, StatusCode::OK);
    assert_eq!(call(&r, "POST", &path, Some(&a), Some(body.clone())).await.0, StatusCode::OK);
    assert_eq!(meters.read(), saves(2, 0));

    assert_eq!(call(&r, "GET", &path, Some(&a), None).await.0, StatusCode::OK);
    assert_eq!(call(&r, "POST", &path, None, Some(body.clone())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&r, "POST", &path, Some(&who("b")), Some(body)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(meters.read(), saves(2, 0), "reading and refusals are not saves");
}

#[tokio::test]
async fn a_save_we_lose_counts_as_an_error() {
    let meters = Meters::new();
    let fail = || async { StatusCode::INTERNAL_SERVER_ERROR };
    let r: Router = Router::new()
        .route(TEMPLATES, post(fail).get(fail))
        .route("/api/parishes", post(fail))
        .route_layer(from_fn_with_state(meters.measures(), count_saves));
    for (method, path) in [("POST", "/api/parishes/1/templates"), ("GET", "/api/parishes/1/templates"), ("POST", "/api/parishes")] {
        let res = r.clone().oneshot(Request::builder().method(method).uri(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
    assert_eq!(meters.read(), saves(0, 1));
}

#[tokio::test]
async fn without_a_meter_provider_saves_still_work() {
    let r = app_on(Memory::default(), None::<Relay>).1;
    let a = who("a");
    let (_, p) = call(&r, "POST", "/api/parishes", Some(&a), Some(json!({"name": "St Brigid's"}))).await;
    let path = format!("/api/parishes/{}/templates", p["id"].as_str().unwrap());
    let body = json!({"name": "Bulletin", "document": STANDARD.encode(b"x")});
    assert_eq!(call(&r, "POST", &path, Some(&a), Some(body)).await.0, StatusCode::OK);
}
