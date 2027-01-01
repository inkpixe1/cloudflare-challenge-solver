use crate::{config::Config, logging, providers::Providers};
use futures_util::FutureExt;
use sha2::{Digest, Sha256};
use solver_contract::{ErrorKind, ExecutionContext, ProviderError, SolveJob, SolveResult};
use std::{
    collections::HashMap,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, sleep_until, timeout, timeout_at},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument;

pub type Owner = [u8; 32];

pub fn owner(key: &str) -> Owner {
    Sha256::digest(key.as_bytes()).into()
}

#[derive(Clone)]
pub enum TaskView {
    Processing,
    Complete(Result<Arc<SolveResult>, ProviderError>),
}

struct Task {
    owner: Owner,
    created: Instant,
    started: Option<Instant>,
    state: TaskView,
    cancellation: CancellationToken,
}

pub struct TaskService {
    pub config: Arc<Config>,
    pub providers: Providers,
    tasks: Mutex<HashMap<String, Task>>,
    running: Arc<Semaphore>,
    pending: Arc<Semaphore>,
    preflight: Arc<Semaphore>,
    tracker: TaskTracker,
    stop_queue: CancellationToken,
    accepting: AtomicBool,
    warp_ready: AtomicBool,
    warp_checked: AtomicBool,
}

impl TaskService {
    pub fn new(config: Arc<Config>, providers: Providers) -> Arc<Self> {
        Arc::new(Self {
            running: Arc::new(Semaphore::new(config.workers)),
            pending: Arc::new(Semaphore::new(config.max_queue)),
            preflight: Arc::new(Semaphore::new(config.workers.clamp(1, 8))),
            warp_ready: AtomicBool::new(config.warp_proxy.is_none()),
            warp_checked: AtomicBool::new(false),
            config,
            providers,
            tasks: Mutex::new(HashMap::new()),
            tracker: TaskTracker::new(),
            stop_queue: CancellationToken::new(),
            accepting: AtomicBool::new(true),
        })
    }

    pub fn submit(self: &Arc<Self>, job: SolveJob, owner: Owner) -> Result<String, ProviderError> {
        if !self.accepting.load(Ordering::Acquire) {
            return Err(self.reject(&job, "shutting_down"));
        }
        let pending = self
            .pending
            .clone()
            .try_acquire_owned()
            .map_err(|_| self.reject(&job, "queue_full"))?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let cancellation = CancellationToken::new();
        let created = Instant::now();
        let tracked;
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            self.purge_locked(&mut tasks);
            if !self.accepting.load(Ordering::Acquire) {
                return Err(self.reject(&job, "shutting_down"));
            }
            if tasks.len() >= self.config.max_tasks {
                return Err(self.reject(&job, "task_store_full"));
            }
            tasks.insert(
                id.clone(),
                Task {
                    owner,
                    created,
                    started: None,
                    state: TaskView::Processing,
                    cancellation: cancellation.clone(),
                },
            );
            // Register while holding the admission lock so shutdown cannot miss a just-accepted task.
            tracked = self.tracker.token();
        }
        let service = self.clone();
        let task_id = id.clone();
        let provider = self.providers.for_kind(job.kind);
        let proxy_source = if job.probe_proxy {
            "request"
        } else if self.config.warp_proxy.is_some() {
            "warp"
        } else if job.proxy.is_some() {
            "default"
        } else {
            "direct"
        };
        let span = tracing::info_span!(
            "task",
            task_id = %id,
            task_type = logging::task_type(job.kind),
            target_origin = %logging::target_origin(&job.url),
            provider = provider.as_ref().map(|slot| slot.provider.id()).unwrap_or("unconfigured"),
            proxy_source,
            timeout_ms = job.execution_budget.as_millis() as u64,
        );
        span.in_scope(|| {
            let (capacity, available, active) = self.snapshot();
            tracing::info!(
                event = "task_queued",
                capacity,
                available,
                active,
                queued = self.config.max_queue - self.pending.available_permits(),
                "task accepted and queued"
            );
        });
        tokio::spawn(
            async move {
                let _tracked = tracked;
                let outcome =
                    AssertUnwindSafe(service.run(&task_id, job, cancellation, created, pending))
                        .catch_unwind()
                        .await;
                if outcome.is_err() {
                    tracing::error!(event = "task_panicked", "task execution panicked");
                    service.finish(&task_id, Err(ProviderError::new(ErrorKind::Crashed)));
                }
                let (_, available, active) = service.snapshot();
                tracing::debug!(
                    event = "task_resources_released",
                    available,
                    active,
                    "task resources released"
                );
            }
            .instrument(span),
        );
        Ok(id)
    }

    fn reject(&self, job: &SolveJob, reason: &'static str) -> ProviderError {
        let (capacity, available, active) = self.snapshot();
        tracing::warn!(
            event = "task_rejected",
            task_type = logging::task_type(job.kind),
            target_origin = %logging::target_origin(&job.url),
            reason,
            error_code = "ERROR_NO_SLOT_AVAILABLE",
            capacity,
            available,
            active,
            queued = self.config.max_queue - self.pending.available_permits(),
            "task admission rejected"
        );
        ProviderError::new(ErrorKind::NoSlot)
    }

    async fn run(
        &self,
        id: &str,
        job: SolveJob,
        cancellation: CancellationToken,
        created: Instant,
        pending: OwnedSemaphorePermit,
    ) {
        let admission_deadline = created + self.config.queue_timeout;
        let Some(slot) = self.providers.for_kind(job.kind) else {
            self.finish(id, Err(ProviderError::new(ErrorKind::Unsupported)));
            return;
        };
        let admission = async {
            if !job.probe_proxy
                && self.config.warp_proxy.is_some()
                && !self.warp_ready.load(Ordering::Acquire)
            {
                return Err(ProviderError::new(ErrorKind::ProxyUnavailable));
            }
            if job.probe_proxy {
                tracing::debug!(event = "proxy_probe_started", "request proxy probe started");
                let _probe = self
                    .preflight
                    .acquire()
                    .await
                    .map_err(|_| ProviderError::new(ErrorKind::NoSlot))?;
                if let Some(proxy) = &job.proxy {
                    probe_proxy(proxy, &job.url, self.config.probe_timeout).await?;
                }
                tracing::debug!(
                    event = "proxy_probe_completed",
                    "request proxy probe passed"
                );
            }
            // Provider permit first: an unavailable backend must not take a global execution slot.
            let provider_permit = slot
                .gate
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ProviderError::new(ErrorKind::NoSlot))?;
            if !slot.ready() {
                return Err(ProviderError::new(ErrorKind::Unsolvable));
            }
            let global_permit = self
                .running
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ProviderError::new(ErrorKind::NoSlot))?;
            Ok((provider_permit, global_permit))
        };
        let permits = tokio::select! {
            biased;
            _ = self.stop_queue.cancelled() => Err(ProviderError::new(ErrorKind::Cancelled)),
            _ = cancellation.cancelled() => Err(ProviderError::new(ErrorKind::Cancelled)),
            result = timeout_at(admission_deadline, admission) => result.unwrap_or_else(|_| Err(ProviderError::new(ErrorKind::NoSlot))),
        };
        let (_provider_permit, _global_permit) = match permits {
            Ok(permits) => permits,
            Err(error) => {
                self.finish(id, Err(error));
                return;
            }
        };
        drop(pending);
        let started = Instant::now();
        if let Some(task) = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            task.started = Some(started);
        }
        let (_, available, active) = self.snapshot();
        tracing::info!(
            event = "task_started",
            queue_ms = started.duration_since(created).as_millis() as u64,
            available,
            active,
            "task execution started"
        );
        let deadline = started + job.execution_budget;
        let context = ExecutionContext {
            deadline,
            cancellation: cancellation.clone(),
        };
        let solve = slot.provider.solve(&job, context);
        tokio::pin!(solve);
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                self.finish(id, Err(ProviderError::new(ErrorKind::Cancelled)));
                let _ = solve.await;
            },
            _ = sleep_until(deadline) => {
                self.finish(id, Err(ProviderError::new(ErrorKind::ExecutionTimeout)));
                cancellation.cancel();
                // CLI reaps its process; legacy drains its remote task while keeping both permits.
                let _ = solve.await;
            },
            outcome = &mut solve => {
                let outcome = outcome.and_then(|value| { value.validate(job.kind)?; Ok(value) });
                self.finish(id, outcome);
            },
        }
    }

    fn finish(&self, id: &str, outcome: Result<SolveResult, ProviderError>) {
        let outcome = outcome.map(Arc::new);
        let (queue_ms, execution_ms, total_ms, phase) = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let Some(task) = tasks.get_mut(id) else {
                return;
            };
            if !matches!(task.state, TaskView::Processing) {
                return;
            }
            let now = Instant::now();
            let queue_ms = task
                .started
                .unwrap_or(now)
                .duration_since(task.created)
                .as_millis() as u64;
            let execution_ms = task
                .started
                .map(|start| now.duration_since(start).as_millis() as u64)
                .unwrap_or(0);
            let total_ms = now.duration_since(task.created).as_millis() as u64;
            let phase = if task.started.is_some() {
                "execution"
            } else {
                "admission"
            };
            task.state = TaskView::Complete(outcome.clone());
            (queue_ms, execution_ms, total_ms, phase)
        };
        match &outcome {
            Ok(result) => {
                tracing::info!(
                    event = "task_completed",
                    queue_ms,
                    execution_ms,
                    total_ms,
                    provider_elapsed_ms = result.elapsed_ms,
                    has_token = result.token.is_some(),
                    cookies_count = result.cookies.len(),
                    "task completed successfully"
                );
            }
            Err(error) => {
                tracing::warn!(
                    event = "task_failed",
                    queue_ms, execution_ms, total_ms, phase,
                    error_kind = ?error.kind,
                    error_code = error.code(),
                    error_description = error.message,
                    "task failed"
                );
            }
        }
    }

    pub fn view(&self, id: &str, owner: Owner) -> Option<TaskView> {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        self.purge_locked(&mut tasks);
        let view = tasks
            .get(id)
            .filter(|task| task.owner == owner && task.created.elapsed() < self.config.task_ttl)
            .map(|task| task.state.clone());
        if let Some(view) = &view {
            let status = match view {
                TaskView::Processing => "processing",
                TaskView::Complete(Ok(_)) => "ready",
                TaskView::Complete(Err(_)) => "failed",
            };
            tracing::debug!(
                event = "result_polled",
                task_id = id,
                status,
                "task result queried"
            );
        } else {
            tracing::debug!(
                event = "result_not_found",
                "task not found, not owned or expired"
            );
        }
        view
    }

    fn purge_locked(&self, tasks: &mut HashMap<String, Task>) {
        let before = tasks.len();
        tasks.retain(|_, task| {
            if task.created.elapsed() < self.config.task_ttl {
                return true;
            }
            task.cancellation.cancel();
            matches!(task.state, TaskView::Processing)
        });
        let removed = before - tasks.len();
        if removed > 0 {
            tracing::debug!(
                event = "tasks_expired",
                removed,
                retained = tasks.len(),
                "expired task records removed"
            );
        }
    }

    pub fn cleanup(&self) {
        self.purge_locked(&mut self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn snapshot(&self) -> (usize, usize, usize) {
        let capacity = self.config.workers;
        let available = self.running.available_permits();
        (capacity, available, capacity - available)
    }

    pub fn ready(&self) -> bool {
        self.accepting.load(Ordering::Acquire)
            && self.providers.ready()
            && self.warp_ready.load(Ordering::Acquire)
    }

    pub async fn refresh_readiness(&self) {
        let slots = self.providers.all();
        futures_util::future::join_all(slots.iter().map(|slot| slot.refresh())).await;
        if let Some(proxy) = &self.config.warp_proxy {
            let ready = probe_warp(
                proxy,
                &self.config.warp_check_url,
                self.config.probe_timeout,
            )
            .await
            .is_ok();
            let previous = self.warp_ready.swap(ready, Ordering::AcqRel);
            let checked = self.warp_checked.swap(true, Ordering::AcqRel);
            if !checked || previous != ready {
                if ready {
                    tracing::info!(
                        event = "warp_readiness",
                        ready,
                        "external WARP proxy is ready"
                    );
                } else {
                    tracing::warn!(
                        event = "warp_readiness",
                        ready,
                        "external WARP proxy is unavailable"
                    );
                }
            }
        }
    }

    pub async fn shutdown(&self) {
        let (_, _, active) = self.snapshot();
        tracing::info!(
            event = "service_stopping",
            active,
            queued = self.config.max_queue - self.pending.available_permits(),
            grace_seconds = self.config.shutdown_grace.as_secs(),
            "service stopping; draining accepted tasks"
        );
        {
            let _tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            self.accepting.store(false, Ordering::Release);
            self.stop_queue.cancel();
            self.tracker.close();
        }
        if timeout(self.config.shutdown_grace, self.tracker.wait())
            .await
            .is_err()
        {
            tracing::warn!(
                event = "shutdown_cancelling",
                "shutdown grace expired; cancelling remaining tasks"
            );
            for task in self
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
            {
                task.cancellation.cancel();
            }
            if timeout(Duration::from_secs(3), self.tracker.wait())
                .await
                .is_err()
            {
                tracing::warn!(
                    event = "shutdown_incomplete",
                    "shutdown deadline reached; remote legacy tasks may still be draining"
                );
                return;
            }
        }
        tracing::info!(event = "service_drained", "accepted tasks drained");
    }
}

pub async fn probe_proxy(proxy: &str, target: &str, budget: Duration) -> Result<(), ProviderError> {
    let failure = || ProviderError::new(ErrorKind::ProxyUnavailable);
    let proxy = reqwest::Proxy::all(proxy).map_err(|_| failure())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(budget)
        .build()
        .map_err(|_| failure())?;
    let response = client.head(target).send().await.map_err(|_| failure())?;
    // Any target HTTP status proves the proxy path, except proxy authentication rejection.
    if response.status() == reqwest::StatusCode::PROXY_AUTHENTICATION_REQUIRED {
        return Err(failure());
    }
    Ok(())
}

async fn probe_warp(proxy: &str, target: &str, budget: Duration) -> Result<(), ProviderError> {
    let failure = || ProviderError::new(ErrorKind::ProxyUnavailable);
    let proxy = reqwest::Proxy::all(proxy).map_err(|_| failure())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(budget)
        .build()
        .map_err(|_| failure())?;
    let mut response = client.get(target).send().await.map_err(|_| failure())?;
    if !response.status().is_success() {
        return Err(failure());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if chunk.len() > (16 * 1024_usize).saturating_sub(body.len()) {
            return Err(failure());
        }
        body.extend_from_slice(&chunk);
    }
    let body = std::str::from_utf8(&body).map_err(|_| failure())?;
    let ip = body.lines().find_map(|line| line.strip_prefix("ip="));
    let warp = body.lines().find_map(|line| line.strip_prefix("warp="));
    if ip.is_none_or(|ip| ip.parse::<std::net::IpAddr>().is_err())
        || !matches!(warp, Some("on" | "plus"))
    {
        return Err(failure());
    }
    Ok(())
}
