use std::{env, net::SocketAddr, path::PathBuf, time::Duration};
use url::Url;

#[derive(Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub keys: Vec<String>,
    pub dyno: String,
    pub workers: usize,
    pub legacy_workers: usize,
    pub max_queue: usize,
    pub max_tasks: usize,
    pub queue_timeout: Duration,
    pub task_ttl: Duration,
    pub default_timeout: Duration,
    pub probe_timeout: Duration,
    pub shutdown_grace: Duration,
    pub engine_bin: PathBuf,
    pub engine_metadata: Option<PathBuf>,
    pub stdout_limit: usize,
    pub heap_mb: usize,
    pub net_threads: usize,
    pub default_proxy: Option<String>,
    pub warp_proxy: Option<String>,
    pub warp_check_url: String,
    pub legacy_url: Option<Url>,
    pub legacy_key: String,
    pub cloudflare_legacy: bool,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let workers = if env::var_os("SOLVER_WORKERS").is_some() {
            number("SOLVER_WORKERS", 2, 1, 800)?
        } else if ["MAX_BROWSERS", "BROWSERS", "TABS"]
            .iter()
            .any(|name| env::var_os(name).is_some())
        {
            let browsers = env::var("MAX_BROWSERS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v != 0)
                .or_else(|| env::var("BROWSERS").ok().and_then(|v| v.parse().ok()))
                .unwrap_or(2)
                .clamp(1, 16);
            let tabs = env::var("TABS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(4)
                .clamp(1, 50);
            browsers * tabs
        } else {
            2
        };
        let timeout = Duration::from_millis(number("timeOut", 29000, 1, 180000)? as u64);
        let queue = Duration::from_millis(number("QUEUE_TIMEOUT_MS", 20000, 1, 300000)? as u64);
        let ttl = Duration::from_secs(number("TASK_TTL_SECONDS", 600, 1, 86400)? as u64);
        if ttl <= queue + Duration::from_secs(185) {
            return Err("TASK_TTL_SECONDS must exceed the queue budget plus 185 seconds".into());
        }
        let warp = boolean("WARP", false)?;
        let warp_proxy = if warp {
            Some(normalize_proxy(
                &env::var("WARP_PROXY_URL").map_err(|_| "WARP=1 requires WARP_PROXY_URL")?,
            )?)
        } else {
            None
        };
        let default_proxy = optional("DEFAULT_PROXY")
            .map(|v| normalize_proxy(&v))
            .transpose()?;
        let legacy_url = optional("LEGACY_API_URL")
            .map(|value| {
                let mut url = valid_url(&value)?;
                if !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(
                        "LEGACY_API_URL must not contain credentials, query or fragment"
                            .to_string(),
                    );
                }
                if !url.path().ends_with('/') {
                    url.set_path(&format!("{}/", url.path()));
                }
                Ok(url)
            })
            .transpose()?;
        let cloudflare_legacy = match env::var("CLOUDFLARE_PROVIDER")
            .as_deref()
            .unwrap_or("proofofbots-cli")
        {
            "proofofbots-cli" => false,
            "legacy-http" if legacy_url.is_some() => true,
            _ => return Err(
                "CLOUDFLARE_PROVIDER must be proofofbots-cli, or legacy-http with LEGACY_API_URL"
                    .into(),
            ),
        };
        let engine_bin =
            PathBuf::from(env::var("ENGINE_BIN").unwrap_or_else(|_| "/app/bin/cf-solve".into()));
        if !engine_bin.is_absolute() {
            return Err("ENGINE_BIN must be an absolute path".into());
        }
        let listen = format!(
            "{}:{}",
            env::var("BIND_ADDRESS").unwrap_or_else(|_| "0.0.0.0".into()),
            number("PORT", 3000, 1, 65535)?
        )
        .parse()
        .map_err(|_| "invalid BIND_ADDRESS / PORT")?;
        let warp_check_url = env::var("WARP_CHECK_URL")
            .unwrap_or_else(|_| "https://www.cloudflare.com/cdn-cgi/trace".into());
        valid_url(&warp_check_url)?;
        let max_queue = number("MAX_QUEUE", 32, 1, 100000)?;
        let max_tasks = number("MAX_TASKS", 10000, 1, 1000000)?;
        if max_tasks < workers {
            return Err("MAX_TASKS must be at least SOLVER_WORKERS".into());
        }
        Ok(Self {
            listen,
            keys: env::var("API_KEY")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            dyno: env::var("DYNO")
                .unwrap_or_else(|_| "local".into())
                .chars()
                .filter(|c| c.is_ascii() && !c.is_control())
                .collect(),
            workers,
            legacy_workers: number("LEGACY_WORKERS", workers, 1, 800)?,
            max_queue,
            max_tasks,
            queue_timeout: queue,
            task_ttl: ttl,
            default_timeout: timeout,
            probe_timeout: Duration::from_millis(
                number("PROXY_PROBE_TIMEOUT_MS", 5000, 1, 30000)? as u64
            ),
            shutdown_grace: Duration::from_secs(
                number("SHUTDOWN_GRACE_SECONDS", 30, 1, 300)? as u64
            ),
            engine_bin,
            engine_metadata: optional("ENGINE_METADATA").map(PathBuf::from),
            stdout_limit: number(
                "ENGINE_STDOUT_LIMIT_BYTES",
                32 * 1024 * 1024,
                1024,
                128 * 1024 * 1024,
            )?,
            heap_mb: number("CF_HEAP_MB", 512, 16, 4096)?,
            net_threads: number("CF_NET_THREADS", 2, 1, 32)?,
            default_proxy,
            warp_proxy,
            warp_check_url,
            legacy_url,
            legacy_key: env::var("LEGACY_API_KEY").unwrap_or_default(),
            cloudflare_legacy,
        })
    }
}

fn optional(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn number(name: &str, default: usize, min: usize, max: usize) -> Result<usize, String> {
    let value = match env::var(name) {
        Ok(value) => value
            .parse()
            .map_err(|_| format!("{name} must be an integer"))?,
        Err(_) => default,
    };
    if !(min..=max).contains(&value) {
        return Err(format!("{name} must be between {min} and {max}"));
    }
    Ok(value)
}

fn boolean(name: &str, default: bool) -> Result<bool, String> {
    match optional(name)
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => Ok(default),
        Some("1" | "true" | "yes" | "on") => Ok(true),
        Some("0" | "false" | "no" | "off") => Ok(false),
        _ => Err(format!("{name} must be a boolean")),
    }
}

pub fn valid_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "url must be an absolute http:// or https:// URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("url must be an absolute http:// or https:// URL".into());
    }
    Ok(url)
}

pub fn normalize_proxy(value: &str) -> Result<String, String> {
    let value = value.trim();
    let (scheme, rest) = value.split_once("://").unwrap_or(("http", value));
    // Preserve the reference service's host:port:user:pass shorthand, then let Url
    // perform all actual host/port and credential encoding work.
    if !rest.contains('@') && !rest.starts_with('[') {
        let parts: Vec<_> = rest.splitn(4, ':').collect();
        if let [host, port, username, password] = parts.as_slice() {
            let mut proxy = Url::parse(&format!("{scheme}://{host}:{port}/"))
                .map_err(|_| "bad proxy: invalid host or port")?;
            proxy
                .set_username(username)
                .map_err(|_| "bad proxy credentials")?;
            proxy
                .set_password(Some(password))
                .map_err(|_| "bad proxy credentials")?;
            return normalize_proxy(proxy.as_str());
        }
    }
    let value = if value.contains("://") {
        value.to_string()
    } else {
        format!("http://{value}")
    };
    let mut url =
        Url::parse(&value).map_err(|_| "bad proxy: expected protocol://[user:pass@]host:port")?;
    if url.scheme() == "socks" {
        let _ = url.set_scheme("socks5");
    }
    if !matches!(
        url.scheme(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) || url.host_str().is_none()
        || url.port_or_known_default().is_none_or(|port| port == 0)
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err("bad proxy: unsupported protocol or invalid host/port".into());
    }
    Ok(url.to_string())
}
