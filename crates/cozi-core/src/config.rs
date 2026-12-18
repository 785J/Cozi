use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    System,
    Direct,
    Http,
    Socks5,
    Socks5h,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            kind: ProxyKind::System,
            host: None,
            port: None,
            username: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineConfig {
    pub data_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub worker_threads: usize,
    pub image_disk_cap_bytes: u64,
    pub bitmap_ram_cap_bytes: u64,
    pub language: String,
    pub region: String,
    pub proxy: ProxyConfig,
    pub simulate_offline: bool,
    pub simulate_blocked_host: Option<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            data_dir: None,
            cache_dir: None,
            worker_threads: 4,
            image_disk_cap_bytes: 2 * 1024 * 1024 * 1024, // 2 GiB
            bitmap_ram_cap_bytes: 32 * 1024 * 1024,       // 32 MiB
            language: "en-IN".to_string(),
            region: "IN".to_string(),
            proxy: ProxyConfig::default(),
            simulate_offline: false,
            simulate_blocked_host: None,
        }
    }
}
