use crate::media::MediaId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackStatus {
    Idle,
    Buffering,
    Playing,
    Paused,
    Ended,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackInfo {
    pub id: String,
    pub language: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackState {
    pub media_id: Option<MediaId>,
    pub status: PlaybackStatus,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    pub volume: f32,
    pub muted: bool,
    pub audio_tracks: Vec<TrackInfo>,
    pub subtitle_tracks: Vec<TrackInfo>,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            media_id: None,
            status: PlaybackStatus::Idle,
            position_secs: 0.0,
            duration_secs: None,
            volume: 1.0,
            muted: false,
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
        }
    }
}
