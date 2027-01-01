#![allow(dead_code)]
use async_trait::async_trait;
use solver_api::{
    AppState,
    config::Config,
    providers::{ProviderSlot, Providers},
    tasks::TaskService,
};
use solver_contract::{
    Cookie, ErrorKind, ExecutionContext, ProviderError, SolveJob, SolveKind, SolveResult,
    SolverProvider,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

pub fn config() -> Config {
    Config {
        listen: "127.0.0.1:3000".parse().unwrap(),
        keys: vec!["key-a".into(), "key-b".into()],
        dyno: "test".into(),
        workers: 1,
        legacy_workers: 1,
        max_queue: 4,
        max_tasks: 20,
        queue_timeout: Duration::from_secs(2),
        task_ttl: Duration::from_secs(600),
        default_timeout: Duration::from_secs(1),
        probe_timeout: Duration::from_millis(100),
        shutdown_grace: Duration::from_millis(100),
        engine_bin: PathBuf::from("/not-executed"),
        engine_metadata: None,
        stdout_limit: 65536,
        heap_mb: 128,
        net_threads: 1,
        default_proxy: None,
        warp_proxy: None,
        warp_check_url: "https://example.test/".into(),
        legacy_url: None,
        legacy_key: String::new(),
        cloudflare_legacy: false,
    }
}

pub struct MockProvider {
    pub delay: Duration,
    pub jobs: Mutex<Vec<SolveJob>>,
}

#[async_trait]
impl SolverProvider for MockProvider {
    fn id(&self) -> &'static str {
        "fixture"
    }
    fn supports(&self, _kind: SolveKind) -> bool {
        true
    }
    async fn check_ready(&self) -> bool {
        true
    }
    async fn solve(
        &self,
        job: &SolveJob,
        context: ExecutionContext,
    ) -> Result<SolveResult, ProviderError> {
        self.jobs.lock().unwrap().push(job.clone());
        tokio::select! {
            _ = context.cancellation.cancelled() => Err(ProviderError::new(ErrorKind::Cancelled)),
            _ = tokio::time::sleep(self.delay) => Ok(SolveResult {
                token: job.kind.requires_token().then(|| "fixture-token".into()),
                cookies: if job.kind == SolveKind::CfClearance { vec![Cookie { name:"cf_clearance".into(), value:"fixture-cookie".into() }] } else { vec![] },
                user_agent: (job.kind == SolveKind::CfClearance).then(|| "fixture-UA".into()),
                exit_ip: None, elapsed_ms: 1234,
            })
        }
    }
}

pub async fn app(
    config: Config,
    delay: Duration,
    legacy: bool,
) -> (axum::Router, Arc<TaskService>, Arc<MockProvider>) {
    let provider = Arc::new(MockProvider {
        delay,
        jobs: Mutex::new(Vec::new()),
    });
    let slot = Arc::new(ProviderSlot::new(provider.clone(), config.workers));
    let providers = Providers {
        cloudflare: slot.clone(),
        legacy: legacy.then_some(slot),
    };
    let service = TaskService::new(Arc::new(config), providers);
    service.refresh_readiness().await;
    let router = solver_api::router(AppState {
        service: service.clone(),
        version: serde_json::json!({"fixture":true}),
    });
    (router, service, provider)
}
