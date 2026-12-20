use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cozi_core::{
    Command, Event, Freshness, Genre, ImageKey, ImageKind, MediaKind, OnboardingContentType,
    OnboardingMediaId, OnboardingPerson, OnboardingPrefetchStep, OnboardingProfile,
    OnboardingTitle, RequestId, Shelf, TitleDetails, TitleId, TitleSummary, WatchProviderSummary,
};
use cozi_engine::{Engine, EngineHandle};
use cozi_ui::*;
use slint::{Image, Model, VecModel};

use super::images::ImageCache;
use super::pages;
use super::preferences::{AppPreferences, ImageQuality, PreferencesStore, ThemePreference};
use super::state::HomeState;
use super::window;

pub(super) const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(75);
pub(super) const HERO_INTERVAL: Duration = Duration::from_secs(8);
pub(super) const HERO_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const HERO_RETRY_LIMIT: u8 = 5;
const HERO_CROSSFADE_DURATION: Duration = Duration::from_millis(750);

pub(super) fn connect_callbacks(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let controller_for_page = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_page_selected(move |page| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_page.borrow_mut();
        controller.active_page = page.to_string();
        if page.to_string() == "Anime" {
            controller.request_anime_genres();
            if controller.anime_shelves.is_empty()
                && controller.anime_base_catalog_request.is_none()
            {
                controller.request_anime_catalog(None);
            }
        } else if let Some(kind) = controller.kind_for_page() {
            controller.request_genres(kind);
        }
        controller.sync(&ui);
    });

    let provider_controller = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_watch_provider_selected(move |provider_id| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Ok(provider_id) = u32::try_from(provider_id) else {
            return;
        };
        let mut controller = provider_controller.borrow_mut();
        controller.select_watch_provider(provider_id);
        controller.sync(&ui);
    });

    let controller_for_genre = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_genre_selected(move |genre| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_genre.borrow_mut();
        controller.select_genre(&genre);
        controller.sync(&ui);
    });

    pages::search::connect_callbacks(ui, controller);

    let controller_for_refresh = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_refresh_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_refresh.borrow_mut();
        controller.refresh_home();
        controller.sync(&ui);
    });

    let controller_for_refresh_all = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_refresh_all_requested(move || {
        let confirmed = rfd::MessageDialog::new()
            .set_title("Refresh all downloaded data?")
            .set_description("Cozi will clear downloaded catalogs and artwork, then reload the home catalog. Your profile and library will remain untouched.")
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if !matches!(confirmed, rfd::MessageDialogResult::Yes) {
            return;
        }
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_refresh_all.borrow_mut();
        controller.clear_cache();
        controller.toast_message = Some("Refreshing downloaded data…".into());
        controller.sync(&ui);
    });

    pages::details::connect_callbacks(ui, controller);

    pages::settings::connect_callbacks(ui, controller);

    let weak = ui.as_weak();
    ui.on_minimize_requested(move || {
        window::with_native_window(&weak, "minimize", |window| window.set_minimized(true));
    });

    let weak = ui.as_weak();
    ui.on_maximize_requested(move || {
        if let Some(ui) = weak.upgrade() {
            let maximized = !ui.window().is_maximized();
            ui.window().set_maximized(maximized);
            ui.set_window_maximized(maximized);
        }
    });

    let weak = ui.as_weak();
    ui.on_close_requested(move || {
        window::with_native_window(&weak, "close", |window| window.set_visible(false));
        if let Err(error) = slint::quit_event_loop() {
            tracing::error!(%error, "failed to quit Slint event loop");
        }
    });

    pages::onboarding::connect_callbacks(ui, controller);
}

pub(super) struct AppState {
    pub(super) home: HomeState,
    pub(super) home_request: Option<RequestId>,
    pub(super) watch_providers: Vec<WatchProviderSummary>,
    pub(super) watch_providers_request: Option<RequestId>,
    pub(super) watch_provider_model: Option<Rc<VecModel<WatchProviderModel>>>,
    pub(super) selected_watch_provider: Option<WatchProviderSummary>,
    pub(super) provider_catalog_request: Option<RequestId>,
    pub(super) provider_shelves: Vec<Shelf>,
    pub(super) onboarding_profile: OnboardingProfile,
    pub(super) onboarding_profile_request: Option<RequestId>,
    pub(super) onboarding_save_request: Option<RequestId>,
    pub(super) onboarding_finish_request: Option<RequestId>,
    pub(super) onboarding_prefetch_request: Option<RequestId>,
    pub(super) onboarding_search_request: Option<RequestId>,
    pub(super) onboarding_step: i32,
    pub(super) onboarding_people: Vec<OnboardingPerson>,
    pub(super) onboarding_search_people: Vec<OnboardingPerson>,
    pub(super) onboarding_titles: Vec<OnboardingTitle>,
    pub(super) onboarding_loading: bool,
    pub(super) onboarding_error: Option<String>,
    pub(super) onboarding_search_query: String,
    pub(super) tmdb_api_key_request: Option<RequestId>,
    pub(super) service_secret_requests: HashMap<RequestId, String>,
    pub(super) diagnostics_request: Option<RequestId>,
    pub(super) cache_clear_request: Option<RequestId>,
    pub(super) user_data_delete_request: Option<RequestId>,
    pub(super) cache_stats: String,
    pub(super) configured_secrets: HashSet<String>,
    pub(super) toast_message: Option<String>,
    pub(super) active_page: String,
    pub(super) images: ImageCache,
    pub(super) requested_images: HashSet<ImageKey>,
    pub(super) title_details: HashMap<TitleId, Arc<TitleDetails>>,
    pub(super) selected_detail: Option<TitleId>,
    pub(super) requested_details: HashSet<TitleId>,
    pub(super) requested_rating_details: HashSet<TitleId>,
    pub(super) detail_requests: HashMap<RequestId, (TitleId, bool)>,
    pub(super) next_request_id: u64,
    pub(super) hero_index: usize,
    pub(super) previous_hero_backdrop: Option<Image>,
    pub(super) transition_title: Option<TitleId>,
    pub(super) hero_transition_until: Option<Instant>,
    pub(super) genre_filter: Option<(MediaKind, u32, RequestId, Option<Arc<Shelf>>)>,
    pub(super) genre_catalogs: HashMap<MediaKind, Arc<[Genre]>>,
    pub(super) genre_requests: HashMap<RequestId, MediaKind>,
    pub(super) anime_genres: Option<Arc<[String]>>,
    pub(super) anime_genres_request: Option<RequestId>,
    pub(super) anime_base_catalog_request: Option<RequestId>,
    pub(super) anime_catalog_request: Option<RequestId>,
    pub(super) anime_genre_filter: Option<String>,
    pub(super) anime_shelves: Vec<Shelf>,
    pub(super) anime_filtered_shelves: Option<Vec<Shelf>>,
    pub(super) search_query: String,
    pub(super) search_results: Vec<TitleSummary>,
    pub(super) search_request: Option<RequestId>,
    pub(super) search_loading: bool,
    pub(super) search_filter: String,
    pub(super) recently_viewed: Vec<TitleSummary>,
    pub(super) recent_searches: Vec<String>,
    pub(super) recent_searches_request: Option<RequestId>,
    pub(super) recent_search_updates: HashSet<RequestId>,
    pub(super) follows_system: bool,
    pub(super) system_dark: bool,
    pub(super) landscape_cards: bool,
    pub(super) preferences: AppPreferences,
    pub(super) preferences_store: PreferencesStore,
    pub(super) hero_retries: u8,
    pub(super) next_hero_at: Instant,
    pub(super) engine: Option<Engine>,
    pub(super) handle: EngineHandle,
}

impl AppState {
    pub(super) fn request_recent_searches(&mut self) {
        let request_id = self.next_request_id();
        self.recent_searches_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadRecentSearches { request_id }) {
            self.recent_searches_request = None;
            tracing::warn!(%error, "could not load recent search history");
        }
    }

    pub(super) fn record_recent_search(&mut self, query: &str) {
        self.recent_searches_request = None;
        let query = query.trim();
        if query.chars().count() < 2 {
            return;
        }
        let request_id = self.next_request_id();
        self.recent_search_updates.insert(request_id);
        self.recent_searches
            .retain(|recent| !recent.eq_ignore_ascii_case(query));
        self.recent_searches
            .insert(0, query.chars().take(160).collect());
        self.recent_searches.truncate(12);
        if let Err(error) = self.handle.send(Command::RecordRecentSearch {
            request_id,
            query: query.to_string(),
        }) {
            self.recent_search_updates.remove(&request_id);
            tracing::warn!(%error, "could not save recent search");
        }
    }

    pub(super) fn clear_search_history(&mut self) {
        let request_id = self.next_request_id();
        self.recent_search_updates.insert(request_id);
        self.recent_searches.clear();
        if let Err(error) = self
            .handle
            .send(Command::ClearRecentSearches { request_id })
        {
            self.recent_search_updates.remove(&request_id);
            tracing::warn!(%error, "could not clear search history");
        }
    }

    pub(super) fn request_diagnostics(&mut self) {
        let request_id = self.next_request_id();
        self.diagnostics_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::Diagnostics { request_id }) {
            self.diagnostics_request = None;
            tracing::warn!(%error, "could not request cache diagnostics");
        }
    }

    pub(super) fn save_service_secret(&mut self, env_name: String, value: String) {
        const ALLOWED_SECRET_NAMES: &[&str] = &[
            "TMDB_API_KEY",
            "TMDB_API_KEY_BACKUP",
            "TRAKT_CLIENT_ID",
            "MDBLIST_API_KEY",
            "TVDB_API_KEY",
            "FANART_API_KEY",
            "OMDB_API_KEY",
            "ANILIST_CLIENT_ID",
        ];
        if !ALLOWED_SECRET_NAMES.contains(&env_name.as_str()) {
            self.toast_message = Some("Unsupported provider credential".into());
            return;
        }
        let request_id = self.next_request_id();
        self.service_secret_requests
            .insert(request_id, env_name.clone());
        if let Err(error) = self.handle.send(Command::SetServiceSecret {
            request_id,
            env_name,
            value,
        }) {
            self.service_secret_requests.remove(&request_id);
            self.toast_message = Some("Could not save provider credential".into());
            tracing::warn!(%error, "could not send provider credential to engine");
        }
    }

    pub(super) fn clear_cache(&mut self) {
        let request_id = self.next_request_id();
        self.cache_clear_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::ClearCache { request_id }) {
            self.cache_clear_request = None;
            self.toast_message = Some("Could not clear cached data".into());
            tracing::warn!(%error, "could not request cache clear");
        }
    }

    pub(super) fn delete_user_data(&mut self) {
        let request_id = self.next_request_id();
        self.user_data_delete_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::DeleteUserData { request_id }) {
            self.user_data_delete_request = None;
            self.toast_message = Some("Could not delete personal data".into());
            tracing::warn!(%error, "could not request user data deletion");
        }
    }

    pub(super) fn apply_preferences(&mut self, mut preferences: AppPreferences) {
        preferences.validate();
        self.follows_system = preferences.theme == ThemePreference::System;
        if preferences.theme != ThemePreference::System {
            self.system_dark = preferences.theme == ThemePreference::Dark;
        }
        self.landscape_cards = preferences.landscape_cards;
        self.preferences = preferences;
        self.persist_preferences();
    }

    pub(super) fn persist_preferences(&mut self) {
        self.preferences.validate();
        if let Err(error) = self.preferences_store.save(&self.preferences) {
            tracing::warn!(%error, "could not persist app preferences");
            self.toast_message = Some("Could not save settings".into());
        }
    }

    pub(super) fn new(
        engine: Engine,
        handle: EngineHandle,
        preferences: AppPreferences,
        preferences_store: PreferencesStore,
    ) -> Self {
        let follows_system = preferences.theme == ThemePreference::System;
        let system_dark = preferences.theme != ThemePreference::Light;
        let landscape_cards = preferences.landscape_cards;
        Self {
            home: HomeState::default(),
            home_request: None,
            watch_providers: Vec::new(),
            watch_providers_request: None,
            watch_provider_model: None,
            selected_watch_provider: None,
            provider_catalog_request: None,
            provider_shelves: Vec::new(),
            onboarding_profile: OnboardingProfile {
                country: detected_locale_country(),
                languages: vec![detected_locale_language()],
                ..OnboardingProfile::default()
            },
            onboarding_profile_request: None,
            onboarding_save_request: None,
            onboarding_finish_request: None,
            onboarding_prefetch_request: None,
            onboarding_search_request: None,
            onboarding_step: 0,
            onboarding_people: Vec::new(),
            onboarding_search_people: Vec::new(),
            onboarding_titles: Vec::new(),
            onboarding_loading: false,
            onboarding_error: None,
            onboarding_search_query: String::new(),
            tmdb_api_key_request: None,
            service_secret_requests: HashMap::new(),
            diagnostics_request: None,
            cache_clear_request: None,
            user_data_delete_request: None,
            cache_stats: "Cache statistics are loading…".into(),
            configured_secrets: HashSet::new(),
            toast_message: None,
            active_page: "Onboarding".to_string(),
            images: ImageCache::default(),
            requested_images: HashSet::new(),
            title_details: HashMap::new(),
            selected_detail: None,
            requested_details: HashSet::new(),
            requested_rating_details: HashSet::new(),
            detail_requests: HashMap::new(),
            next_request_id: 2,
            hero_index: 0,
            previous_hero_backdrop: None,
            transition_title: None,
            hero_transition_until: None,
            genre_filter: None,
            genre_catalogs: HashMap::new(),
            genre_requests: HashMap::new(),
            anime_genres: None,
            anime_genres_request: None,
            anime_base_catalog_request: None,
            anime_catalog_request: None,
            anime_genre_filter: None,
            anime_shelves: Vec::new(),
            anime_filtered_shelves: None,
            search_query: String::new(),
            search_results: Vec::new(),
            search_request: None,
            search_loading: false,
            search_filter: "All".to_string(),
            recently_viewed: Vec::new(),
            recent_searches: Vec::new(),
            recent_searches_request: None,
            recent_search_updates: HashSet::new(),
            follows_system,
            system_dark,
            landscape_cards,
            preferences,
            preferences_store,
            hero_retries: 0,
            next_hero_at: Instant::now() + HERO_INTERVAL,
            engine: Some(engine),
            handle,
        }
    }

    pub(super) fn apply_event(&mut self, event: Event) -> bool {
        if let Event::Home { request_id, .. } = &event
            && self.home_request == Some(*request_id)
        {
            self.home_request = None;
        }
        if let Event::Error { request_id, error } = &event {
            if self.tmdb_api_key_request == Some(*request_id) {
                self.tmdb_api_key_request = None;
                self.toast_message = Some("Could not save the TMDB access token".to_string());
            }
            if let Some(env_name) = self.service_secret_requests.remove(request_id) {
                self.toast_message = Some(format!("Could not save {env_name}"));
            }
            if self.cache_clear_request == Some(*request_id) {
                self.cache_clear_request = None;
                self.toast_message = Some("Could not clear cached data".into());
            }
            if self.user_data_delete_request == Some(*request_id) {
                self.user_data_delete_request = None;
                self.toast_message = Some("Could not delete personal data".into());
            }
            if self.diagnostics_request == Some(*request_id) {
                self.diagnostics_request = None;
            }
            if self.home_request == Some(*request_id) {
                self.home_request = None;
            }
            if self.watch_providers_request == Some(*request_id) {
                self.watch_providers_request = None;
            }
            if self.provider_catalog_request == Some(*request_id) {
                self.provider_catalog_request = None;
            }
            if let Some((title_id, include_external_ratings)) =
                self.detail_requests.remove(request_id)
            {
                self.requested_details.remove(&title_id);
                if include_external_ratings {
                    self.requested_rating_details.remove(&title_id);
                }
            }
            self.genre_requests.remove(request_id);
            if self.anime_genres_request == Some(*request_id) {
                self.anime_genres_request = None;
            }
            if self.anime_base_catalog_request == Some(*request_id) {
                self.anime_base_catalog_request = None;
            }
            if self.anime_catalog_request == Some(*request_id) {
                self.anime_catalog_request = None;
            }
            if self.search_request == Some(*request_id) {
                self.search_loading = false;
            }
            if self.recent_searches_request == Some(*request_id) {
                self.recent_searches_request = None;
            }
            self.recent_search_updates.remove(request_id);
            let message = format!("{error} — {}", error.user_action());
            if self.onboarding_profile_request == Some(*request_id) {
                self.onboarding_profile_request = None;
                self.onboarding_error = Some(message.clone());
            }
            if self.onboarding_save_request == Some(*request_id) {
                self.onboarding_save_request = None;
            }
            if self.onboarding_finish_request == Some(*request_id) {
                self.onboarding_finish_request = None;
                self.onboarding_profile.completed = false;
                self.onboarding_error = Some(message.clone());
            }
            if self.onboarding_prefetch_request == Some(*request_id)
                || self.onboarding_search_request == Some(*request_id)
            {
                self.onboarding_loading = false;
                self.onboarding_error = Some(message);
            }
        }
        if let Event::Error { request_id, .. } = &event
            && self
                .genre_filter
                .as_ref()
                .is_some_and(|(_, _, pending, _)| pending == request_id)
        {
            self.genre_filter = None;
        }
        match event {
            Event::Discovered { request_id, shelf } => {
                if let Some((_, _, pending, result)) = self.genre_filter.as_mut()
                    && *pending == request_id
                {
                    *result = Some(shelf);
                    return true;
                }
                false
            }
            Event::GenresLoaded {
                request_id,
                kind,
                genres,
            } => {
                self.genre_requests.remove(&request_id);
                self.genre_catalogs.insert(kind, genres);
                true
            }
            Event::AnimeGenresLoaded { request_id, genres } => {
                if self.anime_genres_request == Some(request_id) {
                    self.anime_genres_request = None;
                    self.anime_genres = Some(genres);
                    return true;
                }
                false
            }
            Event::AnimeCatalogLoaded {
                request_id,
                genre,
                shelves,
                freshness,
            } => {
                if genre.is_none() && self.anime_base_catalog_request == Some(request_id) {
                    if freshness == Freshness::Fresh {
                        self.anime_base_catalog_request = None;
                    }
                    self.anime_shelves = shelves.to_vec();
                    return true;
                }
                if genre.is_some() && self.anime_catalog_request == Some(request_id) {
                    if freshness == Freshness::Fresh {
                        self.anime_catalog_request = None;
                    }
                    self.anime_filtered_shelves = Some(shelves.to_vec());
                    return true;
                }
                false
            }
            Event::WatchProvidersLoaded {
                request_id,
                providers,
            } => {
                if self.watch_providers_request == Some(request_id) {
                    self.watch_providers_request = None;
                    self.watch_providers = providers.to_vec();
                    self.watch_provider_model = None;
                    return true;
                }
                false
            }
            Event::ProviderCatalogLoaded {
                request_id,
                provider_id,
                shelves,
                freshness,
            } => {
                if self.provider_catalog_request == Some(request_id)
                    && self
                        .selected_watch_provider
                        .as_ref()
                        .is_some_and(|provider| provider.id == provider_id)
                {
                    if freshness == Freshness::Fresh {
                        self.provider_catalog_request = None;
                    }
                    self.provider_shelves = shelves.to_vec();
                    return true;
                }
                false
            }
            Event::OnboardingProfileLoaded {
                request_id,
                profile,
            } => {
                if self.onboarding_profile_request == Some(request_id) {
                    self.onboarding_profile_request = None;
                    self.onboarding_profile = profile.unwrap_or_else(|| OnboardingProfile {
                        country: detected_locale_country(),
                        languages: vec![detected_locale_language()],
                        ..OnboardingProfile::default()
                    });
                    if self.onboarding_profile.completed {
                        self.active_page = "Home".into();
                        self.refresh_home();
                        self.request_watch_providers();
                    } else {
                        self.active_page = "Onboarding".into();
                        self.request_onboarding_prefetch(OnboardingPrefetchStep::People);
                    }
                    return true;
                }
                false
            }
            Event::OnboardingProfileSaved {
                request_id,
                completed,
            } => {
                if self.onboarding_finish_request == Some(request_id) {
                    self.onboarding_finish_request = None;
                    if completed {
                        self.onboarding_profile.completed = true;
                        self.active_page = "Home".into();
                        self.refresh_home();
                        self.request_watch_providers();
                    }
                    return true;
                }
                if self.onboarding_save_request == Some(request_id) {
                    self.onboarding_save_request = None;
                    return true;
                }
                false
            }
            Event::TmdbApiKeySaved { request_id } => {
                if self.tmdb_api_key_request == Some(request_id) {
                    self.tmdb_api_key_request = None;
                    self.toast_message = Some("TMDB access token saved".to_string());
                    self.refresh_home();
                    self.request_watch_providers();
                    true
                } else {
                    false
                }
            }
            Event::ServiceSecretSaved {
                request_id,
                env_name,
            } => {
                if self.service_secret_requests.remove(&request_id).is_some() {
                    self.configured_secrets.insert(env_name.clone());
                    self.toast_message = Some(format!("Saved {env_name}"));
                    if env_name == "TMDB_API_KEY" {
                        self.refresh_home();
                        self.request_watch_providers();
                    }
                    self.request_diagnostics();
                    true
                } else {
                    false
                }
            }
            Event::CacheCleared { request_id } => {
                if self.cache_clear_request == Some(request_id) {
                    self.cache_clear_request = None;
                    self.images.clear();
                    self.requested_images.clear();
                    self.home = HomeState::default();
                    self.provider_shelves.clear();
                    self.watch_providers.clear();
                    self.watch_provider_model = None;
                    self.watch_providers_request = None;
                    self.genre_catalogs.clear();
                    self.genre_requests.clear();
                    self.anime_genres = None;
                    self.anime_genres_request = None;
                    self.anime_shelves.clear();
                    self.anime_filtered_shelves = None;
                    self.request_diagnostics();
                    self.refresh_home();
                    self.request_watch_providers();
                    if let Some(provider) = self.selected_watch_provider.clone() {
                        self.provider_shelves.clear();
                        let request_id = self.next_request_id();
                        self.provider_catalog_request = Some(request_id);
                        if let Err(error) = self.handle.send(Command::LoadProviderCatalog {
                            request_id,
                            provider_id: provider.id,
                            provider_name: provider.name,
                        }) {
                            self.provider_catalog_request = None;
                            tracing::warn!(%error, "could not refresh selected provider catalog");
                        }
                    }
                    if self.active_page == "Anime" {
                        self.request_anime_genres();
                        self.request_anime_catalog(self.anime_genre_filter.clone());
                    } else if let Some(kind) = self.kind_for_page() {
                        self.request_genres(kind);
                        if let Some(genre_id) =
                            self.genre_filter
                                .as_ref()
                                .and_then(|(filter_kind, genre_id, _, _)| {
                                    (*filter_kind == kind).then_some(*genre_id)
                                })
                        {
                            let request_id = self.next_request_id();
                            self.genre_filter = Some((kind, genre_id, request_id, None));
                            if let Err(error) = self.handle.send(Command::Discover {
                                request_id,
                                kind,
                                genre_id,
                            }) {
                                self.genre_filter = None;
                                tracing::warn!(%error, "could not refresh selected genre catalog");
                            }
                        }
                    } else if self.active_page == "Search" {
                        let query = std::mem::take(&mut self.search_query);
                        self.request_search(query);
                    }
                    self.cache_stats = "Cache cleared. It will refill as you browse.".into();
                    self.toast_message = Some("Downloaded catalogs refreshed".into());
                    true
                } else {
                    false
                }
            }
            Event::UserDataDeleted { request_id } => {
                if self.user_data_delete_request == Some(request_id) {
                    self.user_data_delete_request = None;
                    self.onboarding_profile = OnboardingProfile {
                        country: detected_locale_country(),
                        languages: vec![detected_locale_language()],
                        ..OnboardingProfile::default()
                    };
                    self.recent_searches.clear();
                    self.active_page = "Onboarding".into();
                    self.toast_message = Some("Personal data deleted".into());
                    self.request_diagnostics();
                    true
                } else {
                    false
                }
            }
            Event::Diagnostics { request_id, report } => {
                if self.diagnostics_request == Some(request_id) {
                    self.diagnostics_request = None;
                    self.cache_stats = format!(
                        "{} titles · {} images · {:.1} MiB cached image data · SQLite {}",
                        report.cached_titles,
                        report.cached_images,
                        report.image_cache_bytes as f64 / (1024.0 * 1024.0),
                        report.sqlite_version,
                    );
                    self.configured_secrets = report.configured_secrets.into_iter().collect();
                    return true;
                }
                false
            }
            Event::OnboardingPeopleLoaded { request_id, people } => {
                if self.onboarding_prefetch_request == Some(request_id) {
                    self.onboarding_prefetch_request = None;
                    self.onboarding_loading = false;
                    self.onboarding_people = people.to_vec();
                    self.onboarding_error = None;
                    return true;
                }
                false
            }
            Event::OnboardingTitlesLoaded { request_id, titles } => {
                if self.onboarding_prefetch_request == Some(request_id) {
                    self.onboarding_prefetch_request = None;
                    self.onboarding_loading = false;
                    self.onboarding_titles = titles.to_vec();
                    self.onboarding_error = None;
                    return true;
                }
                false
            }
            Event::OnboardingPeopleSearchResults { request_id, people } => {
                if self.onboarding_search_request == Some(request_id) {
                    self.onboarding_search_request = None;
                    self.onboarding_loading = false;
                    self.onboarding_search_people = people.to_vec();
                    self.onboarding_error = None;
                    return true;
                }
                false
            }
            Event::Details {
                request_id,
                details,
                ..
            } => {
                self.detail_requests.remove(&request_id);
                self.requested_details.remove(&details.summary.id);
                if !details.external_ratings.is_empty() {
                    self.requested_rating_details.remove(&details.summary.id);
                }
                if let Some(key) = logo_image_key(&details) {
                    self.request_image(key);
                }
                self.title_details.insert(details.summary.id, details);
                true
            }
            Event::ImageReady { key, bitmap } => {
                self.requested_images.remove(&key);
                let target_size = match key.kind {
                    ImageKind::Poster if self.preferences.image_quality == ImageQuality::High => {
                        Some((600, 900))
                    }
                    ImageKind::Poster => Some((400, 600)),
                    ImageKind::Backdrop if key.size_bucket == "original" => Some((1920, 1080)),
                    ImageKind::Backdrop => Some((1280, 720)),
                    ImageKind::Logo => Some((1000, 500)),
                    ImageKind::ProviderLogo => Some((300, 300)),
                    ImageKind::Profile | ImageKind::Still => None,
                };
                match bitmap_to_slint_image_sized(&bitmap, target_size) {
                    Ok(image) => {
                        let size = image.size();
                        let byte_size = (size.width as usize)
                            .saturating_mul(size.height as usize)
                            .saturating_mul(4);
                        if key.kind == ImageKind::ProviderLogo
                            && let Some(index) = self.watch_providers.iter().position(|provider| {
                                provider.logo_path.as_deref() == Some(key.path.as_str())
                            })
                            && let Some(model) = self.watch_provider_model.as_ref()
                            && let Some(mut provider_model) = model.row_data(index)
                        {
                            provider_model.has_logo = true;
                            provider_model.logo = image.clone();
                            model.set_row_data(index, provider_model);
                        }
                        self.images.insert(key, image, byte_size);
                        true
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not convert downloaded image for Slint");
                        false
                    }
                }
            }
            Event::ImageFailed { key, error } => {
                self.requested_images.remove(&key);
                tracing::debug!(%error, ?key, "image request failed");
                true
            }
            Event::RecentSearchesLoaded {
                request_id,
                searches,
            } => {
                if self.recent_searches_request == Some(request_id) {
                    self.recent_searches_request = None;
                    self.recent_searches = searches.to_vec();
                    true
                } else {
                    false
                }
            }
            Event::RecentSearchesChanged {
                request_id,
                searches,
            } => {
                if self.recent_search_updates.remove(&request_id) {
                    self.recent_searches = searches.to_vec();
                    true
                } else {
                    false
                }
            }
            Event::SearchResults {
                request_id,
                hits,
                source: _,
            } => {
                if self.search_request == Some(request_id) {
                    self.search_results = hits.to_vec();
                    self.search_loading = false;
                    true
                } else {
                    false
                }
            }
            event @ Event::Home { .. } | event @ Event::Error { .. } => {
                self.home.apply(event);
                true
            }
            Event::HostHealthChanged { .. } => false,
        }
    }

    pub(super) fn poster_size_bucket(&self) -> &'static str {
        if self.preferences.image_quality == ImageQuality::High {
            "w500"
        } else {
            "w342"
        }
    }

    pub(super) fn home_hero_items(&self, shelf_key: &str, kind: MediaKind) -> Vec<TitleSummary> {
        let matching_shelf = self
            .home
            .shelves
            .iter()
            .find(|shelf| shelf.key.0 == shelf_key)
            .map(|shelf| {
                shelf
                    .items
                    .iter()
                    .filter(|item| item.kind == kind)
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !matching_shelf.is_empty() {
            return matching_shelf;
        }

        self.home
            .shelves
            .iter()
            .flat_map(|shelf| shelf.items.iter())
            .filter(|item| item.kind == kind)
            .take(10)
            .cloned()
            .collect()
    }

    pub(super) fn hero_slides(&self) -> Vec<TitleSummary> {
        match self.active_page.as_str() {
            "Home" if self.selected_watch_provider.is_some() => Vec::new(),
            "Home" => {
                let movies = self.home_hero_items("tmdb:movie:popular", MediaKind::Movie);
                let series = self.home_hero_items("tmdb:tv:popular", MediaKind::Series);
                let mut slides = Vec::with_capacity(movies.len() + series.len());
                for index in 0..10 {
                    if let Some(movie) = movies.get(index) {
                        slides.push(movie.clone());
                    }
                    if let Some(show) = series.get(index) {
                        slides.push(show.clone());
                    }
                }
                if slides.is_empty() {
                    self.home
                        .shelves
                        .iter()
                        .find(|shelf| shelf.key.0 == "tmdb:trending:all:week")
                        .map(|shelf| shelf.items.iter().take(10).cloned().collect())
                        .unwrap_or_default()
                } else {
                    slides
                }
            }
            "Movies" => self.home_hero_items("tmdb:movie:popular", MediaKind::Movie),
            "TV" => self.home_hero_items("tmdb:tv:popular", MediaKind::Series),
            "Anime" => self
                .anime_shelves
                .first()
                .map(|shelf| shelf.items.iter().take(10).cloned().collect())
                .unwrap_or_default(),
            "Trending" => self
                .home
                .shelves
                .iter()
                .find(|shelf| shelf.key.0 == "tmdb:trending:all:week")
                .map(|shelf| shelf.items.iter().take(10).cloned().collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub(super) fn shelves_for_page(&self) -> Vec<Shelf> {
        if self.active_page == "Anime" {
            if self.anime_genre_filter.is_some() {
                return self
                    .anime_filtered_shelves
                    .as_deref()
                    .map(|shelves| pages::shelves("Anime", shelves))
                    .unwrap_or_default();
            }
            return pages::shelves("Anime", &self.anime_shelves);
        }
        if self.active_page == "Home" && self.selected_watch_provider.is_some() {
            return self.provider_shelves.clone();
        }
        if let Some((kind, _, _, result)) = self
            .genre_filter
            .as_ref()
            .filter(|(kind, _, _, _)| self.kind_for_page() == Some(*kind))
        {
            let _ = kind;
            return result.iter().map(|shelf| shelf.as_ref().clone()).collect();
        }

        pages::shelves(&self.active_page, &self.home.shelves)
    }

    pub(super) fn save_tmdb_api_key(&mut self, key: String) {
        let key = key.trim().to_string();
        if key.is_empty() {
            self.toast_message = Some("Enter a TMDB access token first".to_string());
            return;
        }

        let request_id = self.next_request_id();
        self.tmdb_api_key_request = Some(request_id);
        self.toast_message = Some("Saving TMDB access token...".to_string());
        if let Err(error) = self.handle.send(Command::SetTmdbApiKey { request_id, key }) {
            self.tmdb_api_key_request = None;
            self.toast_message = Some("Could not save the TMDB access token".to_string());
            tracing::warn!(%error, "could not send TMDB access token to engine");
        }
    }

    pub(super) fn request_onboarding_profile(&mut self) {
        let request_id = self.next_request_id();
        self.onboarding_profile_request = Some(request_id);
        if let Err(error) = self
            .handle
            .send(Command::LoadOnboardingProfile { request_id })
        {
            self.onboarding_profile_request = None;
            self.onboarding_error = Some(format!("Could not load preferences: {error}"));
        }
    }

    pub(super) fn start_onboarding(&mut self) {
        self.onboarding_step = 0;
        self.active_page = "Onboarding".into();
        self.onboarding_profile.completed = false;
        self.onboarding_error = None;
        self.save_onboarding_profile();
        if self.onboarding_people.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::People);
        }
    }

    pub(super) fn set_onboarding_country(&mut self, country: String) {
        if self.onboarding_profile.country == country {
            return;
        }
        self.onboarding_profile.country = country;
        self.onboarding_preferences_changed(OnboardingPrefetchStep::People);
    }

    pub(super) fn toggle_onboarding_language(&mut self, language: String) {
        let languages = &mut self.onboarding_profile.languages;
        if languages.iter().any(|selected| selected == &language) {
            if languages.len() == 1 {
                return;
            }
            languages.retain(|selected| selected != &language);
        } else {
            languages.push(language);
        }
        self.onboarding_preferences_changed(OnboardingPrefetchStep::People);
    }

    pub(super) fn toggle_onboarding_content_type(&mut self, content_type: &str) {
        let parsed = match content_type {
            "movies" => OnboardingContentType::Movies,
            "tv_shows" => OnboardingContentType::TvShows,
            "anime" => OnboardingContentType::Anime,
            _ => return,
        };
        let selected = &mut self.onboarding_profile.content_types;
        if selected.contains(&parsed) {
            if selected.len() == 1 {
                return;
            }
            selected.retain(|item| *item != parsed);
        } else {
            selected.push(parsed);
        }
        self.onboarding_preferences_changed(OnboardingPrefetchStep::People);
    }

    pub(super) fn toggle_onboarding_genre(&mut self, genre: String) {
        let genres = &mut self.onboarding_profile.favorite_genres;
        if genres.iter().any(|selected| selected == &genre) {
            genres.retain(|selected| selected != &genre);
        } else {
            genres.push(genre);
        }
        self.onboarding_preferences_changed(OnboardingPrefetchStep::Titles);
    }

    pub(super) fn toggle_onboarding_person(&mut self, person_id: &str) {
        let Ok(person_id) = person_id.parse::<i64>() else {
            return;
        };
        let people = &mut self.onboarding_profile.favorite_person_ids;
        if people.contains(&person_id) {
            people.retain(|selected| *selected != person_id);
        } else {
            people.push(person_id);
        }
        self.onboarding_preferences_changed(OnboardingPrefetchStep::Titles);
    }

    pub(super) fn toggle_onboarding_title(&mut self, title_id: &str, media_type: &str) {
        let (Ok(id), media_type) = (
            title_id.parse::<i64>(),
            match media_type {
                "movie" => Some(MediaKind::Movie),
                "tv" => Some(MediaKind::Series),
                _ => None,
            },
        ) else {
            return;
        };
        let Some(media_type) = media_type else {
            return;
        };
        let selected = &mut self.onboarding_profile.seed_media_ids;
        if selected
            .iter()
            .any(|selected| selected.id == id && selected.media_type == media_type)
        {
            selected.retain(|selected| selected.id != id || selected.media_type != media_type);
        } else {
            selected.push(OnboardingMediaId { id, media_type });
        }
        self.save_onboarding_profile();
    }

    pub(super) fn search_onboarding_people(&mut self, query: String) {
        let query = query.trim().to_string();
        if query.chars().count() < 2 {
            self.onboarding_search_people.clear();
            self.onboarding_search_query = query;
            return;
        }
        self.onboarding_search_query = query.clone();
        self.onboarding_search_people.clear();
        self.onboarding_loading = true;
        self.onboarding_error = None;
        let request_id = self.next_request_id();
        self.onboarding_search_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::SearchOnboardingPeople {
            request_id,
            query,
            language: self
                .onboarding_profile
                .languages
                .first()
                .cloned()
                .unwrap_or_else(|| "en".into()),
            country: self.onboarding_profile.country.clone(),
        }) {
            self.onboarding_search_request = None;
            self.onboarding_loading = false;
            self.onboarding_error = Some(format!("Could not search people: {error}"));
        }
    }

    pub(super) fn back_onboarding(&mut self) {
        self.onboarding_step = self.onboarding_step.saturating_sub(1).max(0);
        self.onboarding_error = None;
        self.save_onboarding_profile();
    }

    pub(super) fn skip_onboarding_step(&mut self) {
        if self.onboarding_step >= 3 {
            self.finish_onboarding(true);
        } else {
            self.advance_onboarding_step();
        }
    }

    pub(super) fn advance_onboarding(&mut self) {
        if self.onboarding_step >= 3 {
            self.finish_onboarding(false);
        } else {
            self.advance_onboarding_step();
        }
    }

    pub(super) fn advance_onboarding_step(&mut self) {
        self.onboarding_step = (self.onboarding_step + 1).min(3);
        self.onboarding_error = None;
        self.save_onboarding_profile();
        if self.onboarding_step == 2 && self.onboarding_people.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::People);
        } else if self.onboarding_step == 3 && self.onboarding_titles.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::Titles);
        }
    }

    pub(super) fn finish_onboarding(&mut self, skipped: bool) {
        if !skipped && self.onboarding_profile.seed_media_ids.len() < 3 {
            self.onboarding_error =
                Some("Choose at least 3 titles, or use Skip to finish without picks.".into());
            return;
        }
        let selected_seeds = if skipped {
            Vec::new()
        } else {
            self.onboarding_titles
                .iter()
                .filter(|title| {
                    self.onboarding_profile
                        .seed_media_ids
                        .iter()
                        .any(|selected| {
                            selected.id == title.id && selected.media_type == title.media_type
                        })
                })
                .cloned()
                .collect()
        };
        self.onboarding_profile.seed_media_ids = selected_seeds
            .iter()
            .map(|title| OnboardingMediaId {
                id: title.id,
                media_type: title.media_type,
            })
            .collect();
        self.onboarding_profile.completed = true;
        let request_id = self.next_request_id();
        self.onboarding_finish_request = Some(request_id);
        self.onboarding_error = None;
        if let Err(error) = self.handle.send(Command::FinishOnboarding {
            request_id,
            profile: self.onboarding_profile.clone(),
            seeds: selected_seeds,
        }) {
            self.onboarding_finish_request = None;
            self.onboarding_profile.completed = false;
            self.onboarding_error = Some(format!("Could not save preferences: {error}"));
        }
    }

    pub(super) fn onboarding_preferences_changed(&mut self, step: OnboardingPrefetchStep) {
        self.onboarding_profile.completed = false;
        self.onboarding_profile.seed_media_ids.clear();
        self.onboarding_titles.clear();
        self.save_onboarding_profile();
        self.request_onboarding_prefetch(step);
    }

    pub(super) fn save_onboarding_profile(&mut self) {
        let request_id = self.next_request_id();
        self.onboarding_save_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::SaveOnboardingProfile {
            request_id,
            profile: self.onboarding_profile.clone(),
        }) {
            self.onboarding_save_request = None;
            tracing::warn!(%error, "could not save onboarding preferences");
        }
    }

    pub(super) fn request_onboarding_prefetch(&mut self, step: OnboardingPrefetchStep) {
        let request_id = self.next_request_id();
        self.onboarding_prefetch_request = Some(request_id);
        self.onboarding_loading = true;
        self.onboarding_error = None;
        if let Err(error) = self.handle.send(Command::PrefetchOnboarding {
            request_id,
            profile: self.onboarding_profile.clone(),
            step,
        }) {
            self.onboarding_prefetch_request = None;
            self.onboarding_loading = false;
            self.onboarding_error = Some(format!("Could not load suggestions: {error}"));
        }
    }

    pub(super) fn request_watch_providers(&mut self) {
        if !self.watch_providers.is_empty() || self.watch_providers_request.is_some() {
            return;
        }
        let request_id = self.next_request_id();
        self.watch_providers_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadWatchProviders { request_id }) {
            self.watch_providers_request = None;
            tracing::warn!(%error, "could not request TMDB watch providers");
        }
    }

    pub(super) fn select_watch_provider(&mut self, provider_id: u32) {
        if provider_id == 0 {
            if self.selected_watch_provider.take().is_some() {
                self.provider_shelves.clear();
                self.provider_catalog_request = None;
                self.refresh_home();
            }
            return;
        }

        let Some(provider) = self
            .watch_providers
            .iter()
            .find(|provider| provider.id == provider_id)
            .cloned()
        else {
            return;
        };
        if self
            .selected_watch_provider
            .as_ref()
            .is_some_and(|selected| selected.id == provider_id)
        {
            return;
        }
        self.selected_watch_provider = Some(provider.clone());
        self.provider_shelves.clear();
        let request_id = self.next_request_id();
        self.provider_catalog_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadProviderCatalog {
            request_id,
            provider_id,
            provider_name: provider.name,
        }) {
            self.provider_catalog_request = None;
            tracing::warn!(%error, provider_id, "could not request provider catalog");
        }
    }

    pub(super) fn request_genres(&mut self, kind: MediaKind) {
        if self.genre_catalogs.contains_key(&kind)
            || self
                .genre_requests
                .values()
                .any(|requested| *requested == kind)
        {
            return;
        }
        let request_id = self.next_request_id();
        self.genre_requests.insert(request_id, kind);
        if let Err(error) = self.handle.send(Command::LoadGenres { request_id, kind }) {
            self.genre_requests.remove(&request_id);
            tracing::warn!(%error, ?kind, "could not request provider genres");
        }
    }

    pub(super) fn genre_options(&self) -> Vec<GenreOption> {
        let mut options = vec![GenreOption {
            id: "all".into(),
            label: "All".into(),
            width: 50.0_f32.into(),
        }];
        if self.active_page == "Anime" {
            options.extend(
                self.anime_genres
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .map(|genre| GenreOption {
                        id: genre.clone().into(),
                        label: genre.clone().into(),
                        width: (genre.chars().count() as f32 * 7.0 + 24.0).max(50.0).into(),
                    }),
            );
            return options;
        }
        let Some(kind) = self.kind_for_page() else {
            return Vec::new();
        };
        options.extend(
            self.genre_catalogs
                .get(&kind)
                .into_iter()
                .flat_map(|genres| genres.iter())
                .map(|genre| GenreOption {
                    id: genre.id.to_string().into(),
                    label: genre.name.clone().into(),
                    width: (genre.name.chars().count() as f32 * 7.0 + 24.0)
                        .max(50.0)
                        .into(),
                }),
        );
        options
    }

    pub(super) fn kind_for_page(&self) -> Option<MediaKind> {
        pages::media_kind(&self.active_page)
    }

    pub(super) fn request_anime_genres(&mut self) {
        if self.anime_genres.is_some() || self.anime_genres_request.is_some() {
            return;
        }
        let request_id = self.next_request_id();
        self.anime_genres_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadAnimeGenres { request_id }) {
            self.anime_genres_request = None;
            tracing::warn!(%error, "could not request AniList genres");
        }
    }

    pub(super) fn request_anime_catalog(&mut self, genre: Option<String>) {
        let request_id = self.next_request_id();
        if genre.is_some() {
            self.anime_catalog_request = Some(request_id);
            self.anime_filtered_shelves = None;
        } else {
            self.anime_base_catalog_request = Some(request_id);
        }
        if let Err(error) = self.handle.send(Command::LoadAnimeCatalog {
            request_id,
            genre: genre.clone(),
        }) {
            if genre.is_some() {
                self.anime_catalog_request = None;
            } else {
                self.anime_base_catalog_request = None;
            }
            tracing::warn!(%error, "could not request AniList catalog");
        }
    }

    pub(super) fn select_genre(&mut self, genre: &str) {
        if self.active_page == "Anime" {
            if genre == "all" {
                self.anime_genre_filter = None;
                self.anime_filtered_shelves = None;
                self.anime_catalog_request = None;
            } else {
                let genre = genre.to_string();
                self.anime_genre_filter = Some(genre.clone());
                self.request_anime_catalog(Some(genre));
            }
            return;
        }
        let Some(kind) = self.kind_for_page() else {
            self.genre_filter = None;
            return;
        };
        if genre == "all" {
            self.genre_filter = None;
            return;
        }
        let Ok(genre_id) = genre.parse::<u32>() else {
            tracing::warn!(%genre, "invalid genre ID from genre chip");
            return;
        };
        let request_id = self.next_request_id();
        self.genre_filter = Some((kind, genre_id, request_id, None));
        if let Err(error) = self.handle.send(Command::Discover {
            request_id,
            kind,
            genre_id,
        }) {
            tracing::warn!(%error, "could not send genre discovery request");
            self.genre_filter = None;
        }
    }

    pub(super) fn open_details(&mut self, title_id: TitleId) {
        self.selected_detail = Some(title_id);
        if let Some(summary) = self.find_title_summary(title_id).cloned() {
            self.recently_viewed.retain(|item| item.id != title_id);
            self.recently_viewed.insert(0, summary);
            self.recently_viewed.truncate(12);
        }
        self.active_page = "Details".to_string();
        self.request_details(title_id, true);
    }

    pub(super) fn find_title_summary(&self, title_id: TitleId) -> Option<&TitleSummary> {
        self.search_results
            .iter()
            .find(|item| item.id == title_id)
            .or_else(|| self.anime_summary(title_id))
            .or_else(|| {
                self.home
                    .shelves
                    .iter()
                    .flat_map(|shelf| shelf.items.iter())
                    .find(|item| item.id == title_id)
            })
    }

    pub(super) fn anime_summary(&self, title_id: TitleId) -> Option<&TitleSummary> {
        self.anime_shelves
            .iter()
            .chain(self.anime_filtered_shelves.iter().flatten())
            .flat_map(|shelf| shelf.items.iter())
            .find(|item| item.id == title_id)
    }

    pub(super) fn request_details(&mut self, title_id: TitleId, include_external_ratings: bool) {
        if title_id.0 <= 0 {
            return;
        }
        if include_external_ratings {
            let already_has_ratings = self
                .title_details
                .get(&title_id)
                .is_some_and(|details| !details.external_ratings.is_empty());
            if already_has_ratings || !self.requested_rating_details.insert(title_id) {
                return;
            }
        } else if self.title_details.contains_key(&title_id)
            || !self.requested_details.insert(title_id)
        {
            return;
        }

        let request_id = self.next_request_id();
        self.detail_requests
            .insert(request_id, (title_id, include_external_ratings));
        if let Err(error) = self.handle.send(Command::LoadDetails {
            request_id,
            title_id,
            include_external_ratings,
        }) {
            self.detail_requests.remove(&request_id);
            self.requested_details.remove(&title_id);
            self.requested_rating_details.remove(&title_id);
            tracing::warn!(%error, "could not send title details request");
        }
    }

    pub(super) fn request_search(&mut self, query: String) {
        if query == self.search_query {
            return;
        }
        self.search_query = query.clone();
        self.search_results.clear();
        self.search_loading = query.trim().len() >= 2;
        let request_id = self.next_request_id();
        self.search_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::Search { request_id, query }) {
            self.search_loading = false;
            tracing::warn!(%error, "could not send search request");
        }
    }

    pub(super) fn refresh_home(&mut self) {
        let request_id = self.next_request_id();
        self.home_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadHome { request_id }) {
            self.home_request = None;
            tracing::warn!(%error, "could not send home refresh request");
        }
    }

    pub(super) fn request_image(&mut self, key: ImageKey) {
        if self.images.contains(&key) || !self.requested_images.insert(key.clone()) {
            return;
        }
        if let Err(error) = self.handle.send(Command::RequestImage {
            key: key.clone(),
            priority: 200,
        }) {
            self.requested_images.remove(&key);
            tracing::warn!(%error, ?key, "could not send image request");
        }
    }

    pub(super) fn advance_hero(&mut self) -> bool {
        let slides = self.hero_slides();
        if slides.len() < 2 {
            return true;
        }
        let current = self.hero_index % slides.len();
        let next = (current + 1) % slides.len();
        let next_key = image_key(&slides[next], ImageKind::Backdrop, "original");
        if let Some(key) = next_key.as_ref()
            && !self.images.contains(key)
            && self.hero_retries < HERO_RETRY_LIMIT
        {
            self.request_image(key.clone());
            return false;
        }
        self.previous_hero_backdrop = image_key(&slides[current], ImageKind::Backdrop, "original")
            .and_then(|key| self.images.get(&key));
        self.hero_index = self.hero_index.wrapping_add(1);
        self.transition_title = Some(slides[next].id);
        self.hero_transition_until = Some(Instant::now() + HERO_CROSSFADE_DURATION);
        true
    }

    pub(super) fn finish_hero_transition(&mut self, now: Instant) -> bool {
        if self.hero_transition_until.is_some_and(|until| now >= until) {
            self.hero_transition_until = None;
            self.previous_hero_backdrop = None;
            self.transition_title = None;
            return true;
        }
        false
    }

    pub(super) fn retain_active_hero_images(
        &mut self,
        slides: &[TitleSummary],
        active_index: usize,
        preview_items: &[TitleSummary],
    ) {
        let mut hero_ids = HashSet::new();
        let mut hero_images = HashSet::new();
        if !slides.is_empty() {
            for index in [active_index, (active_index + 1) % slides.len()] {
                let item = &slides[index];
                hero_ids.insert(item.id);
                if let Some(key) = image_key(item, ImageKind::Backdrop, "original") {
                    hero_images.insert(key);
                }
                if let Some(key) = self
                    .title_details
                    .get(&item.id)
                    .and_then(|details| logo_image_key(details))
                {
                    hero_images.insert(key);
                }
            }
            for item in slides.iter().take(5) {
                if let Some(key) = image_key(item, ImageKind::Backdrop, "w780") {
                    hero_images.insert(key);
                }
            }
        }
        for item in preview_items {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w500") {
                hero_images.insert(key);
            }
        }
        self.title_details.retain(|id, _| hero_ids.contains(id));
        self.requested_details.retain(|id| hero_ids.contains(id));
        self.images.retain(|key| {
            !matches!(key.kind, ImageKind::Backdrop | ImageKind::Logo) || hero_images.contains(key)
        });
    }

    pub(super) fn next_request_id(&mut self) -> RequestId {
        let request_id = RequestId(self.next_request_id);
        self.next_request_id = self.next_request_id.saturating_add(1);
        request_id
    }
}

pub(super) fn onboarding_country_choices(selected: &str) -> Vec<OnboardingChoice> {
    const COUNTRIES: [(&str, &str); 17] = [
        ("US", "United States"),
        ("GB", "United Kingdom"),
        ("CA", "Canada"),
        ("AU", "Australia"),
        ("IN", "India"),
        ("JP", "Japan"),
        ("KR", "South Korea"),
        ("BR", "Brazil"),
        ("MX", "Mexico"),
        ("ES", "Spain"),
        ("FR", "France"),
        ("DE", "Germany"),
        ("IT", "Italy"),
        ("NL", "Netherlands"),
        ("SE", "Sweden"),
        ("NZ", "New Zealand"),
        ("ZA", "South Africa"),
    ];
    let mut choices = COUNTRIES
        .iter()
        .map(|(code, name)| OnboardingChoice {
            id: (*code).into(),
            label: (*name).into(),
            width: ((name.chars().count() as f32 * 7.0) + 28.0)
                .max(76.0)
                .into(),
            selected: *code == selected,
        })
        .collect::<Vec<_>>();
    if !COUNTRIES.iter().any(|(code, _)| *code == selected) && !selected.is_empty() {
        choices.insert(
            0,
            OnboardingChoice {
                id: selected.into(),
                label: format!("Other ({selected})").into(),
                width: 108.0_f32.into(),
                selected: true,
            },
        );
    }
    choices
}

pub(super) fn onboarding_language_choices(selected: &[String]) -> Vec<OnboardingChoice> {
    const LANGUAGES: [(&str, &str); 17] = [
        ("en", "English"),
        ("hi", "Hindi"),
        ("ja", "Japanese"),
        ("ko", "Korean"),
        ("ta", "Tamil"),
        ("es", "Spanish"),
        ("fr", "French"),
        ("de", "German"),
        ("it", "Italian"),
        ("pt", "Portuguese"),
        ("zh", "Chinese"),
        ("ar", "Arabic"),
        ("ru", "Russian"),
        ("tr", "Turkish"),
        ("th", "Thai"),
        ("te", "Telugu"),
        ("ml", "Malayalam"),
    ];
    let mut choices = LANGUAGES
        .iter()
        .map(|(code, name)| OnboardingChoice {
            id: (*code).into(),
            label: (*name).into(),
            width: ((name.chars().count() as f32 * 7.0) + 28.0)
                .max(72.0)
                .into(),
            selected: selected.iter().any(|language| language == code),
        })
        .collect::<Vec<_>>();
    for language in selected {
        if !LANGUAGES.iter().any(|(code, _)| *code == language) {
            choices.push(OnboardingChoice {
                id: language.clone().into(),
                label: language.to_uppercase().into(),
                width: 72.0_f32.into(),
                selected: true,
            });
        }
    }
    choices
}

pub(super) fn onboarding_content_choices(
    selected: &[OnboardingContentType],
) -> Vec<OnboardingChoice> {
    [
        ("movies", "Movies", OnboardingContentType::Movies),
        ("tv_shows", "TV Shows", OnboardingContentType::TvShows),
        ("anime", "Anime", OnboardingContentType::Anime),
    ]
    .into_iter()
    .map(|(id, label, kind)| OnboardingChoice {
        id: id.into(),
        label: label.into(),
        width: ((label.chars().count() as f32 * 7.0) + 28.0).into(),
        selected: selected.contains(&kind),
    })
    .collect()
}

pub(super) fn onboarding_genre_choices(selected: &[String]) -> Vec<OnboardingChoice> {
    const GENRES: [&str; 12] = [
        "Action",
        "Adventure",
        "Animation",
        "Comedy",
        "Crime",
        "Documentary",
        "Drama",
        "Fantasy",
        "Horror",
        "Mystery",
        "Romance",
        "Science Fiction",
    ];
    GENRES
        .into_iter()
        .map(|genre| OnboardingChoice {
            id: genre.into(),
            label: genre.into(),
            width: ((genre.chars().count() as f32 * 7.0) + 28.0)
                .max(74.0)
                .into(),
            selected: selected.iter().any(|selected| selected == genre),
        })
        .collect()
}

fn detected_locale_country() -> String {
    detected_locale_parts().1
}

fn detected_locale_language() -> String {
    detected_locale_parts().0
}

fn detected_locale_parts() -> (String, String) {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "en_US".into());
    let locale = locale.split(':').next().unwrap_or(&locale);
    let normalized = locale.replace('-', "_");
    let mut parts = normalized.split(['_', '.']);
    let language = parts
        .next()
        .filter(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .unwrap_or("en")
        .to_ascii_lowercase();
    let country = parts
        .next()
        .filter(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .unwrap_or("US")
        .to_ascii_uppercase();
    (language, country)
}

pub(super) fn onboarding_person_image_key(person: &OnboardingPerson) -> Option<ImageKey> {
    Some(ImageKey {
        provider: cozi_core::ProviderId::Tmdb,
        path: person.profile_path.clone()?,
        kind: ImageKind::Profile,
        size_bucket: "w185".into(),
    })
}

pub(super) fn onboarding_title_image_key(title: &OnboardingTitle) -> Option<ImageKey> {
    Some(ImageKey {
        provider: cozi_core::ProviderId::Tmdb,
        path: title.poster_path.clone()?,
        kind: ImageKind::Poster,
        size_bucket: "w342".into(),
    })
}

pub(super) fn image_key(
    item: &TitleSummary,
    kind: ImageKind,
    size_bucket: &str,
) -> Option<ImageKey> {
    let path = match kind {
        ImageKind::Poster => item.poster_path.as_ref(),
        ImageKind::Backdrop => item.backdrop_path.as_ref(),
        _ => None,
    }?;
    Some(ImageKey {
        provider: item.primary_provider,
        path: path.clone(),
        kind,
        size_bucket: size_bucket.to_string(),
    })
}

pub(super) fn logo_image_key(details: &TitleDetails) -> Option<ImageKey> {
    Some(ImageKey {
        provider: details
            .logo_provider
            .unwrap_or(details.summary.primary_provider),
        path: details.logo_path.clone()?,
        kind: ImageKind::Logo,
        size_bucket: "w500".to_string(),
    })
}

pub(super) fn detail_metadata(details: &TitleDetails) -> String {
    let mut fields = Vec::new();
    if let Some(year) = details.summary.year {
        fields.push(year.to_string());
    }
    fields.push(match details.summary.kind {
        MediaKind::Movie => "Movie".to_string(),
        MediaKind::Series => "TV Series".to_string(),
        _ => "Media".to_string(),
    });
    if let Some(runtime) = details.runtime_min {
        fields.push(format!("{runtime} min"));
    }
    if let Some(seasons) = details.seasons_count {
        fields.push(format!("{seasons} seasons"));
    }
    if let Some(status) = details
        .status
        .as_deref()
        .filter(|status| !status.is_empty())
    {
        fields.push(status.to_string());
    }
    fields.join("  ·  ")
}

pub(super) fn hero_metadata(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
    let mut metadata = Vec::new();
    if let Some(year) = item.year {
        metadata.push(year.to_string());
    }
    if let Some(details) = details {
        if !details.genres.is_empty() {
            metadata.push(
                details
                    .genres
                    .iter()
                    .take(2)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" / "),
            );
        }
        if let Some(runtime) = details.runtime_min {
            metadata.push(format!("{runtime} min"));
        }
    }
    metadata.join("   ·   ")
}

pub(super) fn external_rating(details: Option<&TitleDetails>, source_name: &str) -> Option<String> {
    let rating = details?.external_ratings.iter().find(|rating| {
        let name = rating.name.to_ascii_lowercase();
        match source_name {
            "imdb" => name.contains("imdb") || name.contains("internet movie database"),
            "rotten tomatoes" => name.contains("rotten") || name.contains("tomato"),
            _ => false,
        }
    })?;

    if source_name == "rotten tomatoes" {
        Some(format_percent(&rating.value))
    } else {
        Some(format_rating(&rating.value))
    }
}

fn format_rating(value: &str) -> String {
    value
        .parse::<f32>()
        .ok()
        .filter(|rating| rating.is_finite())
        .map(|rating| format!("{rating:.1}"))
        .unwrap_or_else(|| value.to_owned())
}

fn format_percent(value: &str) -> String {
    if value.trim_end().ends_with('%') {
        return value.to_owned();
    }
    match value.parse::<f32>() {
        Ok(rating) if rating.is_finite() => {
            let percent = if rating <= 1.0 {
                rating * 100.0
            } else {
                rating
            };
            format!("{percent:.0}%")
        }
        _ => value.to_owned(),
    }
}

pub(super) fn hero_overview(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
    if !item.overview.trim().is_empty() {
        return truncate_words(&item.overview, 190);
    }
    details
        .and_then(|details| details.tagline.as_deref())
        .filter(|tagline| !tagline.trim().is_empty())
        .unwrap_or("No description available.")
        .to_string()
}

fn truncate_words(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out = String::new();
    let mut last_space = None;
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            break;
        }
        if ch.is_whitespace() {
            last_space = Some(out.len());
        }
        out.push(ch);
    }
    if let Some(index) = last_space {
        out.truncate(index);
    }
    format!(
        "{}…",
        out.trim_end_matches(|ch: char| ch.is_whitespace() || ch == ',' || ch == ';')
    )
}
