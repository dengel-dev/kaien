use super::*;
use crate::test_support::TestHarness;
use axum::{body::Bytes, extract::OriginalUri, http::StatusCode, Router};
use serde_json::{json, Value};
use std::sync::{atomic::AtomicUsize, Arc};

#[derive(Default)]
struct Calls {
    lists: AtomicUsize,
    stats: AtomicUsize,
    unexpected: AtomicUsize,
}

impl Calls {
    fn snapshot(&self) -> (usize, usize, usize) {
        (
            self.lists.load(Ordering::SeqCst),
            self.stats.load(Ordering::SeqCst),
            self.unexpected.load(Ordering::SeqCst),
        )
    }
}

async fn docker_fixture(
    State(calls): State<Arc<Calls>>,
    OriginalUri(uri): OriginalUri,
) -> impl IntoResponse {
    let response = if uri.path().ends_with("/containers/json") {
        calls.lists.fetch_add(1, Ordering::SeqCst);
        json!([
            {"Id":"first-container-id","Names":["/first"],"State":"running"},
            {"Id":"second-container-id","Names":["/second"],"State":"running"}
        ])
    } else if uri.path().ends_with("/stats") && uri.path().contains("/containers/") {
        assert!(uri.query().unwrap_or_default().contains("stream=false"));
        calls.stats.fetch_add(1, Ordering::SeqCst);
        json!({
            "cpu_stats":{"cpu_usage":{"total_usage":900},"system_cpu_usage":1000,"online_cpus":1},
            "precpu_stats":{"cpu_usage":{"total_usage":0},"system_cpu_usage":0},
            "memory_stats":{"usage":94371840,"limit":104857600}
        })
    } else {
        calls.unexpected.fetch_add(1, Ordering::SeqCst);
        return StatusCode::NOT_FOUND.into_response();
    };
    Json(response).into_response()
}

async fn batch<S>(body: &mut S) -> Value
where
    S: Stream<Item = Result<Bytes, axum::Error>> + Unpin,
{
    let bytes = tokio::time::timeout(Duration::from_secs(8), body.next())
        .await
        .expect("collector must publish after reconnect")
        .expect("SSE body stays open")
        .expect("SSE body succeeds");
    let text = std::str::from_utf8(&bytes).unwrap();
    let data = text
        .lines()
        .find_map(|line| line.strip_prefix("data:"))
        .expect("one SSE event carries the complete snapshot");
    serde_json::from_str(data.trim()).unwrap()
}

// Exercise the real collector and SSE subscriptions, not a second fan-out loop.
// The fake Docker server counts actual HTTP requests from Bollard. No Docker
// daemon is used. Retain the production five-second polling cadence.
#[tokio::test]
async fn one_and_ten_metrics_views_share_docker_calls_and_reconnect_after_idle() {
    let calls = Arc::new(Calls::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new()
        .fallback(docker_fixture)
        .with_state(calls.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut harness = TestHarness::new();
    harness.state.docker =
        Docker::connect_with_http(&endpoint, 2, bollard::API_DEFAULT_VERSION).unwrap();
    let view = || async {
        stream_metrics(State(harness.state.clone()))
            .await
            .into_response()
            .into_body()
            .into_data_stream()
    };
    let mut views = vec![view().await];
    let first = batch(&mut views[0]).await;
    assert_eq!(first.as_array().unwrap().len(), 2);
    for update in first.as_array().unwrap() {
        assert_eq!(update["cpu_percent"], 90.0);
        assert_eq!(update["memory_used_mb"], 90);
        assert_eq!(update["alerts"].as_array().unwrap().len(), 2);
    }
    assert_eq!(calls.snapshot(), (1, 2, 0));
    for _ in 1..10 {
        views.push(view().await);
    }
    for body in &mut views {
        let update = batch(body).await;
        // Concurrent Docker sampling can change array order.
        assert_eq!(update.as_array().unwrap().len(), 2);
    }
    assert_eq!(calls.snapshot(), (2, 4, 0));
    drop(views);
    assert_eq!(METRICS.receiver_count(), 0);
    // Cross a complete polling interval with no subscriber. The collector
    // stays available, but must not list containers or request any stats.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(calls.snapshot(), (2, 4, 0));
    let mut reconnected = view().await;
    assert_eq!(batch(&mut reconnected).await.as_array().unwrap().len(), 2);
    assert_eq!(calls.snapshot(), (3, 6, 0));
    drop(reconnected);
    assert_eq!(METRICS.receiver_count(), 0);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    // The test runtime drops the persistent production collector on exit.
}
