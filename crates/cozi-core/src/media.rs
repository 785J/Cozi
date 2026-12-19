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
    #[serde(rename = "ani.zip")]
    AniZip,
    Kitsu,
    Imdb,
    Omdb,
    Mdblist,
    Fanart,
    Trakt,
    Simkl,
    Wikidata,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Tvdb => "tvdb",
            Self::Tvmaze => "tvmaze",
            Self::AniList => "anilist",
            Self::AniZip => "ani.zip",
            Self::Kitsu => "kitsu",
            Self::Imdb => "imdb",
            Self::Omdb => "omdb",
            Self::Mdblist => "mdblist",
            Self::Fanart => "fanart",
            Self::Trakt => "trakt",
            Self::Simkl => "simkl",
            Self::Wikidata => "wikidata",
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Genre {
    pub id: u32,
    pub name: String,
}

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

#[derive(Debug, Clone, Serialize)]
pub struct ExternalRating {
    pub provider: Option<ProviderId>,
    pub name: String,
    pub value: String,
}

impl<'de> Deserialize<'de> for ExternalRating {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RatingFormat {
            Legacy((String, String)),
            Current {
                provider: Option<ProviderId>,
                name: String,
                value: String,
            },
        }

        match RatingFormat::deserialize(deserializer)? {
            RatingFormat::Legacy((name, value)) => Ok(Self {
                provider: None,
                name,
                value,
            }),
            RatingFormat::Current {
                provider,
                name,
                value,
            } => Ok(Self {
                provider,
                name,
                value,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoLink {
    pub provider: ProviderId,
    pub name: String,
    pub site: String,
    pub key: String,
    pub video_type: String,
    pub official: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProviderSummary {
    pub id: u32,
    pub name: String,
    pub logo_path: Option<String>,
    pub display_priority: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingContentType {
    Movies,
    TvShows,
    Anime,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OnboardingMediaId {
    pub id: i64,
    pub media_type: MediaKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingProfile {
    pub country: String,
    pub languages: Vec<String>,
    pub content_types: Vec<OnboardingContentType>,
    pub favorite_genres: Vec<String>,
    pub favorite_person_ids: Vec<i64>,
    pub seed_media_ids: Vec<OnboardingMediaId>,
    pub completed: bool,
}

impl Default for OnboardingProfile {
    fn default() -> Self {
        Self {
            country: "US".into(),
            languages: vec!["en".into()],
            content_types: vec![
                OnboardingContentType::Movies,
                OnboardingContentType::TvShows,
            ],
            favorite_genres: Vec::new(),
            favorite_person_ids: Vec::new(),
            seed_media_ids: Vec::new(),
            completed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingPerson {
    pub id: i64,
    pub name: String,
    pub department: String,
    #[serde(default)]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingTitle {
    pub id: i64,
    pub media_type: MediaKind,
    pub title: String,
    pub year: Option<u16>,
    pub original_language: Option<String>,
    pub genre_ids: Vec<u32>,
    pub poster_path: Option<String>,
    pub vote_average: Option<f32>,
    pub outside_preferences: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnboardingPrefetchStep {
    People,
    Titles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchProvider {
    pub provider: ProviderId,
    pub region: String,
    pub name: String,
    pub logo_path: Option<String>,
    pub link: Option<String>,
    pub access_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimeMediaType {
    Movie,
    Series,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimeIdMapping {
    pub anilist_id: u64,
    pub mal_id: Option<u64>,
    pub anidb_id: Option<u64>,
    pub kitsu_id: Option<u64>,
    pub tvdb_id: Option<u64>,
    pub tmdb_id: Option<u64>,
    pub media_type: Option<AnimeMediaType>,
    pub tmdb_season: Option<u32>,
    pub episode_offset: Option<i32>,
    pub source: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimeEpisodeMapping {
    pub anilist_id: u64,
    pub anilist_episode: u32,
    pub tmdb_id: u64,
    pub tmdb_season: u32,
    pub tmdb_episode: u32,
    pub absolute_episode: Option<u32>,
    pub title: Option<String>,
    pub still_path: Option<String>,
    pub air_date: Option<String>,
    pub runtime_min: Option<u32>,
    pub overview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimeOverride {
    pub anilist_id: u64,
    pub tmdb_id: u64,
    pub media_type: AnimeMediaType,
    pub tmdb_season: Option<u32>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimeMetadata {
    pub provider: ProviderId,
    pub external_id: String,
    pub title: String,
    pub synopsis: Option<String>,
    pub genres: Vec<String>,
    pub score: Option<f32>,
    pub year: Option<u16>,
    pub episode_count: Option<u32>,
    pub status: Option<String>,
    pub url: Option<String>,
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
    pub logo_provider: Option<ProviderId>,
    #[serde(default)]
    pub external_ratings: Vec<ExternalRating>,
    #[serde(default)]
    pub videos: Vec<VideoLink>,
    #[serde(default)]
    pub recommendations: Vec<TitleSummary>,
    #[serde(default)]
    pub watch_providers: Vec<WatchProvider>,
    #[serde(default)]
    pub anime_metadata: Option<AnimeMetadata>,
    #[serde(default)]
    pub anime_episode_mappings: Vec<AnimeEpisodeMapping>,
    #[serde(default)]
    pub next_episode: Option<EpisodeSummary>,
    #[serde(default)]
    pub next_air_date: Option<String>,
    #[serde(default)]
    pub field_sources: HashMap<String, ProviderId>,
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

#[cfg(test)]
mod tests {
    use super::{ExternalRating, ProviderId};

    #[test]
    fn external_ratings_read_legacy_cache_and_keep_new_provenance() {
        let legacy: ExternalRating = serde_json::from_str(r#"["IMDb","7.2"]"#).unwrap();
        assert_eq!(legacy.provider, None);
        assert_eq!(legacy.name, "IMDb");

        let sourced: ExternalRating =
            serde_json::from_str(r#"{"provider":"mdblist","name":"IMDb","value":"7.5"}"#).unwrap();
        assert_eq!(sourced.provider, Some(ProviderId::Mdblist));
    }
}
