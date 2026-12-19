//! Pure domain types, commands, events, and error taxonomy for Cozi.
//! Zero async runtime, HTTP, or database dependencies.

pub mod command;
pub mod config;
pub mod error;
pub mod media;
pub mod playback;

pub use command::{
    Bitmap, BitmapFormat, Command, DiagnosticsReport, Event, Freshness, HostHealth, HostId,
    ImageKey, ImageKind, LocalOrNetwork, RequestId,
};
pub use config::{EngineConfig, ProxyConfig, ProxyKind};
pub use error::{EngineError, Result};
pub use media::{
    AnimeEpisodeMapping, AnimeIdMapping, AnimeMediaType, AnimeMetadata, AnimeOverride,
    CatalogSection, EpisodeSummary, ExternalRating, Genre, MediaId, MediaItem, MediaKind,
    OnboardingContentType, OnboardingMediaId, OnboardingPerson, OnboardingPrefetchStep,
    OnboardingProfile, OnboardingTitle, PersonCredit, ProviderId, ProviderRef, Shelf, ShelfKey,
    StreamFormat, StreamSource, TitleDetails, TitleId, TitleSummary, VideoLink, WatchProvider,
    WatchProviderSummary,
};
pub use playback::{PlaybackState, PlaybackStatus, TrackInfo};
