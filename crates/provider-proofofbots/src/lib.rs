//! Process adapter for the pinned upstream CLI; no research_cf linking.
#![forbid(unsafe_code)]

use async_trait::async_trait;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use solver_contract::{
    Cookie, ErrorKind, ExecutionContext, ProviderError, SolveJob, SolveKind, SolveResult,
    SolverProvider,
};
use std::{
    path::PathBuf,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::{sleep_until, timeout},
};

#[derive(Clone)]
pub struct CliConfig {
    pub binary: PathBuf,
    pub metadata: Option<PathBuf>,
    pub stdout_limit: usize,
    pub heap_mb: usize,
    pub net_threads: usize,
    pub terminate_grace: Duration,
}

pub struct CliProvider {
    config: CliConfig,
    verified: AtomicBool,
}

impl CliProvider {
    pub fn new(config: CliConfig) -> Self {
        Self {
            config,
            verified: AtomicBool::new(false),
        }
    }

    async fn verify(&self) -> bool {
        let Ok(metadata) = tokio::fs::metadata(&self.config.binary).await else {
            return false;
        };
        if !metadata.is_file() || !self.config.binary.is_absolute() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        if self.verified.load(Ordering::Acquire) {
            return true;
        }
        if let Some(path) = &self.config.metadata {
            let Ok(bytes) = tokio::fs::read(path).await else {
                return false;
            };
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                return false;
            };
            let Some(expected) = value.get("binary_sha256").and_then(|v| v.as_str()) else {
                return false;
            };
            if value.get("adapter_contract").and_then(|v| v.as_str()) != Some("proofofbots-cli-v1")
            {
                return false;
            }
            let Ok(mut file) = tokio::fs::File::open(&self.config.binary).await else {
                return false;
            };
            let mut hash = Sha256::new();
            let mut chunk = [0_u8; 65536];
            loop {
                match file.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => hash.update(&chunk[..n]),
                    Err(_) => return false,
                }
            }
            if format!("{:x}", hash.finalize()) != expected {
                return false;
            }
        }
        self.verified.store(true, Ordering::Release);
        true
    }

    fn command(&self, job: &SolveJob, context: &ExecutionContext) -> Command {
        let mut command = Command::new(&self.config.binary);
        command.arg(&job.url).arg("--json");
        let remaining = context
            .deadline
            .saturating_duration_since(tokio::time::Instant::now());
        command
            .arg("--wait")
            .arg(format!("{:.3}", remaining.as_secs_f64().max(0.001)));
        if job.kind == SolveKind::Turnstile {
            if let Some(key) = &job.sitekey {
                command.arg("--sitekey").arg(key);
            }
            if let Some(action) = &job.action {
                command.arg("--action").arg(action);
            }
            if let Some(cdata) = &job.cdata {
                command.arg("--cdata").arg(cdata);
            }
        }
        if let Some(proxy) = &job.proxy {
            command.arg("--proxy").arg(proxy);
        }
        command
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("CF_HEAP_MB", self.config.heap_mb.to_string())
            .env("CF_NET_THREADS", self.config.net_threads.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        command
    }
}

#[async_trait]
impl SolverProvider for CliProvider {
    fn id(&self) -> &'static str {
        "proofofbots-cli"
    }
    fn supports(&self, kind: SolveKind) -> bool {
        matches!(kind, SolveKind::Turnstile | SolveKind::CfClearance)
    }
    async fn check_ready(&self) -> bool {
        self.verify().await
    }

    async fn solve(
        &self,
        job: &SolveJob,
        context: ExecutionContext,
    ) -> Result<SolveResult, ProviderError> {
        if !self.supports(job.kind) {
            return Err(ProviderError::new(ErrorKind::Unsupported));
        }
        if context.cancellation.is_cancelled() {
            return Err(ProviderError::new(ErrorKind::Cancelled));
        }
        if context.deadline <= tokio::time::Instant::now() {
            return Err(ProviderError::new(ErrorKind::ExecutionTimeout));
        }
        let mut child = self.command(job, &context).spawn().map_err(|error| {
            tracing::warn!(
                event = "engine_spawn_failed",
                error_kind = ?error.kind(),
                os_error = error.raw_os_error(),
                "could not start solver process"
            );
            ProviderError::new(ErrorKind::Crashed)
        })?;
        let group = ProcessGroup(child.id());
        tracing::debug!(
            event = "engine_started",
            pid = child.id(),
            "solver process started"
        );
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::new(ErrorKind::Crashed))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ProviderError::new(ErrorKind::Crashed))?;
        let collected = async {
            let (status, output, ()) = tokio::try_join!(
                child.wait(),
                read_bounded(stdout, self.config.stdout_limit),
                drain(stderr)
            )?;
            Ok::<_, std::io::Error>((status, output))
        };
        let result = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => Err(ProviderError::new(ErrorKind::Cancelled)),
            _ = sleep_until(context.deadline) => Err(ProviderError::new(ErrorKind::ExecutionTimeout)),
            output = collected => match output {
                Ok((status, bytes)) => {
                    if status.success() { parse_output(&bytes, job.kind) }
                    else if status.code() == Some(1) {
                        // Exit 1 also has structured error output. Never accept a contradictory success.
                        match parse_output(&bytes, job.kind) {
                            Err(error) => Err(error),
                            Ok(_) => Err(ProviderError::new(ErrorKind::InvalidOutput)),
                        }
                    } else {
                        tracing::warn!(event = "engine_exit_failed", ?status, "solver process exited unexpectedly");
                        Err(ProviderError::new(ErrorKind::Crashed))
                    }
                },
                Err(_) => Err(ProviderError::new(ErrorKind::InvalidOutput)),
            }
        };
        // Reap before returning, including on pipe overflow, cancellation and timeout.
        terminate(&mut child, &group, self.config.terminate_grace).await;
        tracing::debug!(
            event = "engine_reaped",
            pid = group.0,
            "solver process reaped"
        );
        drop(group);
        result
    }
}

async fn read_bounded(
    mut reader: impl AsyncRead + Unpin,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(limit.min(65536));
    let mut chunk = [0_u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(bytes);
        }
        if n > limit.saturating_sub(bytes.len()) {
            return Err(std::io::Error::other("output limit"));
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}

async fn drain(mut reader: impl AsyncRead + Unpin) -> std::io::Result<()> {
    let mut chunk = [0_u8; 8192];
    while reader.read(&mut chunk).await? != 0 {}
    Ok(())
}

struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    fn signal(&self, force: bool) {
        #[cfg(unix)]
        if let Some(id) = self.0 {
            use nix::{
                sys::signal::{Signal, killpg},
                unistd::Pid,
            };
            let signal = if force {
                Signal::SIGKILL
            } else {
                Signal::SIGTERM
            };
            let _ = killpg(Pid::from_raw(id as i32), signal);
        }
        #[cfg(not(unix))]
        let _ = force;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(true);
    }
}

async fn terminate(child: &mut Child, group: &ProcessGroup, grace: Duration) {
    group.signal(false);
    if timeout(grace, child.wait()).await.is_err() {
        group.signal(true);
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    group.signal(true);
}

#[derive(Deserialize)]
struct UpstreamOutput {
    cleared: bool,
    error: Option<String>,
    turnstile: Option<String>,
    cookies: Option<Vec<Cookie>>,
    user_agent: Option<String>,
    exit: Option<UpstreamExit>,
    elapsed_ms: Option<u64>,
}

#[derive(Deserialize)]
struct UpstreamExit {
    address: String,
}

pub fn parse_output(bytes: &[u8], kind: SolveKind) -> Result<SolveResult, ProviderError> {
    let value: UpstreamOutput =
        serde_json::from_slice(bytes).map_err(|_| ProviderError::new(ErrorKind::InvalidOutput))?;
    if value.error.is_some() || !value.cleared {
        return Err(ProviderError::new(ErrorKind::Unsolvable));
    }
    let result = SolveResult {
        token: if kind == SolveKind::Turnstile {
            value.turnstile
        } else {
            None
        },
        cookies: value
            .cookies
            .ok_or_else(|| ProviderError::new(ErrorKind::InvalidOutput))?,
        user_agent: value.user_agent.filter(|v| !v.is_empty()),
        exit_ip: value
            .exit
            .map(|exit| exit.address)
            .filter(|ip| ip.parse::<std::net::IpAddr>().is_ok()),
        elapsed_ms: value
            .elapsed_ms
            .ok_or_else(|| ProviderError::new(ErrorKind::InvalidOutput))?,
    };
    if kind == SolveKind::CfClearance && result.user_agent.is_none() {
        return Err(ProviderError::new(ErrorKind::InvalidOutput));
    }
    result.validate(kind)?;
    Ok(result)
}
