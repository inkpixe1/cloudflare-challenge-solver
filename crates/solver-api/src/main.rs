use solver_api::{AppState, config::Config, providers::Providers, tasks::TaskService};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        std::process::exit(if solver_api::healthcheck().await {
            0
        } else {
            1
        });
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                "warn,solver_api=info,provider_proofofbots=info,provider_legacy_http=info".into()
            }),
        )
        .json()
        .init();
    if let Err(error) = serve().await {
        tracing::error!(
            event = "service_failed",
            error,
            "service startup or serving failed"
        );
        std::process::exit(1);
    }
}

async fn serve() -> Result<(), String> {
    let config = Arc::new(Config::from_env()?);
    tracing::info!(
        event = "service_starting",
        wrapper_version = solver_api::wrapper_version(),
        workers = config.workers,
        max_queue = config.max_queue,
        max_tasks = config.max_tasks,
        default_timeout_ms = config.default_timeout.as_millis() as u64,
        queue_timeout_ms = config.queue_timeout.as_millis() as u64,
        authentication = !config.keys.is_empty(),
        warp_enabled = config.warp_proxy.is_some(),
        default_proxy_enabled = config.default_proxy.is_some(),
        "solver API starting"
    );
    if config.keys.is_empty() {
        tracing::warn!("API_KEY is empty; API authentication is disabled");
    }
    for name in ["HEADLESS", "headless", "CHROME_BIN"] {
        if std::env::var_os(name).is_some() {
            tracing::warn!(
                name,
                "browser setting does not apply to the core CLI provider"
            );
        }
    }
    let providers = Providers::from_config(&config)?;
    let engine = if let Some(path) = &config.engine_metadata {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|_| "cannot read ENGINE_METADATA")?;
        serde_json::from_slice(&bytes).map_err(|_| "invalid ENGINE_METADATA JSON")?
    } else {
        serde_json::Value::Null
    };
    let service = TaskService::new(config.clone(), providers);
    service.refresh_readiness().await;
    let stop_monitor = CancellationToken::new();
    let monitor = {
        let service = service.clone();
        let stop = stop_monitor.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {
                        service.cleanup();
                        service.refresh_readiness().await;
                    }
                }
            }
        })
    };
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|_| "cannot bind BIND_ADDRESS / PORT")?;
    tracing::info!(event = "service_listening", address = %config.listen, workers = config.workers, ready = service.ready(), "solver API listening");
    let app = solver_api::router(AppState {
        service: service.clone(),
        version: solver_api::version_info(engine),
    });
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            stop_monitor.cancel();
            service.shutdown().await;
        })
        .await;
    monitor.abort();
    result.map_err(|_| "HTTP server failed".into())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
