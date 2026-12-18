//! Hand-rolled thin TMDB v3 client with automatic host failover (`api.tmdb.org` <-> `api.themoviedb.org`).

use std::collections::HashMap;
use std::sync::Arc;

use cozi_core::{
    EngineError, HostId, MediaKind, PersonCredit, ProviderId, Result, Shelf, ShelfKey,
    TitleDetails, TitleId, TitleSummary,
};
use cozi_network::NetClient;
use serde::Deserialize;
use tracing::warn;
use url::Url;

const PRIMARY_BASE: &str = "https://api.tmdb.org/3";
const FALLBACK_BASE: &str = "https://api.themoviedb.org/3";
const IMAGE_BASE: &str = "https://image.tmdb.org/t/p";

pub struct TmdbClient {
    net: Arc<NetClient>,
    language: String,
    region: String,
}

impl TmdbClient {
    pub async fn discover_genre(&self, kind: MediaKind, genre_id: u32, api_key: &str) -> Result<Shelf> {
        let media = if kind == MediaKind::Movie { "movie" } else { "tv" };
        let genre = genre_id.to_string();
        let (page, _): (TmdbListResponse, _) = self.fetch_with_failover(
            &format!("/discover/{media}"),
            &[("with_genres", &genre), ("sort_by", "popularity.desc"), ("include_adult", "false")],
            api_key,
        ).await?;
        Ok(Shelf {
            key: ShelfKey(format!("tmdb:discover:{media}:{genre_id}")),
            title: "Popular in genre".into(),
            items: page.results.into_iter().filter_map(normalize_list_item).collect(),
        })
    }
    pub async fn fetch_summary(
        &self,
        id: &str,
        kind: MediaKind,
        api_key: &str,
    ) -> Result<TitleSummary> {
        let media = if kind == MediaKind::Movie { "movie" } else { "tv" };
        let (mut item, _): (TmdbListItemDto, _) = self
            .fetch_with_failover(&format!("/{media}/{id}"), &[], api_key)
            .await?;
        item.media_type = Some(media.to_string());
        normalize_list_item(item).ok_or_else(|| EngineError::NotFound(format!("{media}/{id}")))
    }

    pub fn new(net: Arc<NetClient>, language: String, region: String) -> Self {
        Self {
            net,
            language,
            region,
        }
    }

    pub fn image_url(size_bucket: &str, path: &str) -> Result<Url> {
        if size_bucket.is_empty() || !size_bucket.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(EngineError::Image(format!(
                "invalid TMDB image size bucket: {size_bucket}"
            )));
        }

        let rel = path.trim_start_matches('/');
        if rel.is_empty()
            || rel.contains("..")
            || rel.contains('\\')
            || rel.contains('?')
            || rel.contains('#')
            || rel.contains(':')
        {
            return Err(EngineError::Image(format!(
                "invalid TMDB image path: {path}"
            )));
        }

        let segments: Vec<&str> = rel.split('/').collect();
        if segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
        {
            return Err(EngineError::Image(format!(
                "invalid TMDB image path: {path}"
            )));
        }

        let mut url = Url::parse(IMAGE_BASE)
            .map_err(|e| EngineError::Image(format!("invalid image base URL: {e}")))?;
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|_| EngineError::Image("image base URL cannot be a base".into()))?;
            segs.push(size_bucket);
            for seg in segments {
                segs.push(seg);
            }
        }

        if url.scheme() != "https" || url.host_str() != Some("image.tmdb.org") {
            return Err(EngineError::Image("unexpected image host".into()));
        }

        Ok(url)
    }

    async fn fetch_with_failover<T: for<'de> Deserialize<'de>>(
        &self,
        endpoint: &str,
        query_params: &[(&str, &str)],
        api_key: &str,
    ) -> Result<(T, HostId)> {
        let is_v4_bearer = api_key.contains('.') || api_key.len() > 40;
        let hosts = [
            (HostId::TmdbApiPrimary, PRIMARY_BASE),
            (HostId::TmdbApiFallback, FALLBACK_BASE),
        ];

        let mut last_err = EngineError::InvalidApiKey {
            provider: "tmdb".into(),
        };

        for (host_id, base) in hosts {
            let mut url = Url::parse(&format!("{base}{endpoint}"))
                .map_err(|e| EngineError::Config(format!("invalid TMDB URL: {e}")))?;

            {
                let mut qp = url.query_pairs_mut();
                qp.append_pair("language", &self.language);
                qp.append_pair("region", &self.region);
                for (k, v) in query_params {
                    qp.append_pair(k, v);
                }
                if !is_v4_bearer {
                    qp.append_pair("api_key", api_key);
                }
            }

            let bearer = if is_v4_bearer { Some(api_key) } else { None };
            match self.net.get_json_bytes(host_id, &url, bearer).await {
                Ok(bytes) => {
                    let parsed: T =
                        serde_json::from_slice(&bytes).map_err(|e| EngineError::ParseFailure {
                            provider: "tmdb".into(),
                            endpoint: endpoint.to_string(),
                            detail: e.to_string(),
                        })?;
                    return Ok((parsed, host_id));
                }
                Err(err) => {
                    if matches!(
                        err,
                        EngineError::InvalidApiKey { .. } | EngineError::NotFound(_)
                    ) {
                        return Err(err);
                    }
                    warn!(%host_id, error = %err, "TMDB host failed; trying fallback if available");
                    last_err = err;
                }
            }
        }

        Err(last_err)
    }

    pub async fn fetch_shelf(
        &self,
        key: &ShelfKey,
        title: &str,
        endpoint: &str,
        api_key: &str,
    ) -> Result<(Shelf, HostId)> {
        let (page, host): (TmdbListResponse, HostId) = self
            .fetch_with_failover(endpoint, &[("page", "1")], api_key)
            .await?;

        let items = page
            .results
            .into_iter()
            .filter_map(normalize_list_item)
            .collect();

        Ok((
            Shelf {
                key: key.clone(),
                title: title.to_string(),
                items,
            },
            host,
        ))
    }

    pub async fn search_multi(
        &self,
        query: &str,
        api_key: &str,
    ) -> Result<(Vec<TitleSummary>, HostId)> {
        let (page, host): (TmdbListResponse, HostId) = self
            .fetch_with_failover(
                "/search/multi",
                &[("query", query), ("page", "1"), ("include_adult", "false")],
                api_key,
            )
            .await?;

        let items = page
            .results
            .into_iter()
            .filter_map(normalize_list_item)
            .collect();
        Ok((items, host))
    }

    pub async fn fetch_details(
        &self,
        tmdb_id: &str,
        kind: MediaKind,
        api_key: &str,
    ) -> Result<(TitleDetails, HostId)> {
        let endpoint = match kind {
            MediaKind::Movie => format!("/movie/{tmdb_id}"),
            _ => format!("/tv/{tmdb_id}"),
        };
        let (raw, host): (TmdbDetailsDto, HostId) = self
            .fetch_with_failover(
                &endpoint,
                &[
                    ("append_to_response", "credits,images,external_ids"),
                    ("include_image_language", "en,null"),
                ],
                api_key,
            )
            .await?;

        let mut provider_ids = HashMap::new();
        provider_ids.insert(ProviderId::Tmdb, raw.id.to_string());
        if let Some(ext) = &raw.external_ids
            && let Some(imdb) = &ext.imdb_id
            && !imdb.is_empty()
        {
            provider_ids.insert(ProviderId::Imdb, imdb.clone());
        }

        let display_title = raw
            .title
            .clone()
            .or_else(|| raw.name.clone())
            .unwrap_or_else(|| "Untitled".into());
        let release_date = raw
            .release_date
            .clone()
            .or_else(|| raw.first_air_date.clone())
            .filter(|s| !s.is_empty());
        let year = release_date
            .as_deref()
            .and_then(|d| d.get(0..4))
            .and_then(|y| y.parse::<u16>().ok());

        let summary = TitleSummary {
            id: TitleId(0),
            kind,
            title: display_title,
            original_title: raw.original_title.or(raw.original_name),
            year,
            release_date,
            overview: raw.overview,
            vote_average: raw.vote_average,
            popularity: raw.popularity,
            poster_path: raw.poster_path,
            backdrop_path: raw.backdrop_path,
            primary_provider: ProviderId::Tmdb,
            provider_ids,
        };

        let credits = raw
            .credits
            .map(|c| {
                c.cast
                    .into_iter()
                    .take(15)
                    .map(|p| PersonCredit {
                        name: p.name,
                        role: "cast".into(),
                        character: p.character,
                        profile_path: p.profile_path,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let logo_path = raw
            .images
            .and_then(|imgs| imgs.logos.into_iter().next())
            .map(|l| l.file_path);

        let runtime_min = raw
            .runtime
            .filter(|&r| r > 0)
            .or_else(|| raw.episode_run_time.first().copied().filter(|&r| r > 0));

        Ok((
            TitleDetails {
                summary,
                runtime_min,
                genres: raw.genres.into_iter().map(|g| g.name).collect(),
                tagline: raw.tagline.filter(|s| !s.is_empty()),
                status: raw.status,
                credits,
                seasons_count: raw.number_of_seasons,
                episodes: Vec::new(),
                logo_path,
                external_ratings: Vec::new(),
            },
            host,
        ))
    }
}

fn normalize_list_item(dto: TmdbListItemDto) -> Option<TitleSummary> {
    let kind = match dto.media_type.as_deref() {
        Some("person") => return None,
        Some("tv") => MediaKind::Series,
        Some("movie") => MediaKind::Movie,
        None => {
            if dto.name.is_some() && dto.title.is_none() {
                MediaKind::Series
            } else {
                MediaKind::Movie
            }
        }
        _ => MediaKind::Movie,
    };

    let title = dto.title.or(dto.name)?;
    let release_date = dto
        .release_date
        .or(dto.first_air_date)
        .filter(|s| !s.is_empty());
    let year = release_date
        .as_deref()
        .and_then(|d| d.get(0..4))
        .and_then(|y| y.parse::<u16>().ok());

    let mut provider_ids = HashMap::new();
    provider_ids.insert(ProviderId::Tmdb, dto.id.to_string());

    Some(TitleSummary {
        id: TitleId(0),
        kind,
        title,
        original_title: dto.original_title.or(dto.original_name),
        year,
        release_date,
        overview: dto.overview,
        vote_average: dto.vote_average,
        popularity: dto.popularity,
        poster_path: dto.poster_path,
        backdrop_path: dto.backdrop_path,
        primary_provider: ProviderId::Tmdb,
        provider_ids,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbListResponse {
    results: Vec<TmdbListItemDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbListItemDto {
    id: i64,
    media_type: Option<String>,
    title: Option<String>,
    name: Option<String>,
    original_title: Option<String>,
    original_name: Option<String>,
    overview: String,
    release_date: Option<String>,
    first_air_date: Option<String>,
    popularity: Option<f32>,
    vote_average: Option<f32>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbDetailsDto {
    id: i64,
    title: Option<String>,
    name: Option<String>,
    original_title: Option<String>,
    original_name: Option<String>,
    overview: String,
    release_date: Option<String>,
    first_air_date: Option<String>,
    popularity: Option<f32>,
    vote_average: Option<f32>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    runtime: Option<u32>,
    episode_run_time: Vec<u32>,
    tagline: Option<String>,
    status: Option<String>,
    number_of_seasons: Option<u32>,
    genres: Vec<TmdbGenreDto>,
    credits: Option<TmdbCreditsDto>,
    images: Option<TmdbImagesDto>,
    external_ids: Option<TmdbExternalIdsDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbGenreDto {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbCreditsDto {
    cast: Vec<TmdbCastDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbCastDto {
    name: String,
    character: Option<String>,
    profile_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbImagesDto {
    logos: Vec<TmdbLogoDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbLogoDto {
    file_path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TmdbExternalIdsDto {
    imdb_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::TmdbClient;

    #[test]
    fn image_url_accepts_valid_tmdb_path() {
        let url = TmdbClient::image_url("w342", "/kqjL17yufvn9OVLyXYpvtyrFfak.jpg").unwrap();
        assert_eq!(
            url.as_str(),
            "https://image.tmdb.org/t/p/w342/kqjL17yufvn9OVLyXYpvtyrFfak.jpg"
        );
    }

    #[test]
    fn image_url_rejects_traversal_and_host_injection() {
        assert!(TmdbClient::image_url("w342", "/../../etc/passwd").is_err());
        assert!(TmdbClient::image_url("https://evil.com", "/poster.jpg").is_err());
        assert!(TmdbClient::image_url("w342/evil", "/poster.jpg").is_err());
        assert!(TmdbClient::image_url("w342", "/poster.jpg?token=1").is_err());
    }
}
