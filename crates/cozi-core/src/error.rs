use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::command::HostId;

/// Actionable error taxonomy crossing the engine boundary.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
pub enum EngineError {
    #[error("offline: no network connectivity")]
    Offline,

    #[error("host blocked ({host}): {evidence}")]
    HostBlocked { host: HostId, evidence: String },

    #[error("DNS failure for {host}: {detail}")]
    DnsFailure { host: HostId, detail: String },

    #[error("TLS failure for {host}: {detail}")]
    TlsFailure { host: HostId, detail: String },

    #[error("invalid or missing API key for {provider}")]
    InvalidApiKey { provider: String },

    #[error("rate limited (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },

    #[error("provider {provider} returned HTTP {status}")]
    ProviderDown { provider: String, status: u16 },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("parse failure from {provider} ({endpoint}): {detail}")]
    ParseFailure {
        provider: String,
        endpoint: String,
        detail: String,
    },

    #[error("network error: {0}")]
    Network(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("image error: {0}")]
    Image(String),

    #[error("playback error: {0}")]
    Playback(String),

    #[error("invalid configuration: {0}")]
    Config(String),
}

impl EngineError {
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::ProviderDown {
                    status: 500..=599,
                    ..
                }
                | Self::Network(_)
        )
    }

    pub fn user_action(&self) -> &'static str {
        match self {
            Self::Offline => "Check your internet connection; cached items remain browsable.",
            Self::HostBlocked { .. } => {
                "Your ISP may be blocking this host. Try enabling a proxy/VPN or switching hosts in Diagnostics."
            }
            Self::DnsFailure { .. } => {
                "DNS lookup failed. Try enabling Secure DNS (DoH) or check your network."
            }
            Self::TlsFailure { .. } => "TLS handshake failed. Check system clock or network proxy.",
            Self::InvalidApiKey { .. } => {
                "Add or update your TMDB API Read Access Token in Settings."
            }
            Self::RateLimited { .. } => "Too many requests; waiting for cooldown.",
            Self::ProviderDown { .. } => "Upstream service is temporarily unavailable.",
            Self::NotFound(_) => "Requested item was not found.",
            Self::ParseFailure { .. } => "Unexpected response format from provider.",
            Self::Network(_) => "Network request failed.",
            Self::Storage(_) => "Local cache storage error.",
            Self::Image(_) => "Failed to load or decode image.",
            Self::Playback(_) => "Playback error.",
            Self::Config(_) => "Check application configuration.",
        }
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;
