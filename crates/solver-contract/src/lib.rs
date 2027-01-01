//! Wrapper-owned types. This crate has no dependency on the solver engine.
#![forbid(unsafe_code)]

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub const MAX_RESULT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SolveKind {
    Turnstile,
    CfClearance,
    RecaptchaV3,
    RecaptchaEnterpriseV3,
}

impl SolveKind {
    pub const ALL: [Self; 4] = [
        Self::Turnstile,
        Self::CfClearance,
        Self::RecaptchaV3,
        Self::RecaptchaEnterpriseV3,
    ];

    pub fn requires_token(self) -> bool {
        self != Self::CfClearance
    }
}

#[derive(Clone)]
pub struct SolveJob {
    pub kind: SolveKind,
    pub url: String,
    pub sitekey: Option<String>,
    pub action: Option<String>,
    pub cdata: Option<String>,
    pub proxy: Option<String>,
    pub probe_proxy: bool,
    pub execution_budget: Duration,
}

// Deliberately omit URL, sitekey, proxy credentials and tokens from Debug.
impl fmt::Debug for SolveJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SolveJob")
            .field("kind", &self.kind)
            .field("has_proxy", &self.proxy.is_some())
            .field("execution_budget", &self.execution_budget)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct ExecutionContext {
    pub deadline: Instant,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct SolveResult {
    pub token: Option<String>,
    pub cookies: Vec<Cookie>,
    pub user_agent: Option<String>,
    pub exit_ip: Option<String>,
    pub elapsed_ms: u64,
}

impl SolveResult {
    pub fn validate(&self, kind: SolveKind) -> Result<(), ProviderError> {
        if kind.requires_token() && self.token.as_deref().is_none_or(str::is_empty) {
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        }
        if self
            .exit_ip
            .as_deref()
            .is_some_and(|ip| ip.parse::<std::net::IpAddr>().is_err())
        {
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        }
        let bytes =
            serde_json::to_vec(self).map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))?;
        if bytes.len() > MAX_RESULT_BYTES {
            return Err(ProviderError::new(ErrorKind::InvalidOutput));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidInput,
    ProxyUnavailable,
    Unsolvable,
    ExecutionTimeout,
    Cancelled,
    Crashed,
    InvalidOutput,
    Unsupported,
    NoSlot,
}

#[derive(Clone, Debug)]
pub struct ProviderError {
    pub kind: ErrorKind,
    // Static messages cannot accidentally echo engine output or credentials.
    pub message: &'static str,
}

impl ProviderError {
    pub fn new(kind: ErrorKind) -> Self {
        let message = match kind {
            ErrorKind::InvalidInput => "invalid solver parameters",
            ErrorKind::ProxyUnavailable => "proxy handshake or target connection failed",
            ErrorKind::Unsolvable => "challenge could not be solved",
            ErrorKind::ExecutionTimeout => "solver execution timed out",
            ErrorKind::Cancelled => "solver task was cancelled",
            ErrorKind::Crashed => "solver process exited unexpectedly",
            ErrorKind::InvalidOutput => "solver returned an invalid or oversized result",
            ErrorKind::Unsupported => {
                "this deployment has no provider configured for this task type"
            }
            ErrorKind::NoSlot => "no free slot before queue timeout",
        };
        Self { kind, message }
    }

    pub fn code(&self) -> &'static str {
        match self.kind {
            ErrorKind::InvalidInput => "ERROR_WRONG_PAGEURL",
            ErrorKind::ProxyUnavailable => "ERROR_PROXY_UNREACHABLE",
            ErrorKind::NoSlot => "ERROR_NO_SLOT_AVAILABLE",
            _ => "ERROR_CAPTCHA_UNSOLVABLE",
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for ProviderError {}

#[async_trait]
pub trait SolverProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports(&self, kind: SolveKind) -> bool;
    /// False after an unconfirmed remote task has quarantined a provider.
    fn available(&self) -> bool {
        true
    }
    /// Called by a background readiness monitor, never by a public health probe.
    async fn check_ready(&self) -> bool;
    /// Must observe cancellation/deadline and reclaim owned resources before returning.
    /// Remote providers may drain after the public deadline while retaining a slot.
    async fn solve(
        &self,
        job: &SolveJob,
        context: ExecutionContext,
    ) -> Result<SolveResult, ProviderError>;
}
