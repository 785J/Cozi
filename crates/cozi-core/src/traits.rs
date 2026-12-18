use async_trait::async_trait;

use crate::error::Result;
use crate::media::{CatalogSection, MediaId, MediaItem};

/// Abstraction for fetching OTT catalogs and stream metadata.
#[async_trait]
pub trait CatalogProvider: Send + Sync {
    async fn fetch_home_sections(&self) -> Result<Vec<CatalogSection>>;
    async fn search(&self, query: &str) -> Result<Vec<MediaItem>>;
    async fn get_item(&self, id: MediaId) -> Result<MediaItem>;
}

/// Abstraction for local persistence (watch progress, favorites, settings).
#[async_trait]
pub trait StorageBackend: Send + Sync {
    async fn save_watch_progress(&self, id: MediaId, position_secs: f64) -> Result<()>;
    async fn load_watch_progress(&self, id: MediaId) -> Result<Option<f64>>;
    async fn toggle_favorite(&self, id: MediaId) -> Result<bool>;
    async fn list_favorites(&self) -> Result<Vec<MediaId>>;
}
