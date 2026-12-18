//! Thin metadata & ratings enricher clients for OMDb, MDBList, Fanart.tv, Trakt, and TheTVDB.

use std::sync::Arc;

use cozi_core::{EngineError, HostId, MediaKind, Result};
use cozi_network::NetClient;
use serde::Deserialize;
use url::Url;

#[derive(Debug, Clone, Default)]
pub struct EnrichedRatings {
    pub imdb_rating: Option<String>,
    pub rotten_tomatoes: Option<String>,
    pub metacritic: Option<String>,
    pub fanart_logo_url: Option<String>,
}

pub struct EnricherClient {
    net: Arc<NetClient>,
}

#[derive(Debug, Deserialize)]
struct TraktIds {
    tmdb: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TraktTitle {
    ids: TraktIds,
}

#[derive(Debug, Deserialize)]
struct TraktTrending {
    movie: Option<TraktTitle>,
    show: Option<TraktTitle>,
}

impl EnricherClient {
    /// Public trending lists use the application client ID.
    pub async fn trakt_trending(&self, kind: MediaKind, client_id: &str) -> Result<Vec<String>> {
        let section = if kind == MediaKind::Movie { "movies" } else { "shows" };
        let url = Url::parse(&format!("https://api.trakt.tv/{section}/trending?limit=12"))
            .map_err(|e| EngineError::Config(e.to_string()))?;
        let bytes = self.net.get_json_bytes(HostId::Custom(4), &url, Some(client_id)).await?;
        let rows: Vec<TraktTrending> = serde_json::from_slice(&bytes).map_err(|e|
            EngineError::ParseFailure {
                provider: "trakt".into(),
                endpoint: format!("/{section}/trending"),
                detail: e.to_string(),
            }
        )?;
        Ok(rows.into_iter().filter_map(|row| {
            let title = if kind == MediaKind::Movie { row.movie } else { row.show };
            title.and_then(|title| title.ids.tmdb).map(|id| id.to_string())
        }).collect())
    }
    pub fn new(net: Arc<NetClient>) -> Self {
        Self { net }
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

    pub async fn fetch_fanart_logo(&self, tmdb_id: &str, api_key: &str) -> Result<Option<String>> {
        let mut url = Url::parse(&format!("https://webservice.fanart.tv/v3/movies/{tmdb_id}"))
            .map_err(|e| EngineError::Config(e.to_string()))?;
        url.query_pairs_mut().append_pair("api_key", api_key);

        let bytes = self
            .net
            .get_json_bytes(HostId::Custom(3), &url, None)
            .await?;
        let dto: FanartMovieDto =
            serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                provider: "fanart".into(),
                endpoint: "/v3/movies".into(),
                detail: e.to_string(),
            })?;

        Ok(dto
            .hdmovielogo
            .into_iter()
            .chain(dto.movielogo)
            .find(|l| l.lang == "en" || l.lang.is_empty())
            .map(|l| l.url))
    }

    pub fn trakt_endpoint(imdb_or_tmdb_id: &str, kind: MediaKind) -> String {
        match kind {
            MediaKind::Movie => {
                format!("https://api.trakt.tv/movies/{imdb_or_tmdb_id}?extended=full")
            }
            _ => format!("https://api.trakt.tv/shows/{imdb_or_tmdb_id}?extended=full"),
        }
    }

    pub fn tvdb_login_url() -> &'static str {
        "https://api4.thetvdb.com/v4/login"
    }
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
struct FanartMovieDto {
    hdmovielogo: Vec<FanartImageDto>,
    movielogo: Vec<FanartImageDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FanartImageDto {
    url: String,
    lang: String,
}
