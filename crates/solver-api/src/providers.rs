use crate::config::Config;
use provider_proofofbots::{CliConfig, CliProvider};
use solver_contract::{SolveKind, SolverProvider};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

pub struct ProviderSlot {
    pub provider: Arc<dyn SolverProvider>,
    pub gate: Arc<Semaphore>,
    healthy: AtomicBool,
    checked: AtomicBool,
}

impl ProviderSlot {
    pub fn new(provider: Arc<dyn SolverProvider>, workers: usize) -> Self {
        Self {
            provider,
            gate: Arc::new(Semaphore::new(workers)),
            healthy: AtomicBool::new(false),
            checked: AtomicBool::new(false),
        }
    }

    pub fn ready(&self) -> bool {
        self.healthy.load(Ordering::Acquire)
    }

    pub async fn refresh(&self) {
        let ready = self.provider.check_ready().await;
        let previous = self.healthy.swap(ready, Ordering::AcqRel);
        let checked = self.checked.swap(true, Ordering::AcqRel);
        if !checked || previous != ready {
            if ready {
                tracing::info!(
                    event = "provider_readiness",
                    provider = self.provider.id(),
                    ready,
                    "solver provider is ready"
                );
            } else {
                tracing::warn!(
                    event = "provider_readiness",
                    provider = self.provider.id(),
                    ready,
                    "solver provider is unavailable"
                );
            }
        }
    }
}

pub struct Providers {
    pub cloudflare: Arc<ProviderSlot>,
}

impl Providers {
    pub fn from_config(config: &Config) -> Self {
        let cloudflare = Arc::new(ProviderSlot::new(
            Arc::new(CliProvider::new(CliConfig {
                binary: config.engine_bin.clone(),
                metadata: config.engine_metadata.clone(),
                stdout_limit: config.stdout_limit,
                heap_mb: config.heap_mb,
                net_threads: config.net_threads,
                terminate_grace: Duration::from_millis(500),
            })),
            config.workers,
        ));
        Self { cloudflare }
    }

    pub fn for_kind(&self, kind: SolveKind) -> Arc<ProviderSlot> {
        match kind {
            SolveKind::Turnstile | SolveKind::CfClearance => self.cloudflare.clone(),
        }
    }

    pub fn all(&self) -> Vec<Arc<ProviderSlot>> {
        vec![self.cloudflare.clone()]
    }

    pub fn ready(&self) -> bool {
        self.all().iter().all(|slot| slot.ready())
    }
}
