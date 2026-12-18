//! Media playback engine abstraction and controller for Cozi.

use async_trait::async_trait;
use cozi_core::{MediaItem, PlaybackState, PlaybackStatus, Result};

/// Trait implemented by concrete pure-Rust or native media backends.
#[async_trait]
pub trait PlayerBackend: Send + Sync {
    async fn load(&mut self, item: &MediaItem) -> Result<()>;
    async fn play(&mut self) -> Result<()>;
    async fn pause(&mut self) -> Result<()>;
    async fn seek(&mut self, position_secs: f64) -> Result<()>;
    async fn set_volume(&mut self, volume: f32) -> Result<()>;
    fn state(&self) -> &PlaybackState;
}

/// Headless/in-memory player backend useful for UI wiring and testing.
#[derive(Debug, Default)]
pub struct StubPlayerBackend {
    state: PlaybackState,
}

impl StubPlayerBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl PlayerBackend for StubPlayerBackend {
    async fn load(&mut self, item: &MediaItem) -> Result<()> {
        self.state.media_id = Some(item.id);
        self.state.position_secs = 0.0;
        self.state.duration_secs = item.duration_secs.map(|d| d as f64);
        self.state.status = PlaybackStatus::Paused;
        Ok(())
    }

    async fn play(&mut self) -> Result<()> {
        self.state.status = PlaybackStatus::Playing;
        Ok(())
    }

    async fn pause(&mut self) -> Result<()> {
        self.state.status = PlaybackStatus::Paused;
        Ok(())
    }

    async fn seek(&mut self, position_secs: f64) -> Result<()> {
        self.state.position_secs = position_secs.max(0.0);
        Ok(())
    }

    async fn set_volume(&mut self, volume: f32) -> Result<()> {
        self.state.volume = volume.clamp(0.0, 1.0);
        Ok(())
    }

    fn state(&self) -> &PlaybackState {
        &self.state
    }
}
