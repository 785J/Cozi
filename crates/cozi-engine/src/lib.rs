//! Tokio-backed OTT metadata & image engine with command/event flume channels.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use cozi_core::{
    AnimeMediaType, Command, DiagnosticsReport, EngineConfig, EngineError, Event, ExternalRating,
    Freshness, HostId, LocalOrNetwork, MediaKind, OnboardingPrefetchStep, OnboardingProfile,
    ProviderId, RequestId, Shelf, ShelfKey, TitleId, WatchProviderSummary,
};
use cozi_images::ImagePipeline;
use cozi_network::NetClient;
use cozi_storage::{StoragePaths, Store, now_unix};
use cozi_tmdb::TmdbClient;
use flume::{Receiver, Sender};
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
    tvdb: Arc<cozi_enrichers::TvdbClient>,
    images: Arc<ImagePipeline>,
    event_tx: Sender<Event>,
    active_host: Mutex<HostId>,
    search_cancel: Mutex<Option<CancellationToken>>,
    onboarding_prefetch_cancel: Mutex<Option<CancellationToken>>,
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
    let tvdb = Arc::new(cozi_enrichers::TvdbClient::new(net.clone()));

    let state = Arc::new(EngineState {
        store,
        net,
        tmdb,
        tvdb,
        images,
        event_tx,
        active_host: Mutex::new(HostId::TmdbApiPrimary),
        search_cancel: Mutex::new(None),
        onboarding_prefetch_cancel: Mutex::new(None),
    });

    let anime_sync_state = state.clone();
    tokio::spawn(async move {
        loop {
            sync_fribb_dataset(anime_sync_state.clone()).await;
            tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
        }
    });

    while let Ok(cmd) = cmd_rx.recv_async().await {
        match cmd {
            Command::Shutdown => {
                info!("cozi-engine shutting down");
                state.store.checkpoint();
                break;
            }
            Command::SetTmdbApiKey { request_id, key } => {
                match cozi_secrets::set_tmdb_api_key(&key) {
                    Ok(()) => {
                        let _ = state.event_tx.send(Event::TmdbApiKeySaved { request_id });
                    }
                    Err(error) => {
                        warn!(%error, "failed to store TMDB key");
                        let _ = state.event_tx.send(Event::Error { request_id, error });
                    }
                }
            }
            Command::SetServiceSecret {
                request_id,
                env_name,
                value,
            } => match cozi_secrets::set_secret_from_env_name(&env_name, &value) {
                Ok(()) => {
                    let _ = state.event_tx.send(Event::ServiceSecretSaved {
                        request_id,
                        env_name,
                    });
                }
                Err(error) => {
                    warn!(%error, env_name, "failed to store provider credential");
                    let _ = state.event_tx.send(Event::Error { request_id, error });
                }
            },
            Command::ClearCache { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.images.clear_cache().await {
                        Ok(()) => {
                            let _ = st.event_tx.send(Event::CacheCleared { request_id });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::DeleteUserData { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.store.clear_user_data() {
                        Ok(()) => {
                            let _ = st.event_tx.send(Event::UserDataDeleted { request_id });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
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
            Command::LoadOnboardingProfile { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.store.load_onboarding_profile() {
                        Ok(profile) => {
                            let _ = st.event_tx.send(Event::OnboardingProfileLoaded {
                                request_id,
                                profile,
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::SaveOnboardingProfile {
                request_id,
                profile,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.store.save_onboarding_profile(&profile) {
                        Ok(()) => {
                            let _ = st.event_tx.send(Event::OnboardingProfileSaved {
                                request_id,
                                completed: profile.completed,
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::FinishOnboarding {
                request_id,
                profile,
                seeds,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    match st.store.finish_onboarding(&profile, &seeds) {
                        Ok(()) => {
                            let _ = st.event_tx.send(Event::OnboardingProfileSaved {
                                request_id,
                                completed: true,
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::PrefetchOnboarding {
                request_id,
                profile,
                step,
            } => {
                let st = state.clone();
                let cancellation = CancellationToken::new();
                if let Some(previous) = st
                    .onboarding_prefetch_cancel
                    .lock()
                    .await
                    .replace(cancellation.clone())
                {
                    previous.cancel();
                }
                tokio::spawn(async move {
                    handle_prefetch_onboarding(st, request_id, profile, step, cancellation).await;
                });
            }
            Command::SearchOnboardingPeople {
                request_id,
                query,
                language,
                country,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let result = match cozi_secrets::get_tmdb_api_key() {
                        Some(key) => {
                            st.tmdb
                                .search_onboarding_people(&query, &language, &country, &key)
                                .await
                        }
                        None => Err(EngineError::InvalidApiKey {
                            provider: "tmdb".into(),
                        }),
                    };
                    match result {
                        Ok((people, _)) => {
                            let _ = st.event_tx.send(Event::OnboardingPeopleSearchResults {
                                request_id,
                                people: Arc::from(people),
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::LoadWatchProviders { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_load_watch_providers(st, request_id).await;
                });
            }
            Command::LoadProviderCatalog {
                request_id,
                provider_id,
                provider_name,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_load_provider_catalog(st, request_id, provider_id, provider_name).await;
                });
            }
            Command::Discover {
                request_id,
                kind,
                genre_id,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let result = match cozi_secrets::get_tmdb_api_key() {
                        Some(key) => st.tmdb.discover_genre(kind, genre_id, &key).await,
                        None => Err(EngineError::InvalidApiKey {
                            provider: "tmdb".into(),
                        }),
                    };
                    match result {
                        Ok(mut shelf) => {
                            if let Ok(items) =
                                st.store.save_shelf(&shelf.key, &shelf.title, &shelf.items)
                            {
                                shelf.items = items;
                            }
                            let _ = st.event_tx.send(Event::Discovered {
                                request_id,
                                shelf: Arc::new(shelf),
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::LoadGenres { request_id, kind } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let result = match cozi_secrets::get_tmdb_api_key() {
                        Some(key) => st.tmdb.fetch_genres(kind, &key).await,
                        None => Err(EngineError::InvalidApiKey {
                            provider: "tmdb".into(),
                        }),
                    };
                    match result {
                        Ok(genres) => {
                            let _ = st.event_tx.send(Event::GenresLoaded {
                                request_id,
                                kind,
                                genres: Arc::from(genres),
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::LoadAnimeGenres { request_id } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let client = cozi_enrichers::EnricherClient::new(st.net.clone());
                    match client.fetch_anilist_genres().await {
                        Ok(genres) => {
                            let _ = st.event_tx.send(Event::AnimeGenresLoaded {
                                request_id,
                                genres: Arc::from(genres),
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::LoadAnimeCatalog { request_id, genre } => {
                let st = state.clone();
                tokio::spawn(async move {
                    let keys = cozi_enrichers::anilist_catalog_shelf_keys(genre.as_deref());
                    let mut cached_shelves = Vec::new();
                    let mut oldest_age = 0;
                    for key in &keys {
                        if let Ok(Some((shelf, Freshness::Cached { age_secs }))) =
                            st.store.load_shelf(key)
                        {
                            oldest_age = oldest_age.max(age_secs);
                            cached_shelves.push(shelf);
                        }
                    }
                    if !cached_shelves.is_empty() {
                        let _ = st.event_tx.send(Event::AnimeCatalogLoaded {
                            request_id,
                            genre: genre.clone(),
                            shelves: Arc::from(cached_shelves),
                            freshness: Freshness::Cached {
                                age_secs: oldest_age,
                            },
                        });
                    }

                    let client = cozi_enrichers::EnricherClient::new(st.net.clone());
                    match client.fetch_anilist_catalog(genre.as_deref()).await {
                        Ok(mut shelves) => {
                            for shelf in &mut shelves {
                                if let Ok(items) =
                                    st.store.save_shelf(&shelf.key, &shelf.title, &shelf.items)
                                {
                                    shelf.items = items;
                                }
                            }
                            let _ = st.event_tx.send(Event::AnimeCatalogLoaded {
                                request_id,
                                genre,
                                shelves: Arc::from(shelves),
                                freshness: Freshness::Fresh,
                            });
                        }
                        Err(error) => {
                            let _ = st.event_tx.send(Event::Error { request_id, error });
                        }
                    }
                });
            }
            Command::LoadDetails {
                request_id,
                title_id,
                include_external_ratings,
            } => {
                let st = state.clone();
                tokio::spawn(async move {
                    handle_load_details(st, request_id, title_id, include_external_ratings).await;
                });
            }
            Command::Search { request_id, query } => {
                let st = state.clone();
                handle_search(st, request_id, query).await;
            }
            Command::LoadRecentSearches { request_id } => {
                match state.store.load_recent_searches() {
                    Ok(searches) => {
                        let _ = state.event_tx.send(Event::RecentSearchesLoaded {
                            request_id,
                            searches: Arc::from(searches),
                        });
                    }
                    Err(error) => {
                        let _ = state.event_tx.send(Event::Error { request_id, error });
                    }
                }
            }
            Command::RecordRecentSearch { request_id, query } => {
                match state.store.record_recent_search(&query) {
                    Ok(searches) => {
                        let _ = state.event_tx.send(Event::RecentSearchesChanged {
                            request_id,
                            searches: Arc::from(searches),
                        });
                    }
                    Err(error) => {
                        let _ = state.event_tx.send(Event::Error { request_id, error });
                    }
                }
            }
            Command::ClearRecentSearches { request_id } => {
                match state.store.clear_recent_searches() {
                    Ok(searches) => {
                        let _ = state.event_tx.send(Event::RecentSearchesChanged {
                            request_id,
                            searches: Arc::from(searches),
                        });
                    }
                    Err(error) => {
                        let _ = state.event_tx.send(Event::Error { request_id, error });
                    }
                }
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

async fn sync_fribb_dataset(state: Arc<EngineState>) {
    const SOURCE: &str = "fribb-anime-lists";
    const REFRESH_SECS: i64 = 7 * 24 * 60 * 60;
    let previous = match state.store.anime_dataset_state(SOURCE) {
        Ok(previous) => previous,
        Err(error) => {
            warn!(%error, "could not read Fribb sync state");
            return;
        }
    };
    let (etag, synced_at) = previous
        .map(|(etag, synced_at)| (etag, synced_at))
        .unwrap_or((None, 0));
    if now_unix() - synced_at < REFRESH_SECS {
        return;
    }

    let client = cozi_enrichers::EnricherClient::new(state.net.clone());
    match tokio::time::timeout(
        Duration::from_secs(45),
        client.fetch_fribb_dataset(etag.as_deref()),
    )
    .await
    {
        Ok(Ok(dataset)) if dataset.not_modified => {
            if let Err(error) = state.store.set_anime_dataset_state(
                SOURCE,
                dataset.etag.as_deref().or(etag.as_deref()),
                now_unix(),
            ) {
                warn!(%error, "could not update Fribb dataset check time");
            }
            info!("Fribb anime ID map is current");
        }
        Ok(Ok(dataset)) => {
            if dataset.mappings.is_empty() {
                warn!("Fribb dataset contained no ID mappings; preserving cached map");
                return;
            }
            if let Err(error) = state.store.replace_anime_id_map_and_state(
                &dataset.mappings,
                SOURCE,
                dataset.etag.as_deref(),
                now_unix(),
            ) {
                warn!(%error, "could not atomically replace Fribb ID map and sync state");
                return;
            }
            info!(count = dataset.mappings.len(), "synced Fribb anime IDs");
        }
        Ok(Err(error)) => warn!(%error, "Fribb dataset sync failed; keeping cached ID map"),
        Err(_) => warn!("Fribb dataset sync timed out; keeping cached ID map"),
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
        configured_secrets: cozi_secrets::configured_secret_env_names(),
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

async fn handle_prefetch_onboarding(
    state: Arc<EngineState>,
    request_id: RequestId,
    profile: OnboardingProfile,
    step: OnboardingPrefetchStep,
    cancellation: CancellationToken,
) {
    tokio::select! {
        _ = cancellation.cancelled() => return,
        _ = tokio::time::sleep(Duration::from_millis(300)) => {}
    }
    let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: EngineError::InvalidApiKey {
                provider: "tmdb".into(),
            },
        });
        return;
    };
    let result = match step {
        OnboardingPrefetchStep::People => state
            .tmdb
            .discover_onboarding_people(&profile, &api_key)
            .await
            .map(|(people, _)| Event::OnboardingPeopleLoaded {
                request_id,
                people: Arc::from(people),
            }),
        OnboardingPrefetchStep::Titles => state
            .tmdb
            .discover_onboarding_titles(&profile, &api_key)
            .await
            .map(|(titles, _)| Event::OnboardingTitlesLoaded {
                request_id,
                titles: Arc::from(titles),
            }),
    };
    if cancellation.is_cancelled() {
        return;
    }
    match result {
        Ok(event) => {
            let _ = state.event_tx.send(event);
        }
        Err(error) => {
            let _ = state.event_tx.send(Event::Error { request_id, error });
        }
    }
}

async fn handle_load_watch_providers(state: Arc<EngineState>, request_id: RequestId) {
    let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: EngineError::InvalidApiKey {
                provider: "tmdb".into(),
            },
        });
        return;
    };

    let (movies, series) = tokio::join!(
        state.tmdb.fetch_watch_providers(MediaKind::Movie, &api_key),
        state
            .tmdb
            .fetch_watch_providers(MediaKind::Series, &api_key),
    );
    let mut merged = HashMap::<u32, WatchProviderSummary>::new();
    let mut last_error = None;
    for result in [movies, series] {
        match result {
            Ok((providers, host)) => {
                *state.active_host.lock().await = host;
                for provider in providers {
                    merged
                        .entry(provider.id)
                        .and_modify(|existing| {
                            existing.display_priority =
                                existing.display_priority.min(provider.display_priority);
                            if existing.logo_path.is_none() {
                                existing.logo_path = provider.logo_path.clone();
                            }
                        })
                        .or_insert(provider);
                }
            }
            Err(error) => last_error = Some(error),
        }
    }

    let mut providers = merged.into_values().collect::<Vec<_>>();
    providers.sort_by(|left, right| {
        left.display_priority
            .cmp(&right.display_priority)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    if providers.is_empty() {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: last_error.unwrap_or_else(|| {
                EngineError::NotFound("TMDB returned no watch providers for this region".into())
            }),
        });
        return;
    }

    let _ = state.event_tx.send(Event::WatchProvidersLoaded {
        request_id,
        providers: Arc::from(providers),
    });
}

async fn handle_load_provider_catalog(
    state: Arc<EngineState>,
    request_id: RequestId,
    provider_id: u32,
    provider_name: String,
) {
    let keys = [
        ShelfKey(format!("tmdb:provider:{provider_id}:movie")),
        ShelfKey(format!("tmdb:provider:{provider_id}:tv")),
    ];
    let mut cached_shelves = Vec::new();
    let mut oldest_age = 0u64;
    for key in &keys {
        if let Ok(Some((shelf, Freshness::Cached { age_secs }))) = state.store.load_shelf(key) {
            oldest_age = oldest_age.max(age_secs);
            cached_shelves.push(shelf);
        }
    }
    if !cached_shelves.is_empty() {
        let _ = state.event_tx.send(Event::ProviderCatalogLoaded {
            request_id,
            provider_id,
            shelves: Arc::from(cached_shelves),
            freshness: Freshness::Cached {
                age_secs: oldest_age,
            },
        });
    }

    let Some(api_key) = cozi_secrets::get_tmdb_api_key() else {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: EngineError::InvalidApiKey {
                provider: "tmdb".into(),
            },
        });
        return;
    };
    let (movies, series) = tokio::join!(
        state
            .tmdb
            .discover_watch_provider(MediaKind::Movie, provider_id, &provider_name, &api_key,),
        state.tmdb.discover_watch_provider(
            MediaKind::Series,
            provider_id,
            &provider_name,
            &api_key,
        ),
    );

    let mut shelves = Vec::new();
    let mut last_error = None;
    for result in [movies, series] {
        match result {
            Ok((mut shelf, host)) => {
                *state.active_host.lock().await = host;
                if let Ok(items) = state
                    .store
                    .save_shelf(&shelf.key, &shelf.title, &shelf.items)
                {
                    shelf.items = items;
                }
                if !shelf.items.is_empty() {
                    shelves.push(shelf);
                }
            }
            Err(error) => last_error = Some(error),
        }
    }

    if shelves.is_empty() {
        let _ = state.event_tx.send(Event::Error {
            request_id,
            error: last_error.unwrap_or_else(|| {
                EngineError::NotFound(format!("no TMDB titles found for {provider_name}"))
            }),
        });
        return;
    }
    let _ = state.event_tx.send(Event::ProviderCatalogLoaded {
        request_id,
        provider_id,
        shelves: Arc::from(shelves),
        freshness: Freshness::Fresh,
    });
}

async fn handle_load_home(state: Arc<EngineState>, request_id: RequestId) {
    // 1. Instant cache-first paint from SQLite
    let mut cached_shelves = Vec::new();
    let mut oldest_age = 0u64;
    for key_str in HOME_SHELVES.iter().map(|(key, _, _)| *key) {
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
            shelves: Arc::from(fresh_shelves),
            freshness: Freshness::Fresh,
        });
    } else if let Some(error) = last_error {
        let _ = state.event_tx.send(Event::Error { request_id, error });
    }
}

async fn handle_load_details(
    state: Arc<EngineState>,
    request_id: RequestId,
    title_id: TitleId,
    include_external_ratings: bool,
) {
    if let Ok(Some((details, freshness))) = state.store.load_details(title_id) {
        let _ = state.event_tx.send(Event::Details {
            request_id,
            details: Arc::new(details),
            freshness,
        });
    }

    if let Ok(Some((anilist_id, _))) = state.store.get_provider_ref(title_id, ProviderId::AniList)
        && let Ok(anilist_id) = anilist_id.parse::<u64>()
    {
        let client = cozi_enrichers::EnricherClient::new(state.net.clone());
        match client.fetch_anilist_metadata_by_id(anilist_id).await {
            Ok(metadata) => {
                let year = metadata.year;
                let mut provider_ids = HashMap::new();
                provider_ids.insert(ProviderId::AniList, anilist_id.to_string());
                let mut field_sources = HashMap::new();
                for field in ["summary", "genres", "anime_metadata"] {
                    field_sources.insert(field.to_string(), ProviderId::AniList);
                }
                let summary = cozi_core::TitleSummary {
                    id: title_id,
                    kind: MediaKind::Series,
                    title: metadata.title.clone(),
                    original_title: None,
                    year,
                    release_date: year.map(|year| format!("{year:04}")),
                    overview: metadata.synopsis.clone().unwrap_or_default(),
                    vote_average: metadata.score.map(|score| score / 10.0),
                    popularity: None,
                    poster_path: None,
                    backdrop_path: None,
                    primary_provider: ProviderId::AniList,
                    provider_ids,
                };
                let details = cozi_core::TitleDetails {
                    summary,
                    runtime_min: None,
                    genres: metadata.genres.clone(),
                    tagline: None,
                    status: metadata.status.clone(),
                    credits: Vec::new(),
                    seasons_count: None,
                    episodes: Vec::new(),
                    logo_path: None,
                    logo_provider: None,
                    external_ratings: Vec::new(),
                    videos: Vec::new(),
                    recommendations: Vec::new(),
                    watch_providers: Vec::new(),
                    anime_metadata: Some(metadata),
                    anime_episode_mappings: Vec::new(),
                    next_episode: None,
                    next_air_date: None,
                    field_sources,
                };
                let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                let _ = state.event_tx.send(Event::Details {
                    request_id,
                    details: Arc::new(details),
                    freshness: Freshness::Fresh,
                });
            }
            Err(error) => {
                let _ = state.event_tx.send(Event::Error { request_id, error });
            }
        }
        return;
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
            for recommendation in &mut details.recommendations {
                if let Ok(recommendation_id) = state.store.upsert_title(recommendation) {
                    recommendation.id = recommendation_id;
                }
            }
            let _ = state.store.upsert_title(&details.summary);
            let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
            let _ = state.event_tx.send(Event::Details {
                request_id,
                details: Arc::new(details.clone()),
                freshness: Freshness::Fresh,
            });
            let client = cozi_enrichers::EnricherClient::new(state.net.clone());
            if details.summary.kind == MediaKind::Series
                && let Some(imdb_id) = details.summary.provider_ids.get(&ProviderId::Imdb).cloned()
            {
                match tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_tvmaze_schedule(&imdb_id),
                )
                .await
                {
                    Ok(Ok(schedule)) => {
                        if let Some(tvmaze_id) = schedule.tvmaze_id {
                            details
                                .summary
                                .provider_ids
                                .insert(ProviderId::Tvmaze, tvmaze_id);
                        }
                        if !details.summary.provider_ids.contains_key(&ProviderId::Tvdb)
                            && let Some(tvdb_id) = schedule.tvdb_id
                        {
                            details
                                .summary
                                .provider_ids
                                .insert(ProviderId::Tvdb, tvdb_id);
                        }
                        if let Some(next_episode) = schedule.next_episode {
                            details.next_air_date = next_episode.air_date.clone();
                            details.next_episode = Some(next_episode);
                            details
                                .field_sources
                                .insert("next_episode".into(), ProviderId::Tvmaze);
                            details
                                .field_sources
                                .insert("next_air_date".into(), ProviderId::Tvmaze);
                        }
                        if details
                            .summary
                            .provider_ids
                            .contains_key(&ProviderId::Tvmaze)
                            || details.next_episode.is_some()
                        {
                            let _ = state.store.upsert_title(&details.summary);
                            let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                            let _ = state.event_tx.send(Event::Details {
                                request_id,
                                details: Arc::new(details.clone()),
                                freshness: Freshness::Fresh,
                            });
                        }
                    }
                    Ok(Err(error)) => warn!(%error, "TVmaze schedule unavailable"),
                    Err(_) => warn!("TVmaze schedule lookup timed out"),
                }
            }

            let anime_media_type = if details.summary.kind == MediaKind::Movie {
                AnimeMediaType::Movie
            } else {
                AnimeMediaType::Series
            };
            let anime_mapping = details
                .summary
                .provider_ids
                .get(&ProviderId::Tmdb)
                .and_then(|id| id.parse::<u64>().ok())
                .and_then(|tmdb_id| {
                    state
                        .store
                        .anime_id_for_tmdb(tmdb_id, anime_media_type)
                        .ok()
                        .flatten()
                });
            if let Some(anilist_id) = anime_mapping {
                let anime_result = tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_anilist_metadata_by_id(anilist_id),
                )
                .await;
                let anime = match anime_result {
                    Ok(Ok(anime)) => Some(anime),
                    Ok(Err(error)) => {
                        warn!(%error, "AniList metadata unavailable; trying Kitsu fallback");
                        match tokio::time::timeout(
                            Duration::from_secs(6),
                            client.fetch_kitsu_metadata(&details.summary.title),
                        )
                        .await
                        {
                            Ok(Ok(anime)) => Some(anime),
                            Ok(Err(error)) => {
                                warn!(%error, "Kitsu anime metadata unavailable");
                                None
                            }
                            Err(_) => {
                                warn!("Kitsu metadata lookup timed out");
                                None
                            }
                        }
                    }
                    Err(_) => {
                        warn!("AniList metadata lookup timed out; trying Kitsu fallback");
                        match tokio::time::timeout(
                            Duration::from_secs(6),
                            client.fetch_kitsu_metadata(&details.summary.title),
                        )
                        .await
                        {
                            Ok(Ok(anime)) => Some(anime),
                            Ok(Err(error)) => {
                                warn!(%error, "Kitsu anime metadata unavailable");
                                None
                            }
                            Err(_) => {
                                warn!("Kitsu metadata lookup timed out");
                                None
                            }
                        }
                    }
                };
                if let Some(anime) = anime {
                    details
                        .summary
                        .provider_ids
                        .insert(anime.provider, anime.external_id.clone());
                    details
                        .field_sources
                        .insert("anime_metadata".into(), anime.provider);
                    details.anime_metadata = Some(anime);
                    let _ = state.store.upsert_title(&details.summary);
                    let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                    let _ = state.event_tx.send(Event::Details {
                        request_id,
                        details: Arc::new(details.clone()),
                        freshness: Freshness::Fresh,
                    });
                }
            }

            if let (Some(anime), Some(tmdb_id)) = (
                details.anime_metadata.as_ref(),
                details
                    .summary
                    .provider_ids
                    .get(&ProviderId::Tmdb)
                    .and_then(|id| id.parse::<u64>().ok()),
            ) && anime.provider == ProviderId::AniList
                && let Ok(anilist_id) = anime.external_id.parse::<u64>()
                && state
                    .store
                    .anime_id_mappings(anilist_id)
                    .ok()
                    .is_some_and(|mappings| {
                        mappings.iter().any(|mapping| {
                            mapping.verified
                                && mapping.media_type == Some(cozi_core::AnimeMediaType::Series)
                                && mapping.tmdb_id == Some(tmdb_id)
                        })
                    })
            {
                let cached = state
                    .store
                    .load_anime_episode_cache(anilist_id)
                    .ok()
                    .flatten()
                    .and_then(|payload| {
                        serde_json::from_str::<Vec<cozi_core::AnimeEpisodeMapping>>(&payload).ok()
                    });
                let episode_mappings = if let Some(cached) = cached {
                    cached
                } else {
                    match tokio::time::timeout(
                        Duration::from_secs(8),
                        client.fetch_anizip_episodes(anilist_id, tmdb_id),
                    )
                    .await
                    {
                        Ok(Ok(mappings)) => {
                            if !mappings.is_empty()
                                && let Ok(payload) = serde_json::to_string(&mappings)
                                && let Err(error) = state.store.save_anime_episode_cache(
                                    anilist_id,
                                    &payload,
                                    7 * 24 * 3600,
                                )
                            {
                                warn!(%error, "could not cache ani.zip episode mappings");
                            }
                            mappings
                        }
                        Ok(Err(error)) => {
                            warn!(%error, "ani.zip episode mappings unavailable");
                            Vec::new()
                        }
                        Err(_) => {
                            warn!("ani.zip episode lookup timed out");
                            Vec::new()
                        }
                    }
                };
                if !episode_mappings.is_empty() {
                    details.anime_episode_mappings = episode_mappings;
                    details
                        .field_sources
                        .insert("anime_episode_mappings".into(), ProviderId::AniZip);
                    let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                    let _ = state.event_tx.send(Event::Details {
                        request_id,
                        details: Arc::new(details.clone()),
                        freshness: Freshness::Fresh,
                    });
                }
            }

            if details.summary.kind == MediaKind::Series
                && let (Some(tvdb_id), Some(key)) = (
                    details.summary.provider_ids.get(&ProviderId::Tvdb).cloned(),
                    cozi_secrets::get_secret(cozi_secrets::SecretKind::Tvdb),
                )
            {
                match tokio::time::timeout(
                    Duration::from_secs(12),
                    state.tvdb.fetch_episodes(&tvdb_id, &key, None),
                )
                .await
                {
                    Ok(Ok(episodes)) if !episodes.is_empty() => {
                        details.episodes = episodes;
                        details
                            .field_sources
                            .insert("episodes".into(), ProviderId::Tvdb);
                        let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                        let _ = state.event_tx.send(Event::Details {
                            request_id,
                            details: Arc::new(details.clone()),
                            freshness: Freshness::Fresh,
                        });
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => warn!(%error, "TVDB episode ordering unavailable"),
                    Err(_) => warn!("TVDB episode lookup timed out"),
                }
            }

            if details.logo_path.is_none()
                && let Some(key) = cozi_secrets::get_secret(cozi_secrets::SecretKind::Fanart)
            {
                let fanart_id = match details.summary.kind {
                    MediaKind::Movie => details.summary.provider_ids.get(&ProviderId::Tmdb),
                    MediaKind::Series => details.summary.provider_ids.get(&ProviderId::Tvdb),
                    _ => None,
                }
                .cloned();
                if let Some(provider_id) = fanart_id {
                    match tokio::time::timeout(
                        Duration::from_secs(5),
                        client.fetch_fanart_logo(&provider_id, details.summary.kind, &key),
                    )
                    .await
                    {
                        Ok(Ok(Some(logo_url))) => {
                            details.logo_path = Some(logo_url);
                            details.logo_provider = Some(ProviderId::Fanart);
                            details
                                .field_sources
                                .insert("logo_path".into(), ProviderId::Fanart);
                            let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                            let _ = state.event_tx.send(Event::Details {
                                request_id,
                                details: Arc::new(details.clone()),
                                freshness: Freshness::Fresh,
                            });
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err(error)) => warn!(%error, "Fanart logo unavailable"),
                        Err(_) => warn!("Fanart logo lookup timed out"),
                    }
                }
            }

            let mdblist_result = if include_external_ratings
                && let (Some(tmdb_id), Some(key)) = (
                    details.summary.provider_ids.get(&ProviderId::Tmdb),
                    cozi_secrets::get_secret(cozi_secrets::SecretKind::Mdblist),
                ) {
                tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_mdblist_ratings(tmdb_id, details.summary.kind, &key),
                )
                .await
                .ok()
                .and_then(std::result::Result::ok)
            } else {
                None
            };

            if let Some(ratings) = mdblist_result {
                details.external_ratings = ratings
                    .into_iter()
                    .filter(|(_, value)| value.is_finite())
                    .map(|(name, value)| ExternalRating {
                        provider: Some(ProviderId::Mdblist),
                        name,
                        value: value.to_string(),
                    })
                    .collect();
                if !details.external_ratings.is_empty() {
                    details
                        .field_sources
                        .insert("external_ratings".into(), ProviderId::Mdblist);
                }
            }

            if include_external_ratings
                && details.external_ratings.is_empty()
                && let (Some(imdb_id), Some(key)) = (
                    details.summary.provider_ids.get(&ProviderId::Imdb),
                    cozi_secrets::get_secret(cozi_secrets::SecretKind::Omdb),
                )
                && let Ok(Ok(ratings)) = tokio::time::timeout(
                    Duration::from_secs(6),
                    client.fetch_omdb_ratings(imdb_id, &key),
                )
                .await
            {
                details.external_ratings = [
                    ratings.imdb_rating.map(|value| ("IMDb", value)),
                    ratings
                        .rotten_tomatoes
                        .map(|value| ("Rotten Tomatoes", value)),
                    ratings.metacritic.map(|value| ("Metacritic", value)),
                ]
                .into_iter()
                .flatten()
                .map(|(name, value)| ExternalRating {
                    provider: Some(ProviderId::Omdb),
                    name: name.into(),
                    value,
                })
                .collect();
                if !details.external_ratings.is_empty() {
                    details
                        .field_sources
                        .insert("external_ratings".into(), ProviderId::Omdb);
                }
            }

            if !details.external_ratings.is_empty() {
                let _ = state.store.save_details(title_id, &details, 7 * 24 * 3600);
                let _ = state.event_tx.send(Event::Details {
                    request_id,
                    details: Arc::new(details),
                    freshness: Freshness::Fresh,
                });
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
