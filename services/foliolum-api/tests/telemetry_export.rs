//! With an endpoint set, a finished span reaches the collector as an OTLP/HTTP POST to /v1/traces, and
//! the app's measures as one to /v1/metrics. This is the check that the exporter works under tokio's
//! runtime (no reactor panic on the SDK's export threads).
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// One whole request, headers and body, as lossy text.
fn request(s: &mut TcpStream) -> String {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let (mut got, mut buf) = (Vec::new(), [0u8; 4096]);
    loop {
        let n = s.read(&mut buf).unwrap_or(0);
        got.extend_from_slice(&buf[..n]);
        let split = got.windows(4).position(|w| w == b"\r\n\r\n");
        let want = split.map(|at| {
            let head = String::from_utf8_lossy(&got[..at]).to_ascii_lowercase();
            let len = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok());
            at + 4 + len.unwrap_or(0)
        });
        if n == 0 || want.is_some_and(|w| got.len() >= w) {
            return String::from_utf8_lossy(&got).into_owned();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn spans_and_measures_are_posted_to_the_collector() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut s = stream.unwrap();
            let got = request(&mut s);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            let _ = tx.send(got);
        }
    });
    let telemetry = foliolum_api::telemetry::init_with(Some(&format!("http://127.0.0.1:{port}")));
    let _measures = foliolum_api::measures::Measures::new(&opentelemetry::global::meter("foliolum-api"));
    tracing::info_span!("probe").in_scope(|| tracing::info!("hello"));
    telemetry.shutdown();
    let mut got = Vec::new();
    let posted = |got: &[String], path: &str| got.iter().find(|r| r.starts_with(&format!("POST {path}"))).cloned();
    while posted(&got, "/v1/traces").is_none() || posted(&got, "/v1/metrics").is_none() {
        got.push(rx.recv_timeout(Duration::from_secs(10)).expect("a span and the measures reach the collector"));
    }
    let metrics = posted(&got, "/v1/metrics").unwrap();
    for text in ["foliolum.saves", "result", "ok", "error", "foliolum-api", "deployment.environment"] {
        assert!(metrics.contains(text), "{text} is missing from {metrics:?}");
    }
}
