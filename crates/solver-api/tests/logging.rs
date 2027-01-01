mod common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use common::{app, config};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    fn entries(&self) -> Vec<Value> {
        self.text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

async fn request(
    app: &axum::Router,
    uri: &str,
    body: Value,
    key: &str,
) -> (StatusCode, Value, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("x-api-key", key)
                .header("x-request-id", "untrusted-request-id")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let request_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(request_id.len(), 32);
    assert!(request_id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let status = response.status();
    let value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    (status, value, request_id)
}

async fn result(app: &axum::Router, id: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, value, _) = request(app, "/result", json!({"id":id}), "key-a").await;
            if value["status"] != "processing" {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture task did not finish")
}

fn task_events<'a>(entries: &'a [Value], id: &str) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|entry| entry["span"]["task_id"] == id)
        .collect()
}

// One global subscriber per integration-test process also captures tokio::spawn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_logs_are_correlated_bounded_and_redacted() {
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("solver_api=debug,provider_proofofbots=debug,provider_legacy_http=debug")
        .json()
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    let mut settings = config();
    settings.default_proxy = Some("http://proxy-user:private-proxy@proxy.test:8080".into());
    let (router, service, _) = app(settings, Duration::from_millis(10), false).await;
    service.refresh_readiness().await;
    service.refresh_readiness().await;
    assert_eq!(
        logs.entries()
            .iter()
            .filter(|entry| entry["fields"]["event"] == "provider_readiness")
            .count(),
        1
    );

    let (turnstile, clearance) = tokio::join!(
        request(
            &router,
            "/turnstile?api_key=query-secret",
            json!({
                "url":"https://url-user:url-password@one.test/private-path?token=query-secret#fragment-secret",
                "sitekey":"private-sitekey", "action":"private-action", "cdata":"private-cdata"
            }),
            "key-a"
        ),
        request(
            &router,
            "/cf_clearance",
            json!({"url":"https://two.test/private-path"}),
            "key-a"
        )
    );
    let first_id = turnstile.1["taskId"].as_str().unwrap().to_owned();
    let second_id = clearance.1["taskId"].as_str().unwrap().to_owned();
    assert_ne!(turnstile.2, clearance.2);
    assert_eq!(result(&router, &first_id).await["status"], "ready");
    assert_eq!(result(&router, &second_id).await["status"], "ready");
    // Repeated reads must not emit repeated completion events.
    result(&router, &first_id).await;

    assert_eq!(
        request(
            &router,
            "/turnstile",
            json!({"url":"https://one.test"}),
            "key-a"
        )
        .await
        .1["errorCode"],
        "ERROR_WRONG_PAGEURL"
    );
    assert_eq!(
        request(
            &router,
            "/turnstile?api_key=query-secret",
            Value::Null,
            "unauthorized-key"
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    request(&router, "/unknown-route-secret", Value::Null, "key-a").await;
    request(
        &router,
        "/result",
        json!({"id":"private-result-id"}),
        "key-a",
    )
    .await;
    let (_, unsupported, _) = request(
        &router,
        "/recaptcha_v3",
        json!({"url":"https://one.test","sitekey":"fixture"}),
        "key-a",
    )
    .await;
    let unsupported_id = unsupported["taskId"].as_str().unwrap();
    assert_eq!(result(&router, unsupported_id).await["errorId"], 1);
    request(&router, "/health", Value::Null, "key-a").await;
    request(&router, "/ready", Value::Null, "key-a").await;
    service.shutdown().await;

    let mut settings = config();
    settings.max_queue = 1;
    settings.queue_timeout = Duration::from_millis(80);
    settings.default_timeout = Duration::from_secs(2);
    let (busy_router, busy_service, provider) = app(settings, Duration::from_secs(10), false).await;
    let body = json!({"url":"https://busy.test/"});
    let (_, running, _) = request(&busy_router, "/cf_clearance", body.clone(), "key-a").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let started = !provider.jobs.lock().unwrap().is_empty();
            if started {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (_, queued, _) = request(&busy_router, "/cf_clearance", body.clone(), "key-a").await;
    let (_, rejected, _) = request(&busy_router, "/cf_clearance", body.clone(), "key-a").await;
    assert_eq!(rejected["errorCode"], "ERROR_NO_SLOT_AVAILABLE");
    let queued_id = queued["taskId"].as_str().unwrap();
    assert_eq!(
        result(&busy_router, queued_id).await["errorCode"],
        "ERROR_NO_SLOT_AVAILABLE"
    );
    let running_id = running["taskId"].as_str().unwrap();
    assert_eq!(result(&busy_router, running_id).await["errorId"], 1);
    busy_service.shutdown().await;
    request(&busy_router, "/cf_clearance", body, "key-a").await;

    let entries = logs.entries();
    for (id, request_id, kind, origin) in [
        (&first_id, &turnstile.2, "turnstile", "https://one.test"),
        (&second_id, &clearance.2, "cf_clearance", "https://two.test"),
    ] {
        let events = task_events(&entries, id);
        for name in ["task_queued", "task_started", "task_completed"] {
            assert_eq!(
                events
                    .iter()
                    .filter(|entry| entry["fields"]["event"] == name)
                    .count(),
                1
            );
        }
        for entry in &events {
            assert_eq!(entry["span"]["task_type"], kind);
            assert_eq!(entry["span"]["target_origin"], origin);
            assert_eq!(entry["span"]["provider"], "fixture");
            assert_eq!(entry["span"]["proxy_source"], "default");
            let parent = entry["spans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|span| span["name"] == "request")
                .unwrap();
            assert_eq!(parent["request_id"], request_id.as_str());
        }
        let completed = events
            .iter()
            .find(|entry| entry["fields"]["event"] == "task_completed")
            .unwrap();
        let fields = &completed["fields"];
        assert_eq!(completed["level"], "INFO");
        let queue = fields["queue_ms"].as_u64().unwrap();
        let execution = fields["execution_ms"].as_u64().unwrap();
        let total = fields["total_ms"].as_u64().unwrap();
        assert!(total >= queue + execution && total <= queue + execution + 1);
        assert_eq!(fields["provider_elapsed_ms"], 1234);
    }
    for (id, phase, error_kind) in [
        (unsupported_id, "admission", "Unsupported"),
        (queued_id, "admission", "NoSlot"),
        (running_id, "execution", "ExecutionTimeout"),
    ] {
        let events = task_events(&entries, id);
        let failures: Vec<_> = events
            .iter()
            .filter(|entry| entry["fields"]["event"] == "task_failed")
            .collect();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["fields"]["phase"], phase);
        assert_eq!(failures[0]["fields"]["error_kind"], error_kind);
        assert_eq!(failures[0]["level"], "WARN");
    }
    for reason in [
        "queue_full",
        "shutting_down",
        "unauthorized",
        "invalid_parameters",
    ] {
        assert!(
            entries
                .iter()
                .any(|entry| entry["fields"]["reason"] == reason)
        );
    }
    for entry in &entries {
        let event = entry["fields"]["event"].as_str().unwrap();
        if event == "result_polled"
            || matches!(entry["span"]["route"].as_str(), Some("/health" | "/ready"))
        {
            assert_eq!(entry["level"], "DEBUG");
        }
    }
    assert!(
        entries
            .iter()
            .any(|entry| entry["fields"]["event"] == "service_drained")
    );
    let output = logs.text();
    for secret in [
        "key-a",
        "query-secret",
        "url-user",
        "url-password",
        "private-path",
        "fragment-secret",
        "private-sitekey",
        "private-action",
        "private-cdata",
        "proxy-user",
        "private-proxy",
        "fixture-token",
        "fixture-cookie",
        "unauthorized-key",
        "unknown-route-secret",
        "private-result-id",
        "untrusted-request-id",
    ] {
        assert!(!output.contains(secret), "log leaked {secret}");
    }
}
