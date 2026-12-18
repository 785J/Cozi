//! Tokio-backed OTT metadata & image engine with command/event flume channels.

use std::sync::Arc;
use std::time::Duration;

use flume::{Receiver, Sender};
use cozi_core::{
    Command, DiagnosticsReport, EngineConfig, EngineError, Event, Freshness, HostId,
    LocalOrNetwork, MediaKind, ProviderId, RequestId, Shelf, ShelfKey, TitleId,
};
use cozi_images::ImagePipeline;
use cozi_network::NetClient;
use cozi_storage::{StoragePaths, Store};
use cozi_tmdb::TmdbClient;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

const HOME_SHELVES: &[(&str, &str, &str)] = &[
    (
        "tmdb:trending:all:week",
        "Trending Now",
        "/trending/all/week",
    ),
    ("tmdb:movie:popular", "Popular Movies", "/movie/popular"),
    ("tmdb:tv:popular", "Popular Series", "/tv/popular"),
    (
        "tmdb:movie:top_rated",
        "Top Rated Movies",
        "/movie/top_rated",
    ),
    ("tmdb:tv:top_rated", "Top Rated Series", "/tv/top_rated"),
];

#[derive(Clone)]
pub struct EngineHandle {
    pub cmd_tx: Sender<Command>,
    pub event_rx: Receiver<Event>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) -> std::result::Result<(), EngineError> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| EngineError::Config("engine command channel closed".into()))
    }
}

pub struct Engine {
    handle: EngineHandle,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    pub fn spawn(config: EngineConfig) -> cozi_core::Result<Self> {
        let paths = StoragePaths::resolve(config.data_dir.as_deref(), config.cache_dir.as_deref())?;
        let store = Store::open(paths)?;

        if let Ok(purged) = store.purge_expired_tmdb()
            && purged > 0
        {
            info!(purged, "purged TMDB rows older than 6-month terms cap");
        }

        let (cmd_tx, cmd_rx) = flume::bounded::<Command>(256);
        let (event_tx, event_rx) = flume::bounded::<Event>(1024);

        let worker_threads = config.worker_threads.clamp(1, 8);
        let join_handle = std::thread::Builder::new()
            .name("cozi-engine".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(worker_threads)
                    .enable_all()
                    .build()
                    .expect("failed to build Tokio runtime for cozi-engine");

                rt.block_on(run_engine_loop(config, store, cmd_rx, event_tx));
            })
            .map_err(|e| EngineError::Config(format!("spawn engine thread: {e}")))?;

        Ok(Self {
            handle: EngineHandle { cmd_tx, event_rx },
            join_handle: Some(join_handle),
        })
    }

    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    pub fn shutdown(mut self) {
        let _ = self.handle.cmd_tx.send(Command::Shutdown);
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

struct EngineState {
    store: Store,
    net: Arc<NetClient>,
    tmdb: Arc<TmdbClient>,
    images: Arc<ImagePipeline>,
    event_tx: Sender<Event>,
    active_host: Mutex<HostId>,
    search_cancel: Mutex<Option<CancellationToken>>,
}

async fn run_engine_loop(
    config: EngineConfig,
    store: Store,
    cmd_rx: Receiver<Command>,
    event_tx: Sender<Event>,
) {
    let net = match NetClient::new(&config) {
        Ok(n) => Arc::new(n),
        Err(e) => {
            error!(error = %e, "failed to initialize NetClient");
            return;
        }
    };

    let images = match ImagePipeline::new(net.clone(), store.clone(), config.bitmap_ram_cap_bytes) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            error!(error = %e, "failed to initialize ImagePipeline");
            return;
        }
    };

    let tmdb = Arc::new(TmdbClient::new(net.clone(), config.language, config.region));

    let state = Arc::new(EngineState {
        store,
        net,
        tmdb,
        images,
        event_tx,
        active_host: Mutex::new(HostId::TmdbApiPrimary),
        search_cancel: Mutex::new(None),
    });

    while let Ok(cmd) = cmd_rx.recv_async().await {
        match cmd {
            Command::Shutdown => {
                info!("cozi-engine shutting down");
                state.store.checkpoint();
                break;
            }
            Command::SetTmdbApiKey { key } => {
                if let Err(e) = cozi_secrets::set_tmdb_api_key(&key) {
                    warn!(error = %e, "failed to store TMDB key");
                }
            }
            Command::Diagnostics { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    emit_diagnostics(st, request_id).await;
                });
            }
            Command::LoadHome { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_load_home(st, request_id).await;
                });
            }
            Command::Discover { request_id, kind, genre_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let result = match cozi_secrets::get_tmdb_api_key() {
                        Some(key) => st.tmdb.discover_genre(kind, genre_id, &key).await,
                        None => Err(EngineError::InvalidApiKey { provider: "tmdb".into() }),
                    };
                    match result {
                        Ok(mut shelf) => {
                            if let Ok(items) = st.store.save_shelf(&shelf.key, &shelf.title, &shelf.items) {
                                shelf.items = items;
                            }
                            let _ = st.event_tx.send(Event::Discovered { request_id, shelf: Arc::new(shelf) });
                        }
                        Err(error) => { let _ = st.event_tx.send(Event::Error { request_id, error }); }
                    }
                });
            }
            Command::LoadDetails {
                request_id,
                title_id,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_load_details(st, request_id, title_id).await;
                });
            }
            Command::Search { request_id, query } => {
                let st = state.clone();
                handle_search(st, request_id, query).await;
            }
            Command::RequestImage { key, priority: _ } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.images.get_or_fetch(&key).await {
                        Ok(bitmap) => {
                            let _ = st.event_tx.send(Event::ImageReady { key, bitmap });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::ImageFailed { key, error });
                        }
                    }
                });
            }
            Command::SetViewport { visible, near } => {
                let st = state.clone();
                tokio::spawn(async move {
                    for key in visible.into_iter().chain(near.into_iter()) {
                        if let Ok(bitmap) = st.images.get_or_fetch(&key).await {
                            let _ = st.event_tx.send(Event::ImageReady { key, bitmap });
                        }
                    }
                });
            }
        }
    }
}

async fn emit_diagnostics(state: Arc<EngineState>, request_id: RequestId) {
    let stats = match state.store.stats() {
        Ok(s) => s,
        Err(error) => {
            let _ = state.event_tx.send(Event::Error { request_id, error });
            return;
        }
    };
    let host_health = state.net.host_health_snapshot().await;
    let active_tmdb_host = *state.active_host.lock().await;
    let report = DiagnosticsReport {
        sqlite_version: stats.sqlite_version,
        fts5_available: stats.fts5_available,
        tmdb_key_configured: cozi_secrets::get_tmdb_api_key().is_some(),
        configured_providers: cozi_secrets::configured_provider_names(),
        active_tmdb_host,
        host_health,
        cached_titles: stats.cached_titles,
        cached_images: stats.cached_images,
        image_cache_bytes: stats.image_cache_bytes,
    };
    let _ = state
        .event_tx
        .send(Event::Diagnostics { request_id, report });
}

async fn handle_load_home(state: Arc<EngineState>, request_id: RequestId) {
    // 1. Instant cache-first paint from SQLite
    let mut cached_shelves = Vec::new();
    let mut oldest_age = 0u64;
    for key_str in HOME_SHELVES.iter().map(|(key, _, _)| *key)
        .chain(["trakt:movie:trending", "trakt:show:trending"])
    {
        if let Ok(Some((shelf, Freshness::Cached { age_secs }))) =
            state.store.load_shelf(&ShelfKey(key_str.to_string()))
        {
            oldest_age = oldest_age.max(age_secs);
            cached_shelves.push(shelf);
        }
    }
    if !cached_shelves.is_empty() {
        let _ = state.event_tx.send(Event::Home {
            request_id,
            shelves: Arc::from(cached_shelves),
            freshness: Freshness::Cached {
                age_secs: oldest_age,
            },
        });
    }

    // 2. Revalidate from TMDB if API key is configured
    let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: EngineError::InvalidApiKey {
                provider: "tmdb".into(),
            },
        });
        return;
    };

    let mut fresh_shelves: Vec<Shelf> = Vec::with_capacity(HOME_SHELVES.len());
    let mut handles = Vec::with_capacity(HOME_SHELVES.len());

    for (key_str, title, endpoint) in HOME_SHELVES {
        let tmdb = state.tmdb.clone();
        let key = ShelfKey((*key_str).to_string());
        let title = (*title).to_string();
        let endpoint = (*endpoint).to_string();
        let token = api_key.clone();
        handles.push(tokio::spawn(async move {
            tmdb.fetch_shelf(&key, &title, &endpoint, &token).await
        }));
    }

    let mut last_error: Option<EngineError> = None;
    for h in handles {
        match h.await {
            Ok(Ok((mut shelf, host))) => {
                *state.active_host.lock().await = host;
                if let Ok(stored) = state
                    .store
                    .save_shelf(&shelf.key, &shelf.title, &shelf.items)
                {
                    shelf.items = stored;
                }
                fresh_shelves.push(shelf);
            }
            Ok(Err(e)) => last_error = Some(e),
            Err(e) => last_error = Some(EngineError::Network(e.to_string())),
        }
    }

    if !fresh_shelves.is_empty() {
        let _ = state.event_tx.send(Event::Home {
            request_id,
            shelves: Arc::from(fresh_shelves.clone()),
            freshness: Freshness::Fresh,
        });
        if let Some(client_id) = cozi_secrets::get_secret(cozi_secrets::SecretKind::Trakt) {
            let client = cozi_enrichers::EnricherClient::new(state.net.clone());
            let (movies, shows) = tokio::join!(
                client.trakt_trending(MediaKind::Movie, &client_id),
                client.trakt_trending(MediaKind::Series, &client_id),
            );
            let original_count = fresh_shelves.len();
            for (kind, result, key, title) in [
                (MediaKind::Movie, movies, "trakt:movie:trending", "Trending on Trakt · Movies"),
                (MediaKind::Series, shows, "trakt:show:trending", "Trending on Trakt · Series"),
            ] {
                let ids = match result {
                    Ok(ids) => ids,
                    Err(error) => {
                        warn!(%error, "Trakt trending unavailable");
                        continue;
                    }
                };
                // Bound hydration concurrency and preserve the Trakt ranking.
                let mut items = Vec::new();
                for batch in ids.chunks(4) {
                    let mut tasks = Vec::new();
                    for id in batch {
                        let tmdb = state.tmdb.clone();
                        let id = id.clone();
                        let key = api_key.clone();
                        tasks.push(tokio::spawn(async move { tmdb.fetch_summary(&id, kind, &key).await }));
                    }
                    for task in tasks {
                        if let Ok(Ok(item)) = task.await {
                            items.push(item);
                        }
                    }
                }
                let key = ShelfKey(key.into());
                if !items.is_empty() {
                    if let Ok(stored) = state.store.save_shelf(&key, title, &items) {
                        items = stored;
                    }
                    fresh_shelves.push(Shelf { key, title: title.into(), items });
                }
            }
            if fresh_shelves.len() > original_count {
                let _ = state.event_tx.send(Event::Home {
                    request_id,
                    shelves: Arc::from(fresh_shelves),
                    freshness: Freshness::Fresh,
                });
            }
        }
    } else if let Some(error) = last_error {
        let _ = state.event_tx.send(Event::Error { request_id, error });
    }
}

async fn handle_load_details(state: Arc<EngineState>, request_id: RequestId, title_id: TitleId) {
    if let Ok(Some((details, freshness))) = state.store.load_details(title_id) {
        let _ = state.event_tx.send(Event::Details {
            request_id,
            details: Arc::new(details),
            freshness,
        });
    }

    let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
        return;
    };

    let Ok(Some((tmdb_id, kind))) = state.store.get_provider_ref(title_id, ProviderId::Tmdb) else {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: EngineError::NotFound(format!("no TMDB mapping for title {}", title_id.0)),
        });
        return;
    };

    match state.tmdb.fetch_details(&tmdb_id, kind, &api_key).await {
        Ok((mut details, host)) => {
            *state.active_host.lock().await = host;
            details.summary.id = title_id;
            let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
            let _ = state.event_tx.send(Event::Details {
                request_id,
                details: Arc::new(details.clone()),
                freshness: Freshness::Fresh,
            });
            let client = cozi_enrichers::EnricherClient::new(state.net.clone());
            if let (Some(imdb_id), Some(key)) = (
                details.summary.provider_ids.get(&ProviderId::Imdb),
                cozi_secrets::get_secret(cozi_secrets::SecretKind::Omdb),
            ) {
                if let Ok(Ok(ratings)) = tokio::time::timeout(
                    Duration::from_secs(6), client.fetch_omdb_ratings(imdb_id, &key)
                ).await {
                    if let Some(value) = ratings.imdb_rating {
                        details.external_ratings.push(("IMDb".into(), value));
                    }
                    if let Some(value) = ratings.rotten_tomatoes {
                        details.external_ratings.push(("Rotten Tomatoes".into(), value));
                    }
                    if let Some(value) = ratings.metacritic {
                        details.external_ratings.push(("Metacritic".into(), value));
                    }
                    if !details.external_ratings.is_empty() {
                        let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                        let _ = state.event_tx.send(Event::Details {
                            request_id, details: Arc::new(details.clone()), freshness: Freshness::Fresh,
                        });
                    }
                }
            }
            if let (Some(tmdb_id), Some(key)) = (
                details.summary.provider_ids.get(&ProviderId::Tmdb),
                cozi_secrets::get_secret(cozi_secrets::SecretKind::Mdblist),
            ) {
                if let Ok(Ok(ratings)) = tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_mdblist_ratings(tmdb_id, details.summary.kind, &key),
                ).await {
                    for (source, value) in ratings {
                        if value.is_finite() && !details.external_ratings.iter().any(|(name, _)| name.eq_ignore_ascii_case(&source)) {
                            details.external_ratings.push((source, value.to_string()));
                        }
                    }
                    if !details.external_ratings.is_empty() {
                        let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                        let _ = state.event_tx.send(Event::Details {
                            request_id, details: Arc::new(details), freshness: Freshness::Fresh,
                        });
                    }
                }
            }
        }
        Err(error) => {
            let _ = state.event_tx.send(Event::Error { request_id, error });
        }
    }
}

async fn handle_search(state: Arc<EngineState>, request_id: RequestId, query: String) {
    // 1. Cancel any prior debounced network search even if the new query is short/empty
    {
        let mut guard = state.search_cancel.lock().await;
        if let Some(prev) = guard.take() {
            prev.cancel();
        }
    }

    // 2. Instant local FTS5 results (<10ms)
    if let Ok(local_hits) = state.store.search_local_fts(&query, 20) {
        let _ = state.event_tx.send(Event::SearchResults {
            request_id,
            hits: Arc::from(local_hits),
            source: LocalOrNetwork::LocalFts,
        });
    }

    if query.trim().len() < 2 {
        return;
    }

    // 3. Schedule debounced network search
    let token = CancellationToken::new();
    {
        let mut guard = state.search_cancel.lock().await;
        if let Some(prev) = guard.replace(token.clone()) {
            prev.cancel();
        }
    }

    tokio::spawn(async move {
        tokio::select! {
            _ = token.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }

        let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
            return;
        };

        tokio::select! {
            _ = token.cancelled() => {},
            res = state.tmdb.search_multi(&query, &api_key) => {
                match res {
                    Ok((mut hits, host)) => {
                        *state.active_host.lock().await = host;
                        for hit in &mut hits {
                            if let Ok(id) = state.store.upsert_title(hit) {
                                hit.id = id;
                            }
                        }
                        let _ = state.event_tx.send(Event::SearchResults {
                            request_id,
                            hits: Arc::from(hits),
                            source: LocalOrNetwork::Network,
                        });
                    }
                    Err(error) => {
                        let _ = state.event_tx.send(Event::Error { request_id, error });
                    }
                }
            }
        }
    });
}
