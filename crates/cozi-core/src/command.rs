use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::error::EngineError;
use crate::media::{
    Genre, MediaKind, OnboardingPerson, OnboardingPrefetchStep, OnboardingProfile, OnboardingTitle,
    ProviderId, Shelf, TitleDetails, TitleId, TitleSummary, WatchProviderSummary,
};

/// Monotonic request ID for UI supersession (prevents stale results overwriting newer ones).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HostId {
    TmdbApiPrimary,
    TmdbApiFallback,
    TmdbImages,
    Custom(u16),
}

impl std::fmt::Display for HostId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TmdbApiPrimary => write!(f, "api.tmdb.org"),
            Self::TmdbApiFallback => write!(f, "api.themoviedb.org"),
            Self::TmdbImages => write!(f, "image.tmdb.org"),
            Self::Custom(id) => write!(f, "custom-{id}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostHealth {
    Unknown,
    Healthy,
    Degraded,
    Blocked,
    CircuitOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Freshness {
    Cached { age_secs: u64 },
    Fresh,
    StaleOffline { age_secs: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalOrNetwork {
    LocalFts,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImageKind {
    Poster,
    Backdrop,
    Logo,
    ProviderLogo,
    Profile,
    Still,
}

/// Content-addressed image request key including physical pixel bucket.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageKey {
    pub provider: ProviderId,
    pub path: String,
    pub kind: ImageKind,
    pub size_bucket: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitmapFormat {
    Rgba8,
    Bgra8,
}

#[derive(Debug, Clone)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub format: BitmapFormat,
    pub premultiplied: bool,
    pub bytes: Arc<[u8]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    pub sqlite_version: String,
    pub fts5_available: bool,
    pub tmdb_key_configured: bool,
    pub configured_providers: Vec<String>,
    pub configured_secrets: Vec<String>,
    pub active_tmdb_host: HostId,
    pub host_health: Vec<(HostId, HostHealth)>,
    pub cached_titles: u64,
    pub cached_images: u64,
    pub image_cache_bytes: u64,
}

/// Commands sent from UI or CLI into the backend engine.
#[derive(Debug, Clone)]
pub enum Command {
    LoadHome {
        request_id: RequestId,
    },
    LoadOnboardingProfile {
        request_id: RequestId,
    },
    SaveOnboardingProfile {
        request_id: RequestId,
        profile: OnboardingProfile,
    },
    FinishOnboarding {
        request_id: RequestId,
        profile: OnboardingProfile,
        seeds: Vec<OnboardingTitle>,
    },
    PrefetchOnboarding {
        request_id: RequestId,
        profile: OnboardingProfile,
        step: OnboardingPrefetchStep,
    },
    SearchOnboardingPeople {
        request_id: RequestId,
        query: String,
        language: String,
        country: String,
    },
    LoadWatchProviders {
        request_id: RequestId,
    },
    LoadProviderCatalog {
        request_id: RequestId,
        provider_id: u32,
        provider_name: String,
    },
    Discover {
        request_id: RequestId,
        kind: MediaKind,
        genre_id: u32,
    },
    LoadGenres {
        request_id: RequestId,
        kind: MediaKind,
    },
    LoadAnimeGenres {
        request_id: RequestId,
    },
    LoadAnimeCatalog {
        request_id: RequestId,
        genre: Option<String>,
    },
    LoadDetails {
        request_id: RequestId,
        title_id: TitleId,
        include_external_ratings: bool,
    },
    Search {
        request_id: RequestId,
        query: String,
    },
    LoadRecentSearches {
        request_id: RequestId,
    },
    RecordRecentSearch {
        request_id: RequestId,
        query: String,
    },
    ClearRecentSearches {
        request_id: RequestId,
    },
    SetViewport {
        visible: Vec<ImageKey>,
        near: Vec<ImageKey>,
    },
    RequestImage {
        key: ImageKey,
        priority: u8,
    },
    SetTmdbApiKey {
        request_id: RequestId,
        key: String,
    },
    SetServiceSecret {
        request_id: RequestId,
        env_name: String,
        value: String,
    },
    ClearCache {
        request_id: RequestId,
    },
    DeleteUserData {
        request_id: RequestId,
    },
    Diagnostics {
        request_id: RequestId,
    },
    Shutdown,
}

/// Events emitted from the backend engine to UI or CLI.
#[derive(Debug, Clone)]
pub enum Event {
    Discovered {
        request_id: RequestId,
        shelf: Arc<Shelf>,
    },
    GenresLoaded {
        request_id: RequestId,
        kind: MediaKind,
        genres: Arc<[Genre]>,
    },
    AnimeGenresLoaded {
        request_id: RequestId,
        genres: Arc<[String]>,
    },
    AnimeCatalogLoaded {
        request_id: RequestId,
        genre: Option<String>,
        shelves: Arc<[Shelf]>,
        freshness: Freshness,
    },
    WatchProvidersLoaded {
        request_id: RequestId,
        providers: Arc<[WatchProviderSummary]>,
    },
    ProviderCatalogLoaded {
        request_id: RequestId,
        provider_id: u32,
        shelves: Arc<[Shelf]>,
        freshness: Freshness,
    },
    OnboardingProfileLoaded {
        request_id: RequestId,
        profile: Option<OnboardingProfile>,
    },
    OnboardingProfileSaved {
        request_id: RequestId,
        completed: bool,
    },
    TmdbApiKeySaved {
        request_id: RequestId,
    },
    ServiceSecretSaved {
        request_id: RequestId,
        env_name: String,
    },
    CacheCleared {
        request_id: RequestId,
    },
    UserDataDeleted {
        request_id: RequestId,
    },
    OnboardingPeopleLoaded {
        request_id: RequestId,
        people: Arc<[OnboardingPerson]>,
    },
    OnboardingTitlesLoaded {
        request_id: RequestId,
        titles: Arc<[OnboardingTitle]>,
    },
    OnboardingPeopleSearchResults {
        request_id: RequestId,
        people: Arc<[OnboardingPerson]>,
    },
    Home {
        request_id: RequestId,
        shelves: Arc<[Shelf]>,
        freshness: Freshness,
    },
    Details {
        request_id: RequestId,
        details: Arc<TitleDetails>,
        freshness: Freshness,
    },
    SearchResults {
        request_id: RequestId,
        hits: Arc<[TitleSummary]>,
        source: LocalOrNetwork,
    },
    RecentSearchesLoaded {
        request_id: RequestId,
        searches: Arc<[String]>,
    },
    RecentSearchesChanged {
        request_id: RequestId,
        searches: Arc<[String]>,
    },
    ImageReady {
        key: ImageKey,
        bitmap: Arc<Bitmap>,
    },
    ImageFailed {
        key: ImageKey,
        error: EngineError,
    },
    HostHealthChanged {
        host: HostId,
        health: HostHealth,
    },
    Diagnostics {
        request_id: RequestId,
        report: DiagnosticsReport,
    },
    Error {
        request_id: RequestId,
        error: EngineError,
    },
}
