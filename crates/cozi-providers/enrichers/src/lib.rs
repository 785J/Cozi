//! Thin metadata and ratings clients for OMDb, MDBList, Fanart.tv, and TheTVDB.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cozi_core::{
    AnimeEpisodeMapping, AnimeIdMapping, AnimeMediaType, AnimeMetadata, EngineError,
    EpisodeSummary, HostId, MediaKind, ProviderId, Result, Shelf, ShelfKey, TitleId, TitleSummary,
};
use cozi_network::{ConditionalJsonBytes, NetClient};
use serde::Deserialize;
use tokio::sync::Mutex;
use url::Url;

#[derive(Debug, Clone, Default)]
pub struct EnrichedRatings {
    pub imdb_rating: Option<String>,
    pub rotten_tomatoes: Option<String>,
    pub metacritic: Option<String>,
    pub fanart_logo_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TvmazeSchedule {
    pub tvmaze_id: Option<String>,
    pub tvdb_id: Option<String>,
    pub next_episode: Option<EpisodeSummary>,
}

#[derive(Debug, Clone, Default)]
pub struct FribbDataset {
    pub mappings: Vec<AnimeIdMapping>,
    pub etag: Option<String>,
    pub not_modified: bool,
}

pub struct EnricherClient {
    net: Arc<NetClient>,
}

pub struct TvdbClient {
    net: Arc<NetClient>,
    token: Mutex<Option<(String, Instant)>>,
}

impl TvdbClient {
    pub fn new(net: Arc<NetClient>) -> Self {
        Self {
            net,
            token: Mutex::new(None),
        }
    }

    async fn get_token(&self, api_key: &str, pin: Option<&str>) -> Result<String> {
        let mut cached = self.token.lock().await;
        if let Some((token, created_at)) = cached.as_ref()
            && created_at.elapsed() < Duration::from_secs(20 * 60 * 60)
        {
            return Ok(token.clone());
        }

        let url = Url::parse("https://api4.thetvdb.com/v4/login")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let mut payload = serde_json::json!({ "apikey": api_key });
        if let Some(pin) = pin {
            payload["pin"] = serde_json::Value::String(pin.to_string());
        }
        let bytes = self
            .net
            .post_json_bytes(
                HostId::Custom(6),
                &url,
                None,
                payload.to_string().as_bytes(),
            )
            .await?;
        let response: TvdbLoginDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "tvdb".into(),
                endpoint: "/v4/login".into(),
                detail: e.to_string(),
            })?;
        if response.data.token.is_empty() {
            return Err(EngineError::InvalidApiKey {
                provider: "tvdb".into(),
            });
        }
        *cached = Some((response.data.token.clone(), Instant::now()));
        Ok(response.data.token)
    }

    pub async fn fetch_episodes(
        &self,
        series_id: &str,
        api_key: &str,
        pin: Option<&str>,
    ) -> Result<Vec<EpisodeSummary>> {
        let token = self.get_token(api_key, pin).await?;
        let mut episodes = Vec::new();
        for page in 0..10 {
            let url = Url::parse(&format!(
                "https://api4.thetvdb.com/v4/series/{series_id}/episodes/default?page={page}"
            ))
            .map_err(|e| EngineError::Config(e.to_string()))?;
            let bytes = self
                .net
                .get_json_bytes(HostId::Custom(6), &url, Some(&token))
                .await?;
            let response: TvdbEpisodesDto =
                serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                    provider: "tvdb".into(),
                    endpoint: "/v4/series/{id}/episodes/default".into(),
                    detail: e.to_string(),
                })?;
            if response.data.episodes.is_empty() {
                break;
            }
            episodes.extend(
                response
                    .data
                    .episodes
                    .into_iter()
                    .map(|episode| EpisodeSummary {
                        season: episode.season_number.unwrap_or_default(),
                        episode: episode.number.unwrap_or_default(),
                        name: episode.name.unwrap_or_default(),
                        air_date: episode.aired.filter(|date| !date.is_empty()),
                        runtime_min: episode.runtime,
                        still_path: None,
                        overview: episode.overview.unwrap_or_default(),
                    }),
            );
            if response.links.next.is_none() {
                break;
            }
        }
        Ok(episodes)
    }
}

pub fn anilist_catalog_shelf_keys(genre: Option<&str>) -> Vec<ShelfKey> {
    let categories = ["trending", "popular", "top-rated", "airing"];
    let Some(genre) = genre else {
        return categories
            .into_iter()
            .map(|category| ShelfKey(format!("anilist:{category}")))
            .collect();
    };

    let slug = genre.to_ascii_lowercase().replace(' ', "-");
    categories
        .into_iter()
        .map(|category| {
            let key = if category == "popular" {
                format!("anilist:genre:{slug}")
            } else {
                format!("anilist:genre:{slug}:{category}")
            };
            ShelfKey(key)
        })
        .collect()
}

fn anilist_catalog_shelf(key: ShelfKey, title: String, media: Vec<AniListBrowseMediaDto>) -> Shelf {
    let items = media
        .into_iter()
        .filter_map(|media| {
            if media.id == 0 {
                return None;
            }
            let title = media
                .title
                .english
                .or(media.title.romaji)
                .or(media.title.native)?;
            let year = media.season_year;
            let poster_path = media
                .cover_image
                .extra_large
                .or(media.cover_image.large)
                .filter(|url| !url.is_empty());
            let mut provider_ids = HashMap::new();
            provider_ids.insert(ProviderId::AniList, media.id.to_string());
            Some(TitleSummary {
                id: TitleId(0),
                kind: MediaKind::Series,
                title,
                original_title: None,
                year,
                release_date: year.map(|year| format!("{year:04}")),
                overview: media.description.unwrap_or_default(),
                vote_average: media.average_score.map(|score| f32::from(score) / 10.0),
                popularity: media.popularity,
                poster_path,
                backdrop_path: media.banner_image.filter(|url| !url.is_empty()),
                primary_provider: ProviderId::AniList,
                provider_ids,
            })
        })
        .collect();
    Shelf { key, title, items }
}

impl EnricherClient {
    pub fn new(net: Arc<NetClient>) -> Self {
        Self { net }
    }

    pub async fn fetch_fribb_dataset(&self, etag: Option<&str>) -> Result<FribbDataset> {
        const SOURCE: &str =
            "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json";
        const MAX_DATASET_BYTES: usize = 16 * 1024 * 1024;
        let url = Url::parse(SOURCE).map_err(|e| EngineError::Config(e.to_string()))?;
        let response: ConditionalJsonBytes = self
            .net
            .get_json_bytes_with_etag(HostId::Custom(9), &url, etag, MAX_DATASET_BYTES)
            .await?;
        if response.not_modified {
            return Ok(FribbDataset {
                mappings: Vec::new(),
                etag: response.etag.or_else(|| etag.map(str::to_owned)),
                not_modified: true,
            });
        }
        let entries: Vec<FribbEntryDto> =
            serde_json::from_slice(&response.body).map_err(|e| EngineError::ParseFailure {
                provider: "fribb".into(),
                endpoint: "/anime-list-full.json".into(),
                detail: e.to_string(),
            })?;
        let mappings = entries
            .into_iter()
            .flat_map(FribbEntryDto::into_mappings)
            .collect();
        Ok(FribbDataset {
            mappings,
            etag: response.etag,
            not_modified: false,
        })
    }

    pub async fn fetch_tvmaze_schedule(&self, imdb_id: &str) -> Result<TvmazeSchedule> {
        let mut lookup_url = Url::parse("https://api.tvmaze.com/lookup/shows")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        lookup_url.query_pairs_mut().append_pair("imdb", imdb_id);
        let lookup_bytes = match self
            .net
            .get_json_bytes(HostId::Custom(5), &lookup_url, None)
            .await
        {
            Ok(bytes) => bytes,
            Err(EngineError::NotFound(_)) => return Ok(TvmazeSchedule::default()),
            Err(error) => return Err(error),
        };
        let show: TvmazeShowDto =
            serde_json::from_slice(&lookup_bytes).map_err(|e| EngineError::ParseFailure {
                provider: "tvmaze".into(),
                endpoint: "/lookup/shows".into(),
                detail: e.to_string(),
            })?;

        let next_episode = show.nextepisode.map(|episode| EpisodeSummary {
            season: episode.season,
            episode: episode.number,
            name: episode.name,
            air_date: episode.airdate.filter(|date| !date.is_empty()),
            runtime_min: episode
                .runtime
                .filter(|runtime| *runtime > 0)
                .map(|v| v as u32),
            still_path: None,
            overview: episode.summary.unwrap_or_default(),
        });

        Ok(TvmazeSchedule {
            tvmaze_id: Some(show.id.to_string()),
            tvdb_id: show.externals.thetvdb.map(|id| id.to_string()),
            next_episode,
        })
    }

    pub async fn fetch_anilist_genres(&self) -> Result<Vec<String>> {
        let url = Url::parse("https://graphql.anilist.co")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let payload = serde_json::json!({
            "query": "query { GenreCollection }",
        });
        let bytes = self
            .net
            .post_json_bytes(
                HostId::Custom(7),
                &url,
                None,
                payload.to_string().as_bytes(),
            )
            .await?;
        let response: AniListBrowseResponseDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "anilist".into(),
                endpoint: "/graphql (GenreCollection)".into(),
                detail: e.to_string(),
            })?;
        let mut genres = response.data.genre_collection;
        genres.sort_by_key(|genre| genre.to_ascii_lowercase());
        genres.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        Ok(genres)
    }

    pub async fn fetch_anilist_catalog(&self, genre: Option<&str>) -> Result<Vec<Shelf>> {
        const MEDIA_FIELDS: &str = "id title { english romaji native } description(asHtml: false) averageScore popularity seasonYear episodes status siteUrl coverImage { extraLarge large } bannerImage";
        let url = Url::parse("https://graphql.anilist.co")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let query = if genre.is_some() {
            r#"query ($genre: String) {
                trending: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: TRENDING_DESC, isAdult: false, genre_in: [$genre]) { MEDIA_FIELDS }
                }
                popular: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: POPULARITY_DESC, isAdult: false, genre_in: [$genre]) { MEDIA_FIELDS }
                }
                topRated: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: SCORE_DESC, isAdult: false, genre_in: [$genre]) { MEDIA_FIELDS }
                }
                airing: Page(page: 1, perPage: 24) {
                    media(type: ANIME, status: RELEASING, sort: POPULARITY_DESC, isAdult: false, genre_in: [$genre]) { MEDIA_FIELDS }
                }
            }"#
            .replace("MEDIA_FIELDS", MEDIA_FIELDS)
        } else {
            r#"query {
                trending: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: TRENDING_DESC, isAdult: false) { MEDIA_FIELDS }
                }
                popular: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: POPULARITY_DESC, isAdult: false) { MEDIA_FIELDS }
                }
                topRated: Page(page: 1, perPage: 24) {
                    media(type: ANIME, sort: SCORE_DESC, isAdult: false) { MEDIA_FIELDS }
                }
                airing: Page(page: 1, perPage: 24) {
                    media(type: ANIME, status: RELEASING, sort: POPULARITY_DESC, isAdult: false) { MEDIA_FIELDS }
                }
            }"#
            .replace("MEDIA_FIELDS", MEDIA_FIELDS)
        };
        let payload = serde_json::json!({
            "query": query,
            "variables": { "genre": genre },
        });
        let bytes = self
            .net
            .post_json_bytes(
                HostId::Custom(7),
                &url,
                None,
                payload.to_string().as_bytes(),
            )
            .await?;
        let response: AniListBrowseResponseDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "anilist".into(),
                endpoint: "/graphql (Anime catalog)".into(),
                detail: e.to_string(),
            })?;
        let keys = anilist_catalog_shelf_keys(genre);
        let category_titles = ["Trending", "Popular", "Top Rated", "Currently Airing"];
        let data = response.data;
        let category_media = [
            data.trending.media,
            data.popular.media,
            data.top_rated.media,
            data.airing.media,
        ];
        let shelves = keys
            .into_iter()
            .zip(category_titles)
            .zip(category_media)
            .map(|((key, category), media)| {
                let title = genre
                    .map(|genre| format!("{category} {genre} Anime"))
                    .unwrap_or_else(|| format!("{category} Anime"));
                anilist_catalog_shelf(key, title, media)
            })
            .filter(|shelf| !shelf.items.is_empty())
            .collect::<Vec<_>>();

        if shelves.is_empty() {
            return Err(EngineError::ParseFailure {
                provider: "anilist".into(),
                endpoint: "/graphql (Anime catalog)".into(),
                detail: "AniList returned no catalog entries".into(),
            });
        }
        Ok(shelves)
    }

    pub async fn fetch_anilist_metadata_by_id(&self, anilist_id: u64) -> Result<AnimeMetadata> {
        let url = Url::parse("https://graphql.anilist.co")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let payload = serde_json::json!({
            "query": "query ($id: Int) { Media(id: $id, type: ANIME) { id title { english romaji native } description(asHtml: false) genres averageScore seasonYear episodes status siteUrl } }",
            "variables": { "id": anilist_id },
        });
        let bytes = self
            .net
            .post_json_bytes(
                HostId::Custom(7),
                &url,
                None,
                payload.to_string().as_bytes(),
            )
            .await?;
        let response: AniListResponseDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "anilist".into(),
                endpoint: "/graphql (Anime details)".into(),
                detail: e.to_string(),
            })?;
        let media = response.data.media;
        if media.id == 0 {
            return Err(EngineError::NotFound(format!("AniList/{anilist_id}")));
        }
        Ok(AnimeMetadata {
            provider: ProviderId::AniList,
            external_id: media.id.to_string(),
            title: media
                .title
                .english
                .or(media.title.romaji)
                .or(media.title.native)
                .unwrap_or_else(|| format!("Anime {anilist_id}")),
            synopsis: media.description.filter(|text| !text.is_empty()),
            genres: media.genres,
            score: media.average_score.map(f32::from),
            year: media.season_year,
            episode_count: media.episodes,
            status: media.status,
            url: media.site_url,
        })
    }

    pub async fn fetch_anilist_metadata(&self, search_title: &str) -> Result<AnimeMetadata> {
        let url = Url::parse("https://graphql.anilist.co")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let payload = serde_json::json!({
            "query": "query ($search: String) { Media(search: $search, type: ANIME) { id title { english romaji native } description(asHtml: false) genres averageScore seasonYear episodes status siteUrl } }",
            "variables": { "search": search_title },
        });
        let bytes = self
            .net
            .post_json_bytes(
                HostId::Custom(7),
                &url,
                None,
                payload.to_string().as_bytes(),
            )
            .await?;
        let response: AniListResponseDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "anilist".into(),
                endpoint: "/graphql".into(),
                detail: e.to_string(),
            })?;
        let media = response.data.media;
        if media.id == 0 {
            return Err(EngineError::NotFound(search_title.to_string()));
        }
        Ok(AnimeMetadata {
            provider: ProviderId::AniList,
            external_id: media.id.to_string(),
            title: media
                .title
                .english
                .or(media.title.romaji)
                .or(media.title.native)
                .unwrap_or_else(|| search_title.to_string()),
            synopsis: media.description.filter(|text| !text.is_empty()),
            genres: media.genres,
            score: media.average_score.map(f32::from),
            year: media.season_year,
            episode_count: media.episodes,
            status: media.status,
            url: media.site_url,
        })
    }

    pub async fn fetch_anizip_episodes(
        &self,
        anilist_id: u64,
        tmdb_id: u64,
    ) -> Result<Vec<AnimeEpisodeMapping>> {
        let mut url = Url::parse("https://api.ani.zip/mappings")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("anilist_id", &anilist_id.to_string());
        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(10), &url, None)
            .await?;
        let payload: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "ani.zip".into(),
                endpoint: "/mappings".into(),
                detail: e.to_string(),
            })?;
        Ok(parse_anizip_episodes(&payload, anilist_id, tmdb_id))
    }

    pub async fn fetch_kitsu_metadata(&self, search_title: &str) -> Result<AnimeMetadata> {
        let mut url = Url::parse("https://kitsu.io/api/edge/anime")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("filter[text]", search_title);
        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(8), &url, None)
            .await?;
        let response: KitsuResponseDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "kitsu".into(),
                endpoint: "/api/edge/anime".into(),
                detail: e.to_string(),
            })?;
        let Some(anime) = response.data.into_iter().next() else {
            return Err(EngineError::NotFound(search_title.to_string()));
        };
        let year = anime
            .attributes
            .start_date
            .as_deref()
            .and_then(|date| date.get(0..4))
            .and_then(|year| year.parse::<u16>().ok());
        Ok(AnimeMetadata {
            provider: ProviderId::Kitsu,
            external_id: anime.id.clone(),
            title: anime.attributes.canonical_title,
            synopsis: anime.attributes.synopsis.filter(|text| !text.is_empty()),
            genres: Vec::new(),
            score: anime
                .attributes
                .average_rating
                .and_then(|value| value.parse::<f32>().ok()),
            year,
            episode_count: anime.attributes.episode_count,
            status: anime.attributes.status,
            url: Some(format!("https://kitsu.io/anime/{}", anime.id)),
        })
    }

    pub async fn fetch_omdb_ratings(
        &self,
        imdb_id: &str,
        api_key: &str,
    ) -> Result<EnrichedRatings> {
        let mut url = Url::parse("https://www.omdbapi.com/")
            .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("i", imdb_id)
            .append_pair("apikey", api_key);

        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(1), &url, None)
            .await?;
        let dto: OmdbDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "omdb".into(),
                endpoint: "/".into(),
                detail: e.to_string(),
            })?;

        let rt = dto
            .ratings
            .iter()
            .find(|r| r.source == "Rotten Tomatoes")
            .map(|r| r.value.clone());

        Ok(EnrichedRatings {
            imdb_rating: dto.imdb_rating.filter(|v| v != "N/A"),
            rotten_tomatoes: rt,
            metacritic: dto.metascore.filter(|v| v != "N/A"),
            fanart_logo_url: None,
        })
    }

    pub async fn fetch_mdblist_ratings(
        &self,
        tmdb_id: &str,
        kind: MediaKind,
        api_key: &str,
    ) -> Result<Vec<(String, f32)>> {
        let media_type = match kind {
            MediaKind::Movie => "movie",
            _ => "show",
        };
        let mut url = Url::parse(&format!(
            "https://api.mdblist.com/tmdb/{media_type}/{tmdb_id}"
        ))
        .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut().append_pair("apikey", api_key);

        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(2), &url, None)
            .await?;
        let dto: MdblistDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "mdblist".into(),
                endpoint: "/tmdb".into(),
                detail: e.to_string(),
            })?;

        Ok(dto
            .ratings
            .into_iter()
            .filter_map(|r| r.value.map(|v| (r.source, v)))
            .collect())
    }

    pub async fn fetch_fanart_logo(
        &self,
        provider_id: &str,
        kind: MediaKind,
        api_key: &str,
    ) -> Result<Option<String>> {
        if provider_id.is_empty() || !provider_id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(EngineError::Config("invalid Fanart title ID".into()));
        }
        let collection = if kind == MediaKind::Movie {
            "movies"
        } else {
            "tv"
        };
        let mut url = Url::parse(&format!(
            "https://webservice.fanart.tv/v3/{collection}/{provider_id}"
        ))
        .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut().append_pair("api_key", api_key);

        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(3), &url, None)
            .await?;
        let dto: FanartTitleDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "fanart".into(),
                endpoint: format!("/v3/{collection}"),
                detail: e.to_string(),
            })?;

        let candidates = if kind == MediaKind::Movie {
            dto.hdmovielogo
                .into_iter()
                .chain(dto.movielogo)
                .collect::<Vec<_>>()
        } else {
            dto.hdtvlogo
                .into_iter()
                .chain(dto.tvlogo)
                .collect::<Vec<_>>()
        };
        for logo in candidates {
            if logo.lang != "en" && logo.lang != "00" && !logo.lang.is_empty() {
                continue;
            }
            let parsed = Url::parse(&logo.url).ok();
            if let Some(parsed) = parsed
                && parsed.scheme() == "https"
                && parsed.host_str() == Some("assets.fanart.tv")
                && parsed.username().is_empty()
                && parsed.password().is_none()
            {
                return Ok(Some(parsed.to_string()));
            }
        }
        Ok(None)
    }

    pub fn tvdb_login_url() -> &'static str {
        "https://api4.thetvdb.com/v4/login"
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FribbEntryDto {
    #[serde(deserialize_with = "deserialize_optional_u64")]
    anilist_id: Option<u64>,
    #[serde(deserialize_with = "deserialize_optional_u64")]
    mal_id: Option<u64>,
    #[serde(deserialize_with = "deserialize_optional_u64")]
    anidb_id: Option<u64>,
    #[serde(deserialize_with = "deserialize_optional_u64")]
    kitsu_id: Option<u64>,
    #[serde(deserialize_with = "deserialize_optional_u64")]
    tvdb_id: Option<u64>,
    themoviedb_id: FribbTmdbIdsDto,
    season: FribbSeasonDto,
    episode_offset: FribbEpisodeOffsetDto,
}

impl FribbEntryDto {
    fn into_mappings(self) -> Vec<AnimeIdMapping> {
        let FribbEntryDto {
            anilist_id,
            mal_id,
            anidb_id,
            kitsu_id,
            tvdb_id,
            themoviedb_id,
            season,
            episode_offset,
        } = self;
        let Some(anilist_id) = anilist_id else {
            return Vec::new();
        };
        let shared = |tmdb_id, media_type, tmdb_season, offset| AnimeIdMapping {
            anilist_id,
            mal_id,
            anidb_id,
            kitsu_id,
            tvdb_id,
            tmdb_id,
            media_type,
            tmdb_season,
            episode_offset: offset,
            source: "fribb".into(),
            verified: tmdb_id.is_some(),
        };
        let mut rows = themoviedb_id
            .movie
            .into_iter()
            .map(|id| shared(Some(id), Some(AnimeMediaType::Movie), None, None))
            .collect::<Vec<_>>();
        if let Some(tv_id) = themoviedb_id.tv {
            rows.push(shared(
                Some(tv_id),
                Some(AnimeMediaType::Series),
                season.tmdb,
                episode_offset.tmdb,
            ));
        }
        if rows.is_empty() {
            rows.push(shared(None, None, season.tmdb, episode_offset.tmdb));
        }
        rows
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FribbTmdbIdsDto {
    #[serde(deserialize_with = "deserialize_optional_u64")]
    tv: Option<u64>,
    #[serde(deserialize_with = "deserialize_u64_list")]
    movie: Vec<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FribbSeasonDto {
    #[serde(deserialize_with = "deserialize_optional_u32")]
    tmdb: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FribbEpisodeOffsetDto {
    #[serde(deserialize_with = "deserialize_optional_i32")]
    tmdb: Option<i32>,
}

fn parse_anizip_episodes(
    payload: &serde_json::Value,
    anilist_id: u64,
    tmdb_id: u64,
) -> Vec<AnimeEpisodeMapping> {
    let Some(episodes) = payload
        .get("episodes")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for (key, episode) in episodes {
        let Ok(anilist_episode) = key.parse::<u32>() else {
            continue;
        };
        if episode
            .get("tmdbShowId")
            .and_then(json_u64)
            .is_some_and(|mapped_id| mapped_id != tmdb_id)
        {
            continue;
        }
        let Some(tmdb_season) = episode.get("tmdbSeasonNumber").and_then(json_u32) else {
            continue;
        };
        let Some(tmdb_episode) = episode.get("tmdbEpisodeNumber").and_then(json_u32) else {
            continue;
        };
        if tmdb_season == 0 || tmdb_episode == 0 {
            continue;
        }
        let still_path = episode
            .get("image")
            .and_then(serde_json::Value::as_str)
            .and_then(allowlisted_anizip_image);
        let title = episode
            .get("title")
            .and_then(|title| {
                title
                    .get("en")
                    .or_else(|| title.get("x-jat"))
                    .or_else(|| title.get("ja"))
                    .or(Some(title))
            })
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        result.push(AnimeEpisodeMapping {
            anilist_id,
            anilist_episode,
            tmdb_id,
            tmdb_season,
            tmdb_episode,
            absolute_episode: episode.get("episode").and_then(json_u32),
            title,
            still_path,
            air_date: episode
                .get("airDate")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            runtime_min: episode.get("length").and_then(json_u32),
            overview: episode
                .get("overview")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
        });
    }
    result.sort_by_key(|episode| episode.anilist_episode);
    result
}

fn json_u64(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
}

fn json_u32(value: &serde_json::Value) -> Option<u32> {
    json_u64(value).and_then(|value| u32::try_from(value).ok())
}

fn allowlisted_anizip_image(value: &str) -> Option<String> {
    let parsed = Url::parse(value).ok()?;
    let host = parsed.host_str()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(
            host,
            "images.ani.zip" | "cdn.ani.zip" | "artworks.thetvdb.com" | "image.tmdb.org"
        )
    {
        return None;
    }
    Some(parsed.to_string())
}

fn deserialize_optional_u64<'de, D>(deserializer: D) -> std::result::Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(number) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("expected a non-negative integer")),
        serde_json::Value::String(value) => {
            value.parse().map(Some).map_err(serde::de::Error::custom)
        }
        _ => Err(serde::de::Error::custom(
            "expected an integer or numeric string",
        )),
    }
}

fn deserialize_optional_u32<'de, D>(deserializer: D) -> std::result::Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_u64(deserializer)
        .map(|value| value.and_then(|number| u32::try_from(number).ok()))
}

fn deserialize_optional_i32<'de, D>(deserializer: D) -> std::result::Result<Option<i32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(number) => number
            .as_i64()
            .and_then(|number| i32::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("expected a 32-bit integer")),
        serde_json::Value::String(value) => {
            value.parse().map(Some).map_err(serde::de::Error::custom)
        }
        _ => Err(serde::de::Error::custom(
            "expected an integer or numeric string",
        )),
    }
}

fn deserialize_u64_list<'de, D>(deserializer: D) -> std::result::Result<Vec<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let values = match value {
        serde_json::Value::Null => return Ok(Vec::new()),
        serde_json::Value::Array(values) => values,
        value => vec![value],
    };
    values
        .into_iter()
        .map(|value| match value {
            serde_json::Value::Number(number) => number
                .as_u64()
                .ok_or_else(|| serde::de::Error::custom("expected a non-negative integer")),
            serde_json::Value::String(value) => value.parse().map_err(serde::de::Error::custom),
            _ => Err(serde::de::Error::custom(
                "expected an integer or numeric string",
            )),
        })
        .collect()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListBrowseResponseDto {
    data: AniListBrowseDataDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListBrowseDataDto {
    #[serde(rename = "GenreCollection")]
    genre_collection: Vec<String>,
    trending: AniListBrowsePageDto,
    popular: AniListBrowsePageDto,
    #[serde(rename = "topRated")]
    top_rated: AniListBrowsePageDto,
    airing: AniListBrowsePageDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListBrowsePageDto {
    media: Vec<AniListBrowseMediaDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListBrowseMediaDto {
    id: u64,
    title: AniListTitleDto,
    description: Option<String>,
    #[serde(rename = "averageScore")]
    average_score: Option<u8>,
    popularity: Option<f32>,
    #[serde(rename = "seasonYear")]
    season_year: Option<u16>,
    #[serde(rename = "coverImage")]
    cover_image: AniListCoverImageDto,
    #[serde(rename = "bannerImage")]
    banner_image: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListCoverImageDto {
    #[serde(rename = "extraLarge")]
    extra_large: Option<String>,
    large: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListResponseDto {
    data: AniListDataDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListDataDto {
    #[serde(rename = "Media")]
    media: AniListMediaDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListMediaDto {
    id: u64,
    title: AniListTitleDto,
    description: Option<String>,
    genres: Vec<String>,
    #[serde(rename = "averageScore")]
    average_score: Option<u8>,
    #[serde(rename = "seasonYear")]
    season_year: Option<u16>,
    episodes: Option<u32>,
    status: Option<String>,
    #[serde(rename = "siteUrl")]
    site_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AniListTitleDto {
    english: Option<String>,
    romaji: Option<String>,
    native: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct KitsuResponseDto {
    data: Vec<KitsuAnimeDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct KitsuAnimeDto {
    id: String,
    attributes: KitsuAnimeAttributesDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct KitsuAnimeAttributesDto {
    canonical_title: String,
    synopsis: Option<String>,
    average_rating: Option<String>,
    episode_count: Option<u32>,
    start_date: Option<String>,
    status: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvdbLoginDto {
    data: TvdbLoginDataDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvdbLoginDataDto {
    token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvdbEpisodesDto {
    data: TvdbEpisodesDataDto,
    links: TvdbPageLinksDto,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvdbEpisodesDataDto {
    episodes: Vec<TvdbEpisodeDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvdbPageLinksDto {
    next: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TvdbEpisodeDto {
    season_number: Option<u32>,
    number: Option<u32>,
    name: Option<String>,
    aired: Option<String>,
    runtime: Option<u32>,
    overview: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvmazeShowDto {
    id: u64,
    externals: TvmazeExternalIdsDto,
    nextepisode: Option<TvmazeEpisodeDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvmazeExternalIdsDto {
    thetvdb: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TvmazeEpisodeDto {
    season: u32,
    number: u32,
    name: String,
    airdate: Option<String>,
    runtime: Option<u16>,
    summary: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OmdbDto {
    #[serde(rename = "imdbRating")]
    imdb_rating: Option<String>,
    #[serde(rename = "Metascore")]
    metascore: Option<String>,
    #[serde(rename = "Ratings")]
    ratings: Vec<OmdbRatingDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OmdbRatingDto {
    #[serde(rename = "Source")]
    source: String,
    #[serde(rename = "Value")]
    value: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MdblistDto {
    ratings: Vec<MdblistRatingDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MdblistRatingDto {
    source: String,
    value: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FanartTitleDto {
    hdmovielogo: Vec<FanartImageDto>,
    movielogo: Vec<FanartImageDto>,
    hdtvlogo: Vec<FanartImageDto>,
    tvlogo: Vec<FanartImageDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FanartImageDto {
    url: String,
    lang: String,
}

#[cfg(test)]
mod tests {
    use super::{
        AniListBrowseResponseDto, AniListResponseDto, FribbEntryDto, KitsuResponseDto,
        TvdbEpisodesDto, TvdbLoginDto, TvmazeShowDto, parse_anizip_episodes,
    };

    #[test]
    fn parses_tvdb_login_token_and_camel_case_episode_fields() {
        let login: TvdbLoginDto = serde_json::from_str(r#"{"data":{"token":"session"}}"#).unwrap();
        assert_eq!(login.data.token, "session");

        let page: TvdbEpisodesDto = serde_json::from_str(
            r#"{"data":{"episodes":[{"seasonNumber":2,"number":3,"name":"Episode","aired":"2025-01-01","runtime":44,"overview":"Plot"}]},"links":{"next":null}}"#,
        )
        .unwrap();
        let episode = &page.data.episodes[0];
        assert_eq!(episode.season_number, Some(2));
        assert_eq!(episode.number, Some(3));
        assert_eq!(episode.runtime, Some(44));
        assert_eq!(episode.name.as_deref(), Some("Episode"));
    }

    #[test]
    fn parses_tvdb_null_episode_name_and_url_pagination_link() {
        let page: TvdbEpisodesDto = serde_json::from_str(
            r#"{"data":{"episodes":[{"seasonNumber":1,"number":1,"name":null,"aired":null,"runtime":null,"overview":null}]},"links":{"next":"https://api4.thetvdb.com/v4/series/230991/episodes/default?page=1"}}"#,
        )
        .unwrap();

        assert_eq!(page.data.episodes[0].name, None);
        assert!(
            page.links
                .next
                .as_deref()
                .is_some_and(|next| next.ends_with("page=1"))
        );
    }

    #[test]
    fn parses_tvmaze_next_episode_and_tvdb_mapping() {
        let show: TvmazeShowDto = serde_json::from_str(
            r#"{"id":12,"externals":{"thetvdb":345},"nextepisode":{"season":4,"number":2,"name":"Next","airdate":"2025-02-03","runtime":43}}"#,
        )
        .unwrap();
        assert_eq!(show.id, 12);
        assert_eq!(show.externals.thetvdb, Some(345));
        assert_eq!(
            show.nextepisode.unwrap().airdate.as_deref(),
            Some("2025-02-03")
        );
    }

    #[test]
    fn parses_fribb_tmdb_season_and_episode_offsets() {
        let entry: FribbEntryDto = serde_json::from_str(
            r#"{"anilist_id":113415,"mal_id":49926,"themoviedb_id":{"tv":95479,"movie":[]},"season":{"tmdb":2},"episode_offset":{"tmdb":24}}"#,
        )
        .unwrap();
        let mapping = entry.into_mappings().pop().unwrap();
        assert_eq!(mapping.anilist_id, 113415);
        assert_eq!(mapping.tmdb_id, Some(95479));
        assert_eq!(mapping.tmdb_season, Some(2));
        assert_eq!(mapping.episode_offset, Some(24));
        assert!(mapping.verified);
    }

    #[test]
    fn parses_only_verified_anizip_episode_mapping_and_allowlisted_images() {
        let payload: serde_json::Value = serde_json::from_str(
            r#"{"episodes":{"2":{"tmdbShowId":95479,"tmdbSeasonNumber":2,"tmdbEpisodeNumber":2,"episode":26,"length":24,"airDate":"2025-01-02","title":{"en":"Episode 2"},"image":"https://artworks.thetvdb.com/banners/episode.jpg"},"3":{"tmdbShowId":1,"tmdbSeasonNumber":2,"tmdbEpisodeNumber":3},"4":{"tmdbSeasonNumber":2,"tmdbEpisodeNumber":4,"image":"https://evil.example/image.jpg"},"5":{"episode":5}}}"#,
        )
        .unwrap();
        let episodes = parse_anizip_episodes(&payload, 113415, 95479);
        assert_eq!(episodes.len(), 2);
        assert_eq!(episodes[0].anilist_episode, 2);
        assert_eq!(episodes[0].tmdb_episode, 2);
        assert_eq!(episodes[0].absolute_episode, Some(26));
        assert_eq!(
            episodes[0].still_path.as_deref(),
            Some("https://artworks.thetvdb.com/banners/episode.jpg")
        );
        assert_eq!(episodes[1].anilist_episode, 4);
        assert_eq!(episodes[1].still_path, None);
    }

    #[test]
    fn parses_anilist_catalog_genres_and_artwork_fields() {
        let response: AniListBrowseResponseDto = serde_json::from_str(
            r#"{"data":{"GenreCollection":["Action","Drama"],"trending":{"media":[{"id":123,"title":{"english":"Anime"},"description":"Plot","averageScore":87,"popularity":5000,"seasonYear":2025,"coverImage":{"extraLarge":"https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/poster.jpg"},"bannerImage":"https://s4.anilist.co/file/anilistcdn/media/anime/cover/banner.jpg"}]}}}"#,
        )
        .unwrap();
        assert_eq!(response.data.genre_collection, ["Action", "Drama"]);
        let anime = &response.data.trending.media[0];
        assert_eq!(anime.id, 123);
        assert_eq!(anime.average_score, Some(87));
        assert!(
            anime
                .cover_image
                .extra_large
                .as_deref()
                .unwrap()
                .contains("poster.jpg")
        );
        assert!(
            anime
                .banner_image
                .as_deref()
                .unwrap()
                .contains("banner.jpg")
        );
    }

    #[test]
    fn parses_anilist_and_kitsu_metadata_payloads() {
        let anilist: AniListResponseDto = serde_json::from_str(
            r#"{"data":{"Media":{"id":99,"title":{"english":"Anime","romaji":"Anime"},"description":"Plot","genres":["Action"],"averageScore":86,"seasonYear":2024,"episodes":12,"status":"FINISHED","siteUrl":"https://anilist.co/anime/99"}}}"#,
        )
        .unwrap();
        assert_eq!(anilist.data.media.id, 99);
        assert_eq!(anilist.data.media.average_score, Some(86));

        let kitsu: KitsuResponseDto = serde_json::from_str(
            r#"{"data":[{"id":"123","attributes":{"canonicalTitle":"Anime","averageRating":"81.2","episodeCount":12,"startDate":"2024-04-01","status":"finished"}}]}"#,
        )
        .unwrap();
        assert_eq!(kitsu.data[0].attributes.episode_count, Some(12));
        assert_eq!(
            kitsu.data[0].attributes.average_rating.as_deref(),
            Some("81.2")
        );
    }
}
