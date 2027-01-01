#![forbid(unsafe_code)]

pub mod config;
mod logging;
pub mod providers;
pub mod tasks;

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use config::{Config, normalize_proxy, valid_url};
use serde_json::{Value, json};
use solver_contract::{ProviderError, SolveJob, SolveKind, SolveResult};
use std::{collections::HashMap, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tasks::{TaskService, TaskView};
use tracing::Instrument;

pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<TaskService>,
    pub version: Value,
}

pub fn router(state: AppState) -> Router {
    Router::new().fallback(handle).with_state(state)
}

async fn handle(State(state): State<AppState>, request: Request) -> Response {
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let route = logging::route(request.uri().path());
    let method = match request.method().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        _ => "OTHER",
    };
    let span = tracing::info_span!(
        "request",
        request_id = %request_id,
        method,
        route,
    );
    async move {
        let started = tokio::time::Instant::now();
        if matches!(
            route,
            "/turnstile" | "/cf_clearance" | "/recaptcha_v3" | "/recaptcha_enterprise_v3"
        ) {
            tracing::info!(event = "request_received", "task request received");
        } else {
            tracing::debug!(event = "request_received", "request received");
        }
        let dyno = state.service.config.dyno.clone();
        let mut response = dispatch(state, request).await;
        if let Ok(value) = HeaderValue::from_str(&dyno) {
            response.headers_mut().insert("x-dyno", value);
        }
        if let Ok(value) = HeaderValue::from_str(&request_id) {
            response.headers_mut().insert("x-request-id", value);
        }
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        tracing::debug!(
            event = "request_completed",
            http_status = response.status().as_u16(),
            duration_ms = started.elapsed().as_millis() as u64,
            "request completed"
        );
        response
    }
    .instrument(span)
    .await
}

async fn dispatch(state: AppState, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let query = query_params(parts.uri.query().unwrap_or_default());
    let key = presented_key(&parts.headers, &query).unwrap_or_default();
    let config = &state.service.config;
    if !matches!(path, "/health" | "/ready")
        && !config.keys.is_empty()
        && !config
            .keys
            .iter()
            .any(|expected| expected.as_bytes().ct_eq(key.as_bytes()).into())
    {
        tracing::warn!(
            event = "request_rejected",
            reason = "unauthorized",
            error_code = "ERROR_KEY_DOES_NOT_EXIST",
            http_status = 401,
            "request authentication failed"
        );
        let mut response = error(
            StatusCode::UNAUTHORIZED,
            "ERROR_KEY_DOES_NOT_EXIST",
            "Unauthorized",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"turnstile-solver\""),
        );
        return response;
    }
    if parts.method != Method::GET && parts.method != Method::POST {
        tracing::debug!(
            event = "request_rejected",
            reason = "unsupported_method",
            "request rejected"
        );
        return error(StatusCode::NOT_FOUND, "ERROR_WRONG_PAGEURL", "Not Found");
    }
    match path {
        "/health" => {
            let (capacity, available, active) = state.service.snapshot();
            return ok(
                json!({"status":"ok", "dyno": config.dyno, "capacity":capacity, "available":available, "active":active}),
            );
        }
        "/ready" => {
            let ready = state.service.ready();
            return (
                if ready {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                Json(json!({"status": if ready { "ok" } else { "unavailable" }})),
            )
                .into_response();
        }
        "/version" => return ok(state.version),
        "/capabilities" => {
            let mut capabilities = serde_json::Map::new();
            for kind in SolveKind::ALL {
                let slot = state.service.providers.for_kind(kind);
                let name = match kind {
                    SolveKind::Turnstile => "turnstile",
                    SolveKind::CfClearance => "cf_clearance",
                    SolveKind::RecaptchaV3 => "recaptcha_v3",
                    SolveKind::RecaptchaEnterpriseV3 => "recaptcha_enterprise_v3",
                };
                capabilities.insert(
                    name.into(),
                    json!({
                        "supported":slot.as_ref().is_some_and(|slot| slot.provider.supports(kind)),
                        "provider":slot.as_ref().map(|slot| slot.provider.id()),
                        "ready":slot.as_ref().is_some_and(|slot| slot.ready()),
                    }),
                );
            }
            return ok(
                json!({"tasks": capabilities, "proxy_schemes":["http","https","socks4","socks4a","socks5","socks5h"], "persistent_tasks":false}),
            );
        }
        "/result"
        | "/turnstile"
        | "/cf_clearance"
        | "/recaptcha_v3"
        | "/recaptcha_enterprise_v3" => {}
        _ => {
            tracing::debug!(
                event = "request_rejected",
                reason = "unknown_route",
                "request rejected"
            );
            return error(StatusCode::NOT_FOUND, "ERROR_WRONG_PAGEURL", "Not Found");
        }
    }
    let body = if parts.method == Method::POST {
        match tokio::time::timeout(Duration::from_secs(15), to_bytes(body, MAX_BODY_BYTES)).await {
            Ok(Ok(bytes)) => serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            Ok(Err(_)) => {
                tracing::warn!(
                    event = "request_rejected",
                    reason = "body_too_large",
                    http_status = 413,
                    "request body rejected"
                );
                return error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "ERROR_WRONG_PAGEURL",
                    "request body too large",
                );
            }
            Err(_) => {
                tracing::warn!(
                    event = "request_rejected",
                    reason = "body_timeout",
                    http_status = 408,
                    "request body timed out"
                );
                return error(
                    StatusCode::REQUEST_TIMEOUT,
                    "ERROR_WRONG_PAGEURL",
                    "request body timed out",
                );
            }
        }
    } else {
        drop(body);
        Value::Null
    };
    let params = Params { query, body };
    if path == "/result" {
        let Some(id) = params.get("id") else {
            tracing::debug!(
                event = "request_rejected",
                reason = "missing_task_id",
                "result query rejected"
            );
            return error(
                StatusCode::OK,
                "ERROR_WRONG_CAPTCHA_ID",
                "missing id parameter",
            );
        };
        return match state.service.view(&id, tasks::owner(&key)) {
            Some(TaskView::Processing) => ok(json!({"errorId":0,"status":"processing"})),
            Some(TaskView::Complete(Ok(result))) => ok(solution_json(&result)),
            Some(TaskView::Complete(Err(failure))) => provider_error(&failure),
            None => error(
                StatusCode::OK,
                "ERROR_WRONG_CAPTCHA_ID",
                "task not found, not yours, or expired",
            ),
        };
    }
    let kind = match path {
        "/turnstile" => SolveKind::Turnstile,
        "/cf_clearance" => SolveKind::CfClearance,
        "/recaptcha_v3" => SolveKind::RecaptchaV3,
        _ => SolveKind::RecaptchaEnterpriseV3,
    };
    let job = match build_job(kind, &params, config) {
        Ok(job) => job,
        Err(message) => {
            tracing::warn!(
                event = "request_rejected",
                reason = "invalid_parameters",
                error_code = "ERROR_WRONG_PAGEURL",
                error_description = %message,
                "task request rejected"
            );
            return error(StatusCode::OK, "ERROR_WRONG_PAGEURL", &message);
        }
    };
    match state.service.submit(job, tasks::owner(&key)) {
        Ok(id) => ok(json!({"errorId":0,"taskId":id})),
        Err(failure) => provider_error(&failure),
    }
}

pub fn query_params(query: &str) -> HashMap<String, String> {
    let mut params = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        params
            .entry(key.into_owned())
            .or_insert_with(|| value.into_owned());
    }
    params
}

fn presented_key(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<String> {
    if let Some(value) = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(value.into());
    }
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some((scheme, key)) = value.trim().split_once(char::is_whitespace)
        && scheme.eq_ignore_ascii_case("bearer")
        && !key.trim().is_empty()
    {
        return Some(key.trim().into());
    }
    query
        .get("api_key")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

struct Params {
    query: HashMap<String, String>,
    body: Value,
}

impl Params {
    fn get(&self, key: &str) -> Option<String> {
        self.body
            .get(key)
            .filter(|v| !v.is_null())
            .map(|value| match value {
                Value::String(s) => s.clone(),
                Value::Number(number) => match number.as_f64() {
                    Some(value) if value.fract() == 0.0 => format!("{value:.0}"),
                    _ => number.to_string(),
                },
                value => value.to_string(),
            })
            .or_else(|| self.query.get(key).cloned())
    }
}

fn build_job(kind: SolveKind, params: &Params, config: &Config) -> Result<SolveJob, String> {
    let url = params.get("url").ok_or("missing url parameter")?;
    valid_url(&url)?;
    let sitekey = params.get("sitekey");
    if kind.requires_token() && sitekey.is_none() {
        return Err("missing sitekey parameter".into());
    }
    let action = params.get("action");
    if matches!(
        kind,
        SolveKind::RecaptchaV3 | SolveKind::RecaptchaEnterpriseV3
    ) {
        let key = sitekey.as_deref().unwrap_or_default();
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err("bad sitekey parameter".into());
        }
        if action.as_deref().is_some_and(|action| {
            !action
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'/')
        }) {
            return Err(
                "bad action parameter: reCAPTCHA action may only contain A-Z a-z 0-9 _ /".into(),
            );
        }
    }
    let client_proxy = params
        .get("proxy")
        .filter(|s| !s.trim().is_empty())
        .map(|value| normalize_proxy(&value))
        .transpose()?;
    let probe_proxy = client_proxy.is_some();
    let proxy = client_proxy
        .or_else(|| config.warp_proxy.clone())
        .or_else(|| config.default_proxy.clone());
    let execution_budget = params
        .get("timeout")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|value| Duration::from_secs(value.clamp(10, 180)))
        .unwrap_or(config.default_timeout);
    Ok(SolveJob {
        kind,
        url,
        sitekey,
        action,
        cdata: params.get("cdata"),
        proxy,
        probe_proxy,
        execution_budget,
    })
}

pub fn solution_json(result: &SolveResult) -> Value {
    let mut solution = serde_json::Map::new();
    if let Some(token) = &result.token {
        solution.insert("token".into(), json!(token));
    }
    let cookie_json = |cookie: &solver_contract::Cookie| json!({"name":cookie.name,"value":cookie.value,"domain":"","path":"/"});
    if let Some(cookie) = result
        .cookies
        .iter()
        .find(|cookie| cookie.name == "cf_clearance")
    {
        solution.insert("cf_clearance".into(), cookie_json(cookie));
    }
    if !result.cookies.is_empty() {
        solution.insert(
            "cookies".into(),
            Value::Array(result.cookies.iter().map(cookie_json).collect()),
        );
    }
    if let Some(ua) = &result.user_agent {
        solution.insert("userAgent".into(), json!(ua));
        solution.insert("user_agent".into(), json!(ua));
    }
    if let Some(ip) = &result.exit_ip {
        solution.insert("ip".into(), json!(ip));
    }
    let elapsed = (result.elapsed_ms as f64 / 10.0).round() / 100.0;
    json!({"errorId":0,"status":"ready","solution":solution,"elapsed_time":elapsed})
}

fn ok(value: Value) -> Response {
    Json(value).into_response()
}
fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"errorId":1,"errorCode":code,"errorDescription":message})),
    )
        .into_response()
}
fn provider_error(failure: &ProviderError) -> Response {
    error(StatusCode::OK, failure.code(), failure.message)
}

pub fn wrapper_version() -> &'static str {
    option_env!("SOLVER_VERSION")
        .filter(|value| !value.is_empty())
        .unwrap_or("dev")
}

pub fn version_info(engine: Value) -> Value {
    json!({"wrapper_version":wrapper_version(), "wrapper_revision":option_env!("WRAPPER_REVISION").unwrap_or("unknown"), "engine":engine})
}

/// Probe mode for the image healthcheck; does not initialize or execute the engine.
pub async fn healthcheck() -> bool {
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".into());
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    client
        .get(format!("http://127.0.0.1:{port}/ready"))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}
