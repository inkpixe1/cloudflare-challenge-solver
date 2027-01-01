use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::IntoResponse,
};
use provider_legacy_http::{LegacyConfig, LegacyProvider};
use serde_json::{Value, json};
use solver_contract::{ErrorKind, ExecutionContext, SolveJob, SolveKind, SolverProvider};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

struct Backend {
    requests: Mutex<Vec<Value>>,
    polls: AtomicUsize,
    ready_after: usize,
    lost: bool,
}

async fn handle(State(state): State<Arc<Backend>>, request: Request) -> axum::response::Response {
    if request.uri().path() == "/health" {
        return Json(json!({"status":"ok"})).into_response();
    }
    if request
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        != Some("backend-secret")
    {
        return (StatusCode::UNAUTHORIZED, Json(json!({"errorId":1}))).into_response();
    }
    if request.uri().path() == "/result" {
        if state.lost {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if state.polls.fetch_add(1, Ordering::SeqCst) < state.ready_after {
            return Json(json!({"errorId":0,"status":"processing"})).into_response();
        }
        return Json(json!({"errorId":0,"status":"ready","solution":{"token":"backend-token"},"elapsed_time":6.5})).into_response();
    }
    if request.method() == Method::GET {
        return Json(json!({"errorId":1,"errorCode":"ERROR_WRONG_PAGEURL"})).into_response();
    }
    let body = to_bytes(request.into_body(), 65536).await.unwrap();
    state
        .requests
        .lock()
        .unwrap()
        .push(serde_json::from_slice(&body).unwrap());
    Json(json!({"errorId":0,"taskId":"internal-backend-id"})).into_response()
}

async fn backend(
    ready_after: usize,
    lost: bool,
    key: &str,
) -> (LegacyProvider, Arc<Backend>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Backend {
        requests: Mutex::new(vec![]),
        polls: AtomicUsize::new(0),
        ready_after,
        lost,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let router = Router::new().fallback(handle).with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let provider = LegacyProvider::new(LegacyConfig {
        base_url: url,
        api_key: key.into(),
        poll_interval: Duration::from_millis(10),
        request_timeout: Duration::from_millis(100),
        drain_timeout: Duration::from_millis(80),
    })
    .unwrap();
    (provider, state, server)
}

fn job() -> SolveJob {
    SolveJob {
        kind: SolveKind::RecaptchaV3,
        url: "https://fixture.test/login".into(),
        sitekey: Some("fixture".into()),
        action: Some("login".into()),
        cdata: None,
        proxy: Some("http://proxy.test:8080".into()),
        probe_proxy: false,
        execution_budget: Duration::from_secs(29),
    }
}

fn context(duration: Duration) -> ExecutionContext {
    ExecutionContext {
        deadline: Instant::now() + duration,
        cancellation: CancellationToken::new(),
    }
}

#[tokio::test]
async fn backend_credentials_routes_and_results_are_adapted() {
    let (provider, state, server) = backend(1, false, "backend-secret").await;
    assert!(provider.check_ready().await);
    let result = provider
        .solve(&job(), context(Duration::from_secs(1)))
        .await
        .unwrap();
    assert_eq!(result.token.as_deref(), Some("backend-token"));
    assert_eq!(result.elapsed_ms, 6500);
    let requests = state.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["proxy"], "http://proxy.test:8080");
    assert_eq!(requests[0]["action"], "login");
    assert_eq!(requests[0]["timeout"], 29);
    server.abort();
}

#[tokio::test]
async fn health_alone_does_not_hide_invalid_backend_credentials() {
    let (provider, _, server) = backend(0, false, "wrong-secret").await;
    assert!(!provider.check_ready().await);
    server.abort();
}

#[tokio::test]
async fn cancelled_remote_task_is_drained_before_releasing_its_slot() {
    let (provider, state, server) = backend(4, false, "backend-secret").await;
    let started = Instant::now();
    let failure = provider
        .solve(&job(), context(Duration::from_millis(15)))
        .await
        .err()
        .unwrap();
    assert_eq!(failure.kind, ErrorKind::ExecutionTimeout);
    assert!(started.elapsed() >= Duration::from_millis(35));
    assert!(state.polls.load(Ordering::SeqCst) >= 5);
    assert!(provider.available());
    server.abort();
}

#[tokio::test]
async fn unconfirmed_remote_task_quarantines_the_backend() {
    let (provider, _, server) = backend(0, true, "backend-secret").await;
    let failure = provider
        .solve(&job(), context(Duration::from_millis(15)))
        .await
        .err()
        .unwrap();
    assert_eq!(failure.kind, ErrorKind::ExecutionTimeout);
    assert!(!provider.available());
    assert!(!provider.check_ready().await);
    server.abort();
}
