//! Pure-Rust HTTP client, priority/concurrency scheduler, coalescing, and host health.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use cozi_core::{EngineConfig, EngineError, HostHealth, HostId, ProxyKind, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, ETAG, IF_NONE_MATCH, RETRY_AFTER};
use reqwest::{Client, Method, Proxy, StatusCode, redirect::Policy};
use tokio::sync::{Mutex, Semaphore, broadcast};
use tracing::{debug, warn};
use url::Url;

const MAX_API_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
const BREAKER_THRESHOLD: u32 = 5;
const BREAKER_COOLDOWN: Duration = Duration::from_secs(30);

fn api_redirect_allowed(from: &Url, to: &Url) -> bool {
    from.scheme() == "https"
        && to.scheme() == "https"
        && from.host_str() == to.host_str()
        && from.port_or_known_default() == to.port_or_known_default()
        && to.username().is_empty()
        && to.password().is_none()
}

fn provider_name(host: HostId) -> &'static str {
    match host {
        HostId::Custom(1) => "omdb",
        HostId::Custom(2) => "mdblist",
        HostId::Custom(3) => "fanart",
        HostId::Custom(4) => "trakt",
        HostId::Custom(5) => "tvmaze",
        HostId::Custom(6) => "tvdb",
        HostId::Custom(7) => "anilist",
        HostId::Custom(8) => "kitsu",
        HostId::Custom(9) => "fribb",
        HostId::Custom(10) => "ani.zip",
        HostId::TmdbApiPrimary | HostId::TmdbApiFallback | HostId::TmdbImages => "tmdb",
        HostId::Custom(_) => "custom",
    }
}

#[derive(Debug, Clone)]
struct BreakerState {
    failures: u32,
    health: HostHealth,
    opened_at: Option<Instant>,
}

impl Default for BreakerState {
    fn default() -> Self {
        Self {
            failures: 0,
            health: HostHealth::Unknown,
            opened_at: None,
        }
    }
}

type InflightResult = std::result::Result<Bytes, EngineError>;

/// Managed HTTP/2 + rustls networking layer with failover, coalescing, and rate-limit safety.
#[derive(Debug, Clone)]
pub struct ConditionalJsonBytes {
    pub body: Bytes,
    pub etag: Option<String>,
    pub not_modified: bool,
}

pub struct NetClient {
    api_client: Client,
    image_client: Client,
    api_sem: Arc<Semaphore>,
    image_sem: Arc<Semaphore>,
    global_sem: Arc<Semaphore>,
    breakers: Arc<Mutex<HashMap<HostId, BreakerState>>>,
    inflight: Arc<Mutex<HashMap<String, broadcast::Sender<InflightResult>>>>,
    simulate_offline: bool,
    simulate_blocked_host: Option<String>,
}

impl NetClient {
    pub fn new(config: &EngineConfig) -> Result<Self> {
        let api_client = Self::build_client(config, true)?;
        let image_client = Self::build_client(config, false)?;

        let mut breakers = HashMap::new();
        breakers.insert(HostId::TmdbApiPrimary, BreakerState::default());
        breakers.insert(HostId::TmdbApiFallback, BreakerState::default());
        breakers.insert(HostId::TmdbImages, BreakerState::default());

        Ok(Self {
            api_client,
            image_client,
            api_sem: Arc::new(Semaphore::new(6)),
            image_sem: Arc::new(Semaphore::new(12)),
            global_sem: Arc::new(Semaphore::new(20)),
            breakers: Arc::new(Mutex::new(breakers)),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            simulate_offline: config.simulate_offline,
            simulate_blocked_host: config.simulate_blocked_host.clone(),
        })
    }

    fn build_client(config: &EngineConfig, is_api: bool) -> Result<Client> {
        let mut builder = Client::builder()
            .https_only(true)
            .http2_adaptive_window(true)
            .connect_timeout(Duration::from_secs(4))
            .read_timeout(Duration::from_secs(if is_api { 10 } else { 15 }))
            .timeout(Duration::from_secs(if is_api { 20 } else { 30 }))
            .pool_max_idle_per_host(if is_api { 4 } else { 8 })
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .user_agent("Cozi/0.1 (pure-rust-ott)");

        if is_api {
            builder = builder.redirect(Policy::custom(|attempt| {
                if attempt.previous().len() < 3
                    && attempt
                        .previous()
                        .last()
                        .is_some_and(|from| api_redirect_allowed(from, attempt.url()))
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }));
        } else {
            builder = builder.redirect(Policy::limited(3));
        }

        match config.proxy.kind {
            ProxyKind::System => {}
            ProxyKind::Direct => {
                builder = builder.no_proxy();
            }
            ProxyKind::Http | ProxyKind::Socks5 | ProxyKind::Socks5h => {
                if let (Some(host), Some(port)) = (&config.proxy.host, config.proxy.port) {
                    let scheme = match config.proxy.kind {
                        ProxyKind::Http => "http",
                        ProxyKind::Socks5 => "socks5",
                        ProxyKind::Socks5h => "socks5h",
                        _ => "http",
                    };
                    let proxy_url = format!("{scheme}://{host}:{port}");
                    let mut proxy = Proxy::all(&proxy_url)
                        .map_err(|e| EngineError::Config(format!("invalid proxy URL: {e}")))?;
                    if let Some(user) = &config.proxy.username {
                        let pass = cozi_secrets::get_proxy_password().unwrap_or_default();
                        proxy = proxy.basic_auth(user, &pass);
                    }
                    builder = builder.proxy(proxy);
                }
            }
        }

        builder
            .build()
            .map_err(|e| EngineError::Network(format!("build reqwest client: {e}")))
    }

    pub async fn host_health_snapshot(&self) -> Vec<(HostId, HostHealth)> {
        let map = self.breakers.lock().await;
        map.iter().map(|(h, s)| (*h, s.health)).collect()
    }

    pub async fn is_circuit_open(&self, host: HostId) -> bool {
        let mut map = self.breakers.lock().await;
        if let Some(state) = map.get_mut(&host)
            && state.health == HostHealth::CircuitOpen
            && let Some(opened_at) = state.opened_at
        {
            if opened_at.elapsed() >= BREAKER_COOLDOWN {
                state.health = HostHealth::Degraded;
                state.opened_at = None;
                return false;
            }
            return true;
        }
        false
    }

    async fn record_success(&self, host: HostId) {
        let mut map = self.breakers.lock().await;
        let entry = map.entry(host).or_default();
        entry.failures = 0;
        entry.health = HostHealth::Healthy;
        entry.opened_at = None;
    }

    async fn record_failure(&self, host: HostId, blocked: bool) {
        let mut map = self.breakers.lock().await;
        let entry = map.entry(host).or_default();
        if blocked {
            entry.health = HostHealth::Blocked;
            entry.opened_at = Some(Instant::now());
            return;
        }
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= BREAKER_THRESHOLD {
            entry.health = HostHealth::CircuitOpen;
            entry.opened_at = Some(Instant::now());
        } else {
            entry.health = HostHealth::Degraded;
        }
    }

    /// Coalesced JSON GET with rate-limit/retry handling and ISP block classification.
    pub async fn get_json_bytes(
        &self,
        host: HostId,
        url: &Url,
        bearer_token: Option<&str>,
    ) -> Result<Bytes> {
        if self.simulate_offline {
            return Err(EngineError::Offline);
        }
        if let Some(blocked) = &self.simulate_blocked_host
            && url.host_str() == Some(blocked.as_str())
        {
            self.record_failure(host, true).await;
            return Err(EngineError::HostBlocked {
                host,
                evidence: "simulated host block".into(),
            });
        }
        if self.is_circuit_open(host).await {
            return Err(EngineError::HostBlocked {
                host,
                evidence: "circuit breaker open".into(),
            });
        }

        // Query parameters and credentials distinguish requests to the same endpoint.
        // Hash them so secrets never appear in the in-flight map's keys.
        let coalesce_key = {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            url.as_str().hash(&mut hash);
            bearer_token.hash(&mut hash);
            format!("{host}:{:016x}", hash.finish())
        };
        let (tx, mut rx, is_leader) = {
            let mut map = self.inflight.lock().await;
            if let Some(existing) = map.get(&coalesce_key) {
                (existing.clone(), existing.subscribe(), false)
            } else {
                let (tx, rx) = broadcast::channel(1);
                map.insert(coalesce_key.clone(), tx.clone());
                (tx, rx, true)
            }
        };

        if !is_leader {
            return rx
                .recv()
                .await
                .map_err(|_| EngineError::Network("coalesced request dropped".into()))?;
        }

        let res = self.execute_api_with_retries(host, url, bearer_token).await;

        {
            let mut map = self.inflight.lock().await;
            map.remove(&coalesce_key);
        }
        let _ = tx.send(res.clone());
        res
    }

    pub async fn get_json_bytes_with_etag(
        &self,
        host: HostId,
        url: &Url,
        etag: Option<&str>,
        max_bytes: usize,
    ) -> Result<ConditionalJsonBytes> {
        if self.simulate_offline {
            return Err(EngineError::Offline);
        }
        if let Some(blocked) = &self.simulate_blocked_host
            && url.host_str() == Some(blocked.as_str())
        {
            self.record_failure(host, true).await;
            return Err(EngineError::HostBlocked {
                host,
                evidence: "simulated host block".into(),
            });
        }
        if self.is_circuit_open(host).await {
            return Err(EngineError::HostBlocked {
                host,
                evidence: "circuit breaker open".into(),
            });
        }
        self.execute_api_request_with_retries(host, Method::GET, url, None, None, etag, max_bytes)
            .await
    }

    pub async fn post_json_bytes(
        &self,
        host: HostId,
        url: &Url,
        bearer_token: Option<&str>,
        body: &[u8],
    ) -> Result<Bytes> {
        if self.simulate_offline {
            return Err(EngineError::Offline);
        }
        if let Some(blocked) = &self.simulate_blocked_host
            && url.host_str() == Some(blocked.as_str())
        {
            self.record_failure(host, true).await;
            return Err(EngineError::HostBlocked {
                host,
                evidence: "simulated host block".into(),
            });
        }
        if self.is_circuit_open(host).await {
            return Err(EngineError::HostBlocked {
                host,
                evidence: "circuit breaker open".into(),
            });
        }
        self.execute_api_request_with_retries(
            host,
            Method::POST,
            url,
            bearer_token,
            Some(body.to_vec()),
            None,
            MAX_API_BYTES,
        )
        .await
        .map(|response| response.body)
    }

    async fn execute_api_with_retries(
        &self,
        host: HostId,
        url: &Url,
        bearer_token: Option<&str>,
    ) -> Result<Bytes> {
        self.execute_api_request_with_retries(
            host,
            Method::GET,
            url,
            bearer_token,
            None,
            None,
            MAX_API_BYTES,
        )
        .await
        .map(|response| response.body)
    }

    async fn execute_api_request_with_retries(
        &self,
        host: HostId,
        method: Method,
        url: &Url,
        bearer_token: Option<&str>,
        body: Option<Vec<u8>>,
        if_none_match: Option<&str>,
        max_bytes: usize,
    ) -> Result<ConditionalJsonBytes> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let _global = self
                .global_sem
                .acquire()
                .await
                .map_err(|_| EngineError::Network("semaphore closed".into()))?;
            let _api = self
                .api_sem
                .acquire()
                .await
                .map_err(|_| EngineError::Network("semaphore closed".into()))?;

            let mut req = self
                .api_client
                .request(method.clone(), url.clone())
                .header(ACCEPT, "application/json");
            if let Some(body) = &body {
                req = req
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.clone());
            }
            if let Some(etag) = if_none_match {
                req = req.header(IF_NONE_MATCH, etag);
            }
            if let Some(token) = bearer_token {
                if url.host_str() == Some("api.trakt.tv") {
                    req = req
                        .header("trakt-api-key", token)
                        .header("trakt-api-version", "2");
                } else {
                    req = req.header(AUTHORIZATION, format!("Bearer {token}"));
                }
            }

            let resp = match tokio::time::timeout(Duration::from_secs(8), req.send()).await {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    let err = classify_reqwest_error(host, &e);
                    if attempt < 3 && err.is_retryable() {
                        backoff_sleep(attempt).await;
                        continue;
                    }
                    self.record_failure(host, false).await;
                    return Err(err);
                }
                Err(_) => {
                    if attempt < 2 {
                        backoff_sleep(attempt).await;
                        continue;
                    }
                    self.record_failure(host, false).await;
                    return Err(EngineError::Network(format!(
                        "first-byte timeout on {host}"
                    )));
                }
            };

            let status = resp.status();
            if status == StatusCode::NOT_MODIFIED {
                self.record_success(host).await;
                return Ok(ConditionalJsonBytes {
                    body: Bytes::new(),
                    etag: resp
                        .headers()
                        .get(ETAG)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                    not_modified: true,
                });
            }
            if status.is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("unknown");
                self.record_failure(host, true).await;
                return Err(EngineError::HostBlocked {
                    host,
                    evidence: format!("unexpected redirect ({status}) to {loc}"),
                });
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                let wait_secs = resp
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(2u64.pow(attempt))
                    .min(15);
                if attempt <= 3 {
                    warn!(%host, wait_secs, "HTTP 429 rate limited; backing off");
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    continue;
                }
                return Err(EngineError::RateLimited {
                    retry_after_secs: Some(wait_secs),
                });
            }

            if status == StatusCode::UNAUTHORIZED {
                return Err(EngineError::InvalidApiKey {
                    provider: provider_name(host).into(),
                });
            }

            if status == StatusCode::FORBIDDEN
                || status == StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
            {
                let ct = resp
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if ct.contains("text/html") {
                    self.record_failure(host, true).await;
                    return Err(EngineError::HostBlocked {
                        host,
                        evidence: format!("HTTP {status} with text/html block page"),
                    });
                }
                return Err(EngineError::InvalidApiKey {
                    provider: provider_name(host).into(),
                });
            }

            if status == StatusCode::NOT_FOUND {
                return Err(EngineError::NotFound(url.path().to_string()));
            }

            if status.is_server_error() {
                if attempt < 3 {
                    backoff_sleep(attempt).await;
                    continue;
                }
                self.record_failure(host, false).await;
                return Err(EngineError::ProviderDown {
                    provider: provider_name(host).into(),
                    status: status.as_u16(),
                });
            }

            if let Some(ct) = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                && ct.contains("text/html")
            {
                self.record_failure(host, true).await;
                return Err(EngineError::HostBlocked {
                    host,
                    evidence: "received text/html instead of JSON".into(),
                });
            }

            if let Some(len) = resp.content_length()
                && len as usize > max_bytes
            {
                return Err(EngineError::Network(format!(
                    "API response exceeds {max_bytes} byte limit"
                )));
            }

            let response_etag = resp
                .headers()
                .get(ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let body = resp
                .bytes()
                .await
                .map_err(|e| EngineError::Network(format!("read body: {e}")))?;
            if body.len() > max_bytes {
                return Err(EngineError::Network(format!(
                    "API response exceeds {max_bytes} byte limit"
                )));
            }
            self.record_success(host).await;
            debug!(%host, path = url.path(), bytes = body.len(), "API request ok");
            return Ok(ConditionalJsonBytes {
                body,
                etag: response_etag,
                not_modified: false,
            });
        }
    }

    pub async fn get_image_bytes(&self, url: &Url) -> Result<Bytes> {
        if self.simulate_offline {
            return Err(EngineError::Offline);
        }
        let _global = self
            .global_sem
            .acquire()
            .await
            .map_err(|_| EngineError::Network("semaphore closed".into()))?;
        let _img = self
            .image_sem
            .acquire()
            .await
            .map_err(|_| EngineError::Network("semaphore closed".into()))?;

        let resp = self
            .image_client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| classify_reqwest_error(HostId::TmdbImages, &e))?;

        if !resp.status().is_success() {
            return Err(EngineError::Image(format!(
                "HTTP {} for image",
                resp.status()
            )));
        }
        if let Some(len) = resp.content_length()
            && len as usize > MAX_IMAGE_BYTES
        {
            return Err(EngineError::Image("image exceeds 16 MiB cap".into()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| EngineError::Image(format!("read image bytes: {e}")))?;
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(EngineError::Image("image exceeds 16 MiB cap".into()));
        }
        self.record_success(HostId::TmdbImages).await;
        Ok(bytes)
    }
}

fn classify_reqwest_error(host: HostId, err: &reqwest::Error) -> EngineError {
    let msg = err.to_string();
    if err.is_timeout() {
        EngineError::Network(format!("timeout connecting to {host}"))
    } else if msg.contains("dns") || msg.contains("resolve") {
        EngineError::DnsFailure { host, detail: msg }
    } else if msg.contains("tls") || msg.contains("certificate") || msg.contains("handshake") {
        EngineError::TlsFailure { host, detail: msg }
    } else {
        EngineError::Network(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::api_redirect_allowed;
    use url::Url;

    #[test]
    fn api_redirects_must_remain_on_the_same_https_origin() {
        let source = Url::parse("https://api.tvmaze.com/lookup/shows?imdb=tt123").unwrap();
        let same_origin = Url::parse("https://api.tvmaze.com/shows/96169").unwrap();
        let other_host = Url::parse("https://evil.example/shows/96169").unwrap();
        let insecure = Url::parse("http://api.tvmaze.com/shows/96169").unwrap();

        assert!(api_redirect_allowed(&source, &same_origin));
        assert!(!api_redirect_allowed(&source, &other_host));
        assert!(!api_redirect_allowed(&source, &insecure));
    }
}

async fn backoff_sleep(attempt: u32) {
    let base_ms = 200u64
        .saturating_mul(2u64.pow(attempt.saturating_sub(1)))
        .min(5000);
    let jitter: u64 = rand::random_range(0..=base_ms / 2);
    tokio::time::sleep(Duration::from_millis(base_ms + jitter)).await;
}
