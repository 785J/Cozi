use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

/// Internal canonical title identifier (SQLite row ID).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TitleId(pub i64);

/// Legacy/UI UUID identifier kept for compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MediaId(pub Uuid);

impl MediaId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for MediaId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Tmdb,
    Tvdb,
    Tvmaze,
    AniList,
    Kitsu,
    Imdb,
    Trakt,
    Simkl,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Tvdb => "tvdb",
            Self::Tvmaze => "tvmaze",
            Self::AniList => "anilist",
            Self::Kitsu => "kitsu",
            Self::Imdb => "imdb",
            Self::Trakt => "trakt",
            Self::Simkl => "simkl",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProviderRef {
    pub provider: ProviderId,
    pub external_id: String,
    pub kind: MediaKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Movie,
    Series,
    Episode,
    LiveChannel,
    Person,
}

impl MediaKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series | Self::Episode | Self::LiveChannel => "tv",
            Self::Person => "person",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ShelfKey(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleSummary {
    pub id: TitleId,
    pub kind: MediaKind,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub release_date: Option<String>,
    pub overview: String,
    pub vote_average: Option<f32>,
    pub popularity: Option<f32>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub primary_provider: ProviderId,
    pub provider_ids: HashMap<ProviderId, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shelf {
    pub key: ShelfKey,
    pub title: String,
    pub items: Vec<TitleSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonCredit {
    pub name: String,
    pub role: String,
    pub character: Option<String>,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeSummary {
    pub season: u32,
    pub episode: u32,
    pub name: String,
    pub air_date: Option<String>,
    pub runtime_min: Option<u32>,
    pub still_path: Option<String>,
    pub overview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleDetails {
    pub summary: TitleSummary,
    pub runtime_min: Option<u32>,
    pub genres: Vec<String>,
    pub tagline: Option<String>,
    pub status: Option<String>,
    pub credits: Vec<PersonCredit>,
    pub seasons_count: Option<u32>,
    pub episodes: Vec<EpisodeSummary>,
    pub logo_path: Option<String>,
    #[serde(default)]
    pub external_ratings: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSource {
    pub url: Url,
    pub format: StreamFormat,
    pub quality_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamFormat {
    Hls,
    Dash,
    Progressive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: MediaId,
    pub title: String,
    pub synopsis: String,
    pub kind: MediaKind,
    pub release_year: Option<u16>,
    pub duration_secs: Option<u64>,
    pub genres: Vec<String>,
    pub poster_url: Option<Url>,
    pub backdrop_url: Option<Url>,
    pub sources: Vec<StreamSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogSection {
    pub id: String,
    pub title: String,
    pub items: Vec<MediaItem>,
}
