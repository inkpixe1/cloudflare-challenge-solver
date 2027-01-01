//! Optional compatibility backend. Public task IDs and credentials never leave the API layer.
#![forbid(unsafe_code)]

use async_trait::async_trait;
use reqwest::{Client, Response};
use serde_json::{Value, json};
use solver_contract::{
    Cookie, ErrorKind, ExecutionContext, ProviderError, SolveJob, SolveKind, SolveResult,
    SolverProvider,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::time::{Instant, sleep, sleep_until};
use url::Url;

pub struct LegacyConfig {
    pub base_url: Url,
    pub api_key: String,
    pub poll_interval: Duration,
    pub request_timeout: Duration,
    pub drain_timeout: Duration,
}

pub struct LegacyProvider {
    config: LegacyConfig,
    client: Client,
    quarantined: AtomicBool,
}

impl LegacyProvider {
    pub fn new(config: LegacyConfig) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(config.request_timeout)
            .build()?;
        Ok(Self {
            config,
            client,
            quarantined: AtomicBool::new(false),
        })
    }

    fn endpoint(&self, path: &str) -> Url {
        self.config
            .base_url
            .join(path)
            .expect("validated backend URL")
    }

    fn quarantine(&self) {
        self.quarantined.store(true, Ordering::Release);
        tracing::error!(
            event = "backend_quarantined",
            provider = "legacy-http",
            "backend quarantined: an accepted task could not be confirmed terminal; restart the backend and API together"
        );
    }

    fn request(&self, url: Url) -> reqwest::RequestBuilder {
        let request = self.client.get(url);
        if self.config.api_key.is_empty() {
            request
        } else {
            request.header("x-api-key", &self.config.api_key)
        }
    }
}

#[async_trait]
impl SolverProvider for LegacyProvider {
    fn id(&self) -> &'static str {
        "legacy-http"
    }
    fn supports(&self, _kind: SolveKind) -> bool {
        true
    }
    fn available(&self) -> bool {
        !self.quarantined.load(Ordering::Acquire)
    }

    async fn check_ready(&self) -> bool {
        if !self.available() {
            return false;
        }
        let health = match self.request(self.endpoint("health")).send().await {
            Ok(response) if response.status().is_success() => read_json(response)
                .await
                .ok()
                .is_some_and(|value| value["status"] == "ok"),
            _ => false,
        };
        if !health {
            return false;
        }
        // Invalid submissions create no tasks, but prove both route support and backend credentials.
        for path in ["recaptcha_v3", "recaptcha_enterprise_v3"] {
            let Ok(response) = self.request(self.endpoint(path)).send().await else {
                return false;
            };
            let Ok(value) = read_json(response).await else {
                return false;
            };
            if value["errorId"].as_u64() != Some(1) || value["errorCode"] != "ERROR_WRONG_PAGEURL" {
                return false;
            }
        }
        true
    }

    async fn solve(
        &self,
        job: &SolveJob,
        context: ExecutionContext,
    ) -> Result<SolveResult, ProviderError> {
        if !self.available() {
            return Err(ProviderError::new(ErrorKind::Unsolvable));
        }
        if context.cancellation.is_cancelled() {
            return Err(ProviderError::new(ErrorKind::Cancelled));
        }
        if Instant::now() >= context.deadline {
            return Err(ProviderError::new(ErrorKind::ExecutionTimeout));
        }
        let path = match job.kind {
            SolveKind::Turnstile => "turnstile",
            SolveKind::CfClearance => "cf_clearance",
            SolveKind::RecaptchaV3 => "recaptcha_v3",
            SolveKind::RecaptchaEnterpriseV3 => "recaptcha_enterprise_v3",
        };
        let mut body =
            json!({"url": job.url, "timeout": job.execution_budget.as_secs().clamp(10, 180)});
        for (key, value) in [
            ("sitekey", &job.sitekey),
            ("action", &job.action),
            ("cdata", &job.cdata),
            ("proxy", &job.proxy),
        ] {
            if let Some(value) = value {
                body[key] = Value::String(value.clone());
            }
        }
        let mut request = self.client.post(self.endpoint(path)).json(&body);
        if !self.config.api_key.is_empty() {
            request = request.header("x-api-key", &self.config.api_key);
        }
        let submit = async {
            read_json(
                request
                    .send()
                    .await
                    .map_err(|_| ProviderError::new(ErrorKind::Unsolvable))?,
            )
            .await
        };
        let submitted = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => Err(ProviderError::new(ErrorKind::Cancelled)),
            _ = sleep_until(context.deadline) => Err(ProviderError::new(ErrorKind::ExecutionTimeout)),
            value = submit => value,
        };
        let value = match submitted {
            Ok(value) => value,
            Err(error) => {
                self.quarantine();
                return Err(error);
            }
        };
        if value["errorId"].as_u64() == Some(1) {
            return Err(backend_error(&value));
        }
        let Some(id) = value["taskId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            self.quarantine();
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        };
        if value["errorId"].as_u64() != Some(0) {
            self.quarantine();
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        }
        tracing::debug!(
            event = "backend_task_accepted",
            "legacy backend accepted task"
        );
        let drain_deadline = context.deadline + self.config.drain_timeout;
        let mut draining = false;
        loop {
            if Instant::now() >= drain_deadline {
                self.quarantine();
                return Err(ProviderError::new(ErrorKind::ExecutionTimeout));
            }
            let expired = context.cancellation.is_cancelled() || Instant::now() >= context.deadline;
            if expired && !draining {
                draining = true;
                tracing::warn!(
                    event = "backend_task_draining",
                    "legacy task exceeded its public deadline; retaining execution slots while draining"
                );
            }
            let response = self
                .request(self.endpoint("result"))
                .query(&[("id", id)])
                .send()
                .await;
            if let Ok(response) = response
                && let Ok(value) = read_json(response).await
            {
                if value["errorId"].as_u64() == Some(1) {
                    return Err(backend_error(&value));
                }
                if value["errorId"].as_u64() == Some(0) && value["status"] == "ready" {
                    if expired
                        || context.cancellation.is_cancelled()
                        || Instant::now() >= context.deadline
                    {
                        return Err(ProviderError::new(ErrorKind::ExecutionTimeout));
                    }
                    return parse_result(&value, job.kind);
                }
            }
            // Keep the scheduler lease while draining a remote task after its public timeout.
            sleep(self.config.poll_interval).await;
        }
    }
}

async fn read_json(mut response: Response) -> Result<Value, ProviderError> {
    if !response.status().is_success() {
        return Err(ProviderError::new(ErrorKind::Unsolvable));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))?
    {
        if chunk.len() > (128 * 1024_usize).saturating_sub(body.len()) {
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))
}

fn backend_error(value: &Value) -> ProviderError {
    let kind = match value["errorCode"].as_str() {
        Some("ERROR_PROXY_UNREACHABLE") => ErrorKind::ProxyUnavailable,
        Some("ERROR_NO_SLOT_AVAILABLE") => ErrorKind::NoSlot,
        Some("ERROR_WRONG_PAGEURL") => ErrorKind::InvalidInput,
        _ => ErrorKind::Unsolvable,
    };
    ProviderError::new(kind)
}

pub fn parse_result(value: &Value, kind: SolveKind) -> Result<SolveResult, ProviderError> {
    let solution = &value["solution"];
    if !solution.is_object() {
        return Err(ProviderError::new(ErrorKind::InvalidOutput));
    }
    let mut cookies: Vec<Cookie> = match solution.get("cookies") {
        None => Vec::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))?,
    };
    if !cookies.iter().any(|cookie| cookie.name == "cf_clearance")
        && let Some(cookie) = solution.get("cf_clearance")
    {
        cookies.push(
            serde_json::from_value(cookie.clone())
                .map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))?,
        );
    }
    let text = |name: &str| -> Result<Option<String>, ProviderError> {
        match solution.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            _ => Err(ProviderError::new(ErrorKind::InvalidOutput)),
        }
    };
    let elapsed = value["elapsed_time"]
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 86400.0)
        .ok_or_else(|| ProviderError::new(ErrorKind::InvalidOutput))?;
    let result = SolveResult {
        token: text("token")?,
        cookies,
        user_agent: text("userAgent")?.or(text("user_agent")?),
        exit_ip: text("ip")?,
        elapsed_ms: (elapsed * 1000.0).round() as u64,
    };
    result.validate(kind)?;
    Ok(result)
}
