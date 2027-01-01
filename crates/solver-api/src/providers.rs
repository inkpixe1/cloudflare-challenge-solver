use crate::config::Config;
use provider_legacy_http::{LegacyConfig, LegacyProvider};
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
        self.healthy.load(Ordering::Acquire) && self.provider.available()
    }

    pub async fn refresh(&self) {
        let ready = self.provider.check_ready().await && self.provider.available();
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
    pub legacy: Option<Arc<ProviderSlot>>,
}

impl Providers {
    pub fn from_config(config: &Config) -> Result<Self, String> {
        let legacy = config
            .legacy_url
            .as_ref()
            .map(|base_url| {
                let provider = LegacyProvider::new(LegacyConfig {
                    base_url: base_url.clone(),
                    api_key: config.legacy_key.clone(),
                    poll_interval: Duration::from_secs(1),
                    request_timeout: Duration::from_secs(5),
                    drain_timeout: Duration::from_secs(210),
                })
                .map_err(|_| "could not initialize legacy HTTP provider".to_string())?;
                Ok::<_, String>(Arc::new(ProviderSlot::new(
                    Arc::new(provider),
                    config.legacy_workers,
                )))
            })
            .transpose()?;
        let cloudflare = if config.cloudflare_legacy {
            legacy.clone().ok_or("legacy provider is required")?
        } else {
            Arc::new(ProviderSlot::new(
                Arc::new(CliProvider::new(CliConfig {
                    binary: config.engine_bin.clone(),
                    metadata: config.engine_metadata.clone(),
                    stdout_limit: config.stdout_limit,
                    heap_mb: config.heap_mb,
                    net_threads: config.net_threads,
                    terminate_grace: Duration::from_millis(500),
                })),
                config.workers,
            ))
        };
        Ok(Self { cloudflare, legacy })
    }

    pub fn for_kind(&self, kind: SolveKind) -> Option<Arc<ProviderSlot>> {
        match kind {
            SolveKind::Turnstile | SolveKind::CfClearance => Some(self.cloudflare.clone()),
            _ => self.legacy.clone(),
        }
    }

    pub fn all(&self) -> Vec<Arc<ProviderSlot>> {
        let mut slots = vec![self.cloudflare.clone()];
        if let Some(legacy) = &self.legacy
            && !Arc::ptr_eq(legacy, &self.cloudflare)
        {
            slots.push(legacy.clone());
        }
        slots
    }

    pub fn ready(&self) -> bool {
        self.all().iter().all(|slot| slot.ready())
    }
}
