use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cozi_core::{
    Command, EngineConfig, Event, Freshness, Genre, ImageKey, ImageKind, MediaKind,
    OnboardingContentType, OnboardingMediaId, OnboardingPerson, OnboardingPrefetchStep,
    OnboardingProfile, OnboardingTitle, RequestId, Shelf, TitleDetails, TitleId, TitleSummary,
    WatchProviderSummary,
};
use cozi_engine::{Engine, EngineHandle};
use cozi_theme::ThemeTokens;
use cozi_ui::*;
use slint::winit_030::WinitWindowAccessor;
use slint::{Image, Model, ModelRc, Timer, TimerMode, VecModel};

use super::pages;
use super::preferences::{AppPreferences, ImageQuality, PreferencesStore, ThemePreference};
use super::state::HomeState;

const RENDER_IMAGE_CACHE_CAP_BYTES: usize = 48 * 1024 * 1024;
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(75);
const HERO_INTERVAL: Duration = Duration::from_secs(8);
const HERO_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const HERO_RETRY_LIMIT: u8 = 5;
const HERO_CROSSFADE_DURATION: Duration = Duration::from_millis(750);
const HOME_PREVIEW_ITEM_LIMIT: usize = 24;
const CATALOG_RAIL_ITEM_LIMIT: usize = 20;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let renderer_name = std::env::var("SLINT_BACKEND")
        .ok()
        .and_then(|backend| {
            backend
                .to_ascii_lowercase()
                .strip_prefix("winit-")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "femtovg".to_string());
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer_name.clone())
        .with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_inner_size(slint::winit_030::winit::dpi::LogicalSize::new(
                    1280.0, 800.0,
                ))
                .with_resizable(true)
                .with_min_inner_size(slint::winit_030::winit::dpi::LogicalSize::new(720.0, 480.0))
        })
        .select()?;

    let ui = MainWindow::new()?;
    ui.window()
        .set_rendering_notifier(move |state, graphics_api| {
            if matches!(state, slint::RenderingState::RenderingSetup) {
                tracing::info!(
                    backend = "winit",
                    renderer = %renderer_name,
                    graphics_api = ?graphics_api,
                    "Slint renderer initialized"
                );
            }
        })?;
    ui.set_custom_titlebar(cfg!(target_os = "windows"));
    let preferences_store = PreferencesStore::resolve()?;
    let preferences = match preferences_store.load() {
        Ok(preferences) => preferences,
        Err(error) => {
            tracing::warn!(%error, "could not load saved preferences; using defaults");
            AppPreferences::default()
        }
    };
    let mut engine_config = EngineConfig::default();
    engine_config.worker_threads = usize::from(preferences.worker_threads);
    engine_config.bitmap_ram_cap_bytes = u64::from(preferences.bitmap_ram_cap_mib) * 1024 * 1024;
    let engine = Engine::spawn(engine_config)?;
    let handle = engine.handle();
    let controller = Rc::new(std::cell::RefCell::new(AppState::new(
        engine,
        handle.clone(),
        preferences,
        preferences_store,
    )));
    controller.borrow_mut().request_onboarding_profile();
    controller.borrow_mut().request_recent_searches();
    controller.borrow_mut().request_diagnostics();
    controller.borrow_mut().sync(&ui);

    connect_callbacks(&ui, &controller);
    connect_window_events(&ui, &controller);
    update_system_appearance(&ui, &controller);

    let event_rx = handle.event_rx.clone();
    let weak = ui.as_weak();
    let event_controller = Rc::clone(&controller);
    let event_timer = Timer::default();
    event_timer.start(TimerMode::Repeated, EVENT_POLL_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut events = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        let mut controller = event_controller.borrow_mut();
        if events.into_iter().fold(false, |needs_sync, event| {
            controller.apply_event(event) || needs_sync
        }) {
            controller.sync(&ui);
        }
    });

    let weak = ui.as_weak();
    let hero_controller = Rc::clone(&controller);
    let hero_timer = Timer::default();
    hero_timer.start(TimerMode::Repeated, HERO_RETRY_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = hero_controller.borrow_mut();
        if controller.finish_hero_transition(Instant::now()) {
            controller.sync(&ui);
        }
        if Instant::now() < controller.next_hero_at {
            return;
        }
        if controller.advance_hero() {
            controller.hero_retries = 0;
            controller.next_hero_at = Instant::now() + HERO_INTERVAL;
            controller.sync(&ui);
        } else {
            controller.hero_retries = controller.hero_retries.saturating_add(1);
            controller.next_hero_at = Instant::now() + HERO_RETRY_INTERVAL;
        }
    });

    ui.show()?;
    update_system_appearance(&ui, &controller);
    let event_loop_result = slint::run_event_loop();

    event_timer.stop();
    hero_timer.stop();
    drop(event_timer);
    drop(hero_timer);
    drop(ui);

    if let Some(engine) = controller.borrow_mut().engine.take() {
        engine.shutdown();
    }

    event_loop_result?;
    Ok(())
}

fn apply_theme(ui: &MainWindow, dark: bool) {
    let tokens = ThemeTokens::for_mode(dark);
    let theme = ui.global::<Theme>();
    theme.set_luminous(color_from_rgb(tokens.luminous));
    theme.set_bgCanvas(color_from_rgb(tokens.bg_canvas));
    theme.set_bgSurface(color_from_rgb(tokens.bg_surface));
    theme.set_bgElevated(color_from_rgb(tokens.bg_elevated));
    theme.set_borderSubtle(color_from_rgb(tokens.border_subtle));
    theme.set_textPrimary(color_from_rgb(tokens.text_primary));
    theme.set_textSecondary(color_from_rgb(tokens.text_secondary));
    theme.set_accentPrimary(color_from_rgb(tokens.accent_primary));
    theme.set_accentHover(color_from_rgb(tokens.accent_hover));
    theme.set_accentDeep(color_from_rgb(tokens.accent_deep));
    theme.set_accentWarm(color_from_rgb(tokens.accent_warm));
}

fn color_from_rgb(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

fn connect_callbacks(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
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

    let controller_for_search = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_requested(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search.borrow_mut();
        controller.request_search(query.to_string());
        controller.sync(&ui);
    });

    let controller_for_search_commit = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_committed(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search_commit.borrow_mut();
        controller.record_recent_search(&query);
        controller.sync(&ui);
    });

    let quick_search_timer = Rc::new(Timer::default());
    let idle_timer = Rc::clone(&quick_search_timer);
    let idle_controller = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_quick_search_activity(move || {
        idle_timer.stop();
        let weak = weak.clone();
        let controller = Rc::clone(&idle_controller);
        idle_timer.start(TimerMode::SingleShot, Duration::from_secs(5), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_quick_search_visible() {
                return;
            }
            let query = ui.get_quick_search_query().to_string();
            ui.set_quick_search_visible(false);
            ui.set_quick_search_query(String::new().into());
            if query.trim().chars().count() >= 2 {
                let mut controller = controller.borrow_mut();
                controller.active_page = "Search".into();
                controller.record_recent_search(&query);
                controller.request_search(query);
                controller.sync(&ui);
            }
        });
    });

    let dismiss_timer = Rc::clone(&quick_search_timer);
    ui.on_quick_search_dismissed(move || dismiss_timer.stop());

    let controller_for_search_filter = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_filter_selected(move |filter| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search_filter.borrow_mut();
        controller.search_filter = filter.to_string();
        controller.sync(&ui);
    });

    let controller_for_clear_recent = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_clear_recent_searches(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_clear_recent.borrow_mut();
        controller.recently_viewed.clear();
        controller.sync(&ui);
    });

    let controller_for_clear_history = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_clear_search_history_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_clear_history.borrow_mut();
        controller.clear_search_history();
        controller.sync(&ui);
    });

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

    let controller_for_details = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_details_requested(move |id| {
        let Ok(id) = id.parse::<i64>() else {
            tracing::warn!(id = %id, "invalid title ID from details button");
            return;
        };
        let mut controller = controller_for_details.borrow_mut();
        controller.open_details(TitleId(id));
        if let Some(ui) = weak.upgrade() {
            controller.sync(&ui);
        }
    });

    let controller_for_info = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_image_info_requested(move |id| {
        let Ok(id) = id.parse::<i64>() else {
            tracing::warn!(id = %id, "invalid title ID from info action");
            return;
        };
        let mut controller = controller_for_info.borrow_mut();
        controller.open_details(TitleId(id));
        if let Some(ui) = weak.upgrade() {
            controller.sync(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_add_requested(move |id| {
        tracing::debug!(%id, "watchlist action requested");
        if let Some(ui) = weak.upgrade() {
            ui.set_toast_message("Watchlist actions are not connected yet".into());
        }
    });
    let weak = ui.as_weak();
    ui.on_play_requested(move |id| {
        tracing::debug!(%id, "playback action requested");
        if let Some(ui) = weak.upgrade() {
            ui.set_toast_message("Playback is not connected yet".into());
        }
    });

    let controller_for_tmdb_key = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_tmdb_api_key_save_requested(move |key| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_tmdb_key.borrow_mut();
        controller.save_tmdb_api_key(key.to_string());
        controller.sync(&ui);
    });

    let controller_for_service_secret = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_service_secret_save_requested(move |env_name, value| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_service_secret.borrow_mut();
        controller.save_service_secret(env_name.to_string(), value.to_string());
        controller.sync(&ui);
    });

    let controller_for_export = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_settings_export_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Cozi settings (JSON)", &["json"])
            .set_file_name("cozi-settings.json")
            .save_file()
        else {
            return;
        };
        let mut controller = controller_for_export.borrow_mut();
        let result = controller
            .preferences
            .to_json()
            .and_then(|json| std::fs::write(&path, json).map_err(|error| error.to_string()));
        controller.toast_message = Some(if result.is_ok() {
            format!("Settings exported to {}", path.display())
        } else {
            "Could not export settings JSON".into()
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not export preferences");
        }
        controller.sync(&ui);
    });

    let controller_for_import = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_settings_import_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Cozi settings (JSON)", &["json"])
            .pick_file()
        else {
            return;
        };
        let mut controller = controller_for_import.borrow_mut();
        let result = std::fs::read_to_string(&path)
            .map_err(|error| error.to_string())
            .and_then(|json| AppPreferences::from_json(&json));
        match result {
            Ok(preferences) => {
                controller.apply_preferences(preferences);
                controller.toast_message =
                    Some("Settings imported. Restart to apply performance limits.".into());
            }
            Err(error) => {
                controller.toast_message = Some("Could not import settings JSON".into());
                tracing::warn!(%error, "could not import preferences");
            }
        }
        controller.sync(&ui);
        drop(controller);
        update_system_appearance_from_winit(&weak, &controller_for_import);
    });

    let controller_for_profile_export = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_profile_export_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Cozi profile (JSON)", &["json"])
            .set_file_name("cozi-profile.json")
            .save_file()
        else {
            return;
        };
        let mut controller = controller_for_profile_export.borrow_mut();
        let result = serde_json::to_string_pretty(&controller.onboarding_profile)
            .map_err(|error| error.to_string())
            .and_then(|json| std::fs::write(&path, json).map_err(|error| error.to_string()));
        controller.toast_message = Some(if result.is_ok() {
            "Discovery profile exported".into()
        } else {
            "Could not export discovery profile".into()
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not export discovery profile");
        }
        controller.sync(&ui);
    });

    let controller_for_profile_import = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_profile_import_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Cozi profile (JSON)", &["json"])
            .pick_file()
        else {
            return;
        };
        let mut controller = controller_for_profile_import.borrow_mut();
        let result = std::fs::read_to_string(&path)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                serde_json::from_str::<OnboardingProfile>(&json).map_err(|error| error.to_string())
            });
        match result {
            Ok(mut profile) => {
                profile.country = profile.country.trim().to_ascii_uppercase();
                profile
                    .languages
                    .retain(|language| !language.trim().is_empty());
                if profile.languages.is_empty() {
                    profile.languages.push("en".into());
                }
                controller.onboarding_profile = profile;
                controller.save_onboarding_profile();
                controller.toast_message = Some("Discovery profile imported".into());
            }
            Err(error) => {
                controller.toast_message = Some("Could not import discovery profile".into());
                tracing::warn!(%error, "could not import discovery profile");
            }
        }
        controller.sync(&ui);
    });

    let controller_for_clear_cache = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_clear_cache_requested(move || {
        let confirmed = rfd::MessageDialog::new()
            .set_title("Clear cached catalogs and images?")
            .set_description("Cozi will remove downloaded catalogs, metadata, and cached images. They can be fetched again later.")
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if !matches!(confirmed, rfd::MessageDialogResult::Yes) {
            return;
        }
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_clear_cache.borrow_mut();
        controller.clear_cache();
        controller.sync(&ui);
    });

    let controller_for_delete_data = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_delete_user_data_requested(move || {
        let confirmed = rfd::MessageDialog::new()
            .set_title("Delete personal data?")
            .set_description("This permanently removes your discovery profile, library entries, watch progress, and personal overrides. Cached catalogs are kept.")
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if !matches!(confirmed, rfd::MessageDialogResult::Yes) {
            return;
        }
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_delete_data.borrow_mut();
        controller.delete_user_data();
        controller.sync(&ui);
    });

    let controller_for_card_layout = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_card_layout_changed(move |landscape| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_card_layout.borrow_mut();
        controller.landscape_cards = landscape;
        controller.preferences.landscape_cards = landscape;
        controller.persist_preferences();
        controller.sync(&ui);
    });

    let controller_for_theme = Rc::clone(controller);
    ui.on_theme_mode_changed(move |dark| {
        let mut controller = controller_for_theme.borrow_mut();
        controller.follows_system = false;
        controller.system_dark = dark;
        controller.preferences.theme = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        controller.persist_preferences();
    });

    let controller_for_system = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_follow_system_requested(move || {
        if let Some(ui) = weak.upgrade() {
            let mut controller = controller_for_system.borrow_mut();
            controller.follows_system = true;
            controller.preferences.theme = ThemePreference::System;
            controller.persist_preferences();
            controller.sync(&ui);
        }
        update_system_appearance_from_winit(&weak, &controller_for_system);
    });

    let controller_for_quality = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_image_quality_changed(move |high_quality| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_quality.borrow_mut();
        controller.preferences.image_quality = if high_quality {
            ImageQuality::High
        } else {
            ImageQuality::Standard
        };
        controller.persist_preferences();
        controller.sync(&ui);
    });

    let controller_for_shortcut = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_shortcut_enabled_changed(move |enabled| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_shortcut.borrow_mut();
        controller.preferences.search_shortcut_enabled = enabled;
        controller.persist_preferences();
        controller.sync(&ui);
    });

    let controller_for_performance = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_performance_settings_changed(move |workers, ram_mib| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_performance.borrow_mut();
        controller.preferences.worker_threads = workers.clamp(1, 8) as u8;
        controller.preferences.bitmap_ram_cap_mib = ram_mib.clamp(8, 512) as u16;
        controller.persist_preferences();
        controller.toast_message = Some("Performance settings apply after restarting Cozi".into());
        controller.sync(&ui);
    });

    let controller_for_reset = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_reset_settings_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_reset.borrow_mut();
        controller.preferences = AppPreferences::default();
        controller.follows_system = true;
        controller.landscape_cards = false;
        controller.persist_preferences();
        controller.toast_message = Some("Settings reset to defaults".into());
        controller.sync(&ui);
        drop(controller);
        update_system_appearance_from_winit(&weak, &controller_for_reset);
    });

    let weak = ui.as_weak();
    ui.on_minimize_requested(move || {
        with_native_window(&weak, "minimize", |window| window.set_minimized(true));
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
        with_native_window(&weak, "close", |window| window.set_visible(false));
        if let Err(error) = slint::quit_event_loop() {
            tracing::error!(%error, "failed to quit Slint event loop");
        }
    });

    connect_onboarding_callbacks(ui, controller);
}

fn connect_onboarding_callbacks(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let controller_for_edit = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_edit_onboarding_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_edit.borrow_mut();
        controller.start_onboarding();
        controller.sync(&ui);
    });

    let controller_for_country = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_country_selected(move |country| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_country.borrow_mut();
        controller.set_onboarding_country(country.to_string());
        controller.sync(&ui);
    });

    let controller_for_language = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_language_toggled(move |language| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_language.borrow_mut();
        controller.toggle_onboarding_language(language.to_string());
        controller.sync(&ui);
    });

    let controller_for_content_type = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_content_type_toggled(move |content_type| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_content_type.borrow_mut();
        controller.toggle_onboarding_content_type(&content_type);
        controller.sync(&ui);
    });

    let controller_for_genre = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_genre_toggled(move |genre| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_genre.borrow_mut();
        controller.toggle_onboarding_genre(genre.to_string());
        controller.sync(&ui);
    });

    let controller_for_person = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_person_toggled(move |person_id| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_person.borrow_mut();
        controller.toggle_onboarding_person(&person_id);
        controller.sync(&ui);
    });

    let controller_for_title = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_title_toggled(move |title_id, media_type| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_title.borrow_mut();
        controller.toggle_onboarding_title(&title_id, &media_type);
        controller.sync(&ui);
    });

    let controller_for_search = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_person_search_requested(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search.borrow_mut();
        controller.search_onboarding_people(query.to_string());
        controller.sync(&ui);
    });

    let controller_for_back = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_back_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_back.borrow_mut();
        controller.back_onboarding();
        controller.sync(&ui);
    });

    let controller_for_skip = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_skip_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_skip.borrow_mut();
        controller.skip_onboarding_step();
        controller.sync(&ui);
    });

    let controller_for_next = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_next_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_next.borrow_mut();
        controller.advance_onboarding();
        controller.sync(&ui);
    });
}

fn connect_window_events(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let weak = ui.as_weak();
    let event_controller = Rc::clone(controller);
    #[cfg(target_os = "windows")]
    let native_shell_attached = Rc::new(std::cell::Cell::new(false));
    #[cfg(target_os = "windows")]
    let native_shell_attached_for_event = Rc::clone(&native_shell_attached);
    ui.window().on_winit_window_event(move |window, event| {
        #[cfg(target_os = "windows")]
        if matches!(
            event,
            slint::winit_030::winit::event::WindowEvent::Resized(_)
        ) && !native_shell_attached_for_event.replace(true)
            && let Some(ui) = weak.upgrade()
            && let Err(error) = native_shell::attach(&ui)
        {
            tracing::warn!(%error, "could not configure the native Windows window frame");
        }

        match event {
            slint::winit_030::winit::event::WindowEvent::ThemeChanged(theme) => {
                let mut controller = event_controller.borrow_mut();
                if controller.follows_system {
                    controller.system_dark = *theme == slint::winit_030::winit::window::Theme::Dark;
                    if let Some(ui) = weak.upgrade() {
                        controller.sync(&ui);
                    }
                }
            }
            slint::winit_030::winit::event::WindowEvent::Resized(_)
            | slint::winit_030::winit::event::WindowEvent::Moved(_) => {
                if let Some(ui) = weak.upgrade()
                    && let Some(maximized) =
                        window.with_winit_window(|native_window| native_window.is_maximized())
                {
                    if ui.get_window_maximized() != maximized {
                        ui.set_window_maximized(maximized);
                    }
                }
            }
            _ => {}
        }
        slint::winit_030::EventResult::Propagate
    });
}

fn update_system_appearance(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let Some(dark) = ui
        .window()
        .with_winit_window(|window| window.theme())
        .flatten()
        .map(|theme| theme == slint::winit_030::winit::window::Theme::Dark)
    else {
        return;
    };
    let mut controller = controller.borrow_mut();
    if controller.follows_system {
        controller.system_dark = dark;
        controller.sync(ui);
    }
}

fn update_system_appearance_from_winit(
    weak: &slint::Weak<MainWindow>,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    update_system_appearance(&ui, controller);
}

fn with_native_window(
    weak: &slint::Weak<MainWindow>,
    operation: &'static str,
    action: impl FnOnce(&slint::winit_030::winit::window::Window),
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    if ui.window().with_winit_window(action).is_none() {
        tracing::warn!(operation, "could not access the native window");
    }
}

#[cfg(target_os = "windows")]
mod native_shell {
    use super::MainWindow;
    use slint::ComponentHandle;
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use windows_sys::Win32::Foundation::{
        GetLastError, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM,
    };
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
        HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed,
        NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SW_MAXIMIZE, SW_RESTORE,
        SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN,
        WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCPAINT, WM_SETCURSOR, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    };

    const SUBCLASS_ID: usize = 0x525553545245414D;

    struct NativeShellState {
        ui: slint::Weak<MainWindow>,
        maximize_hovered: Cell<bool>,
    }

    pub fn attach(ui: &MainWindow) -> Result<(), String> {
        let hwnd = ui
            .window()
            .with_winit_window(|window| {
                let handle = window
                    .window_handle()
                    .map_err(|error| format!("get Slint HWND: {error}"))?;
                match handle.as_raw() {
                    RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as HWND),
                    _ => Err("Slint returned a non-Win32 window handle".to_string()),
                }
            })
            .ok_or_else(|| "Slint's Winit window is not available".to_string())??;

        unsafe {
            SetLastError(0);
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            if style == 0 {
                let error = GetLastError();
                if error != 0 {
                    return Err(format!(
                        "get native window style failed with Win32 error {error}"
                    ));
                }
            }
            let style = style as u32
                | WS_CAPTION
                | WS_THICKFRAME
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_SYSMENU;

            SetLastError(0);
            let previous_style = SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
            if previous_style == 0 {
                let error = GetLastError();
                if error != 0 {
                    return Err(format!(
                        "set native window style failed with Win32 error {error}"
                    ));
                }
            }

            let state = Box::into_raw(Box::new(NativeShellState {
                ui: ui.as_weak(),
                maximize_hovered: Cell::new(false),
            }));
            SetLastError(0);
            if SetWindowSubclass(
                hwnd,
                Some(native_subclass_proc),
                SUBCLASS_ID,
                state as usize,
            ) == 0
            {
                let error = GetLastError();
                drop(Box::from_raw(state));
                return Err(format!(
                    "install native window subclass failed with Win32 error {error}"
                ));
            }

            let margins = MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            };
            let result = DwmExtendFrameIntoClientArea(hwnd, &margins);
            if result < 0 {
                return Err(format!(
                    "extend DWM frame failed with HRESULT 0x{:08X}",
                    result as u32
                ));
            }

            let corner_preference = DWMWCP_ROUND;
            let result = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner_preference as *const i32).cast(),
                std::mem::size_of_val(&corner_preference) as u32,
            );
            if result < 0 {
                return Err(format!(
                    "set DWM corner preference failed with HRESULT 0x{:08X}",
                    result as u32
                ));
            }

            if SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            ) == 0
            {
                return Err(format!(
                    "refresh native window frame failed with Win32 error {}",
                    GetLastError()
                ));
            }
        }

        Ok(())
    }

    unsafe extern "system" fn native_subclass_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        subclass_id: usize,
        reference_data: usize,
    ) -> LRESULT {
        if message == WM_NCCALCSIZE {
            if unsafe { IsZoomed(hwnd) } != 0 {
                let rect = if wparam != 0 {
                    unsafe { (lparam as *mut NCCALCSIZE_PARAMS).as_mut() }
                        .map(|params| &mut params.rgrc[0])
                } else {
                    unsafe { (lparam as *mut RECT).as_mut() }
                };
                if let Some(rect) = rect {
                    inset_maximized_client_rect(hwnd, rect);
                }
            }
            return 0;
        }

        if message == WM_NCHITTEST {
            let coordinates = lparam as u32;
            let x = i32::from(coordinates as u16 as i16);
            let y = i32::from((coordinates >> 16) as u16 as i16);

            if unsafe { IsZoomed(hwnd) } != 0 {
                if is_maximize_button(hwnd, x, y) {
                    return HTMAXBUTTON as isize;
                }
                return HTCLIENT as isize;
            }

            let mut bounds = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut bounds) } != 0 {
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let dpi = if dpi == 0 { 96 } else { dpi };
                let edge_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
                .max(1);
                let edge_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
                .max(1);
                let left = x >= bounds.left && x < bounds.left + edge_x;
                let right = x < bounds.right && x >= bounds.right - edge_x;
                let top = y >= bounds.top && y < bounds.top + edge_y;
                let bottom = y < bounds.bottom && y >= bounds.bottom - edge_y;

                let corner = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (_, true, true, _) => Some(HTTOPRIGHT),
                    (true, _, _, true) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    _ => None,
                };
                if let Some(hit) = corner {
                    return hit as isize;
                }
                if is_maximize_button(hwnd, x, y) {
                    return HTMAXBUTTON as isize;
                }

                let edge = match (left, right, top, bottom) {
                    (true, _, _, _) => Some(HTLEFT),
                    (_, true, _, _) => Some(HTRIGHT),
                    (_, _, true, _) => Some(HTTOP),
                    (_, _, _, true) => Some(HTBOTTOM),
                    _ => None,
                };
                if let Some(hit) = edge {
                    return hit as isize;
                }
                if x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom {
                    return HTCLIENT as isize;
                }
            } else {
                return HTCLIENT as isize;
            }
        }

        if message == WM_NCMOUSEMOVE {
            let hovered = wparam == HTMAXBUTTON as usize;
            if hovered && set_maximize_hovered(reference_data, true) {
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if unsafe { TrackMouseEvent(&mut tracking) } == 0 {
                    set_maximize_hovered(reference_data, false);
                    tracing::warn!(
                        error = unsafe { GetLastError() },
                        "could not track maximize-button hover leave"
                    );
                }
            } else if !hovered {
                set_maximize_hovered(reference_data, false);
            }
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCMOUSELEAVE {
            set_maximize_hovered(reference_data, false);
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCLBUTTONDOWN && wparam == HTMAXBUTTON as usize {
            let command = if unsafe { IsZoomed(hwnd) } != 0 {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            unsafe {
                ShowWindow(hwnd, command);
            }
            return 0;
        }

        if message == WM_NCPAINT {
            return 0;
        }

        if message == WM_NCACTIVATE {
            return 1;
        }

        if message == WM_SETCURSOR {
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCDESTROY {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(native_subclass_proc), subclass_id);
                drop(Box::from_raw(reference_data as *mut NativeShellState));
            }
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    fn set_maximize_hovered(reference_data: usize, hovered: bool) -> bool {
        let Some(state) = (unsafe { (reference_data as *const NativeShellState).as_ref() }) else {
            return false;
        };
        let changed = state.maximize_hovered.replace(hovered) != hovered;
        if changed {
            if let Some(ui) = state.ui.upgrade() {
                ui.set_native_maximize_hovered(hovered);
            }
        }
        changed
    }

    fn is_maximize_button(hwnd: HWND, screen_x: i32, screen_y: i32) -> bool {
        let Some((client_x, client_y, client_width, min_y)) =
            client_coordinates(hwnd, screen_x, screen_y)
        else {
            return false;
        };
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let logical_size_to_pixels = |size: i32| (size * dpi as i32 + 48) / 96;
        let button_width = logical_size_to_pixels(46);
        let button_height = logical_size_to_pixels(40);

        client_x >= client_width - button_width * 2
            && client_x < client_width - button_width
            && client_y >= min_y
            && client_y < button_height
    }

    fn client_coordinates(
        hwnd: HWND,
        screen_x: i32,
        screen_y: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut bounds) } == 0 {
            return None;
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let border_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let border_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let maximized = unsafe { IsZoomed(hwnd) } != 0;
        let client_left = bounds.left + if maximized { border_x } else { 0 };
        let client_right = bounds.right - if maximized { border_x } else { 0 };
        let client_top = bounds.top + if maximized { border_y } else { 0 };
        let client_x = screen_x - client_left;
        let client_y = screen_y - client_top;
        let min_y = if maximized { 0 } else { border_y.max(1) };

        Some((client_x, client_y, client_right - client_left, min_y))
    }

    fn inset_maximized_client_rect(hwnd: HWND, rect: &mut RECT) {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let border_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let border_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        rect.left += border_x;
        rect.right -= border_x;
        rect.top += border_y;
        rect.bottom -= border_y;
    }
}

struct AppState {
    home: HomeState,
    home_request: Option<RequestId>,
    watch_providers: Vec<WatchProviderSummary>,
    watch_providers_request: Option<RequestId>,
    watch_provider_model: Option<Rc<VecModel<WatchProviderModel>>>,
    selected_watch_provider: Option<WatchProviderSummary>,
    provider_catalog_request: Option<RequestId>,
    provider_shelves: Vec<Shelf>,
    onboarding_profile: OnboardingProfile,
    onboarding_profile_request: Option<RequestId>,
    onboarding_save_request: Option<RequestId>,
    onboarding_finish_request: Option<RequestId>,
    onboarding_prefetch_request: Option<RequestId>,
    onboarding_search_request: Option<RequestId>,
    onboarding_step: i32,
    onboarding_people: Vec<OnboardingPerson>,
    onboarding_search_people: Vec<OnboardingPerson>,
    onboarding_titles: Vec<OnboardingTitle>,
    onboarding_loading: bool,
    onboarding_error: Option<String>,
    onboarding_search_query: String,
    tmdb_api_key_request: Option<RequestId>,
    service_secret_requests: HashMap<RequestId, String>,
    diagnostics_request: Option<RequestId>,
    cache_clear_request: Option<RequestId>,
    user_data_delete_request: Option<RequestId>,
    cache_stats: String,
    configured_secrets: HashSet<String>,
    toast_message: Option<String>,
    active_page: String,
    images: ImageCache,
    requested_images: HashSet<ImageKey>,
    title_details: HashMap<TitleId, Arc<TitleDetails>>,
    selected_detail: Option<TitleId>,
    requested_details: HashSet<TitleId>,
    requested_rating_details: HashSet<TitleId>,
    detail_requests: HashMap<RequestId, (TitleId, bool)>,
    next_request_id: u64,
    hero_index: usize,
    previous_hero_backdrop: Option<Image>,
    transition_title: Option<TitleId>,
    hero_transition_until: Option<Instant>,
    genre_filter: Option<(MediaKind, u32, RequestId, Option<Arc<Shelf>>)>,
    genre_catalogs: HashMap<MediaKind, Arc<[Genre]>>,
    genre_requests: HashMap<RequestId, MediaKind>,
    anime_genres: Option<Arc<[String]>>,
    anime_genres_request: Option<RequestId>,
    anime_base_catalog_request: Option<RequestId>,
    anime_catalog_request: Option<RequestId>,
    anime_genre_filter: Option<String>,
    anime_shelves: Vec<Shelf>,
    anime_filtered_shelves: Option<Vec<Shelf>>,
    search_query: String,
    search_results: Vec<TitleSummary>,
    search_request: Option<RequestId>,
    search_loading: bool,
    search_filter: String,
    recently_viewed: Vec<TitleSummary>,
    recent_searches: Vec<String>,
    recent_searches_request: Option<RequestId>,
    recent_search_updates: HashSet<RequestId>,
    follows_system: bool,
    system_dark: bool,
    landscape_cards: bool,
    preferences: AppPreferences,
    preferences_store: PreferencesStore,
    hero_retries: u8,
    next_hero_at: Instant,
    engine: Option<Engine>,
    handle: EngineHandle,
}

impl AppState {
    fn request_recent_searches(&mut self) {
        let request_id = self.next_request_id();
        self.recent_searches_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadRecentSearches { request_id }) {
            self.recent_searches_request = None;
            tracing::warn!(%error, "could not load recent search history");
        }
    }

    fn record_recent_search(&mut self, query: &str) {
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

    fn clear_search_history(&mut self) {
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

    fn request_diagnostics(&mut self) {
        let request_id = self.next_request_id();
        self.diagnostics_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::Diagnostics { request_id }) {
            self.diagnostics_request = None;
            tracing::warn!(%error, "could not request cache diagnostics");
        }
    }

    fn save_service_secret(&mut self, env_name: String, value: String) {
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

    fn clear_cache(&mut self) {
        let request_id = self.next_request_id();
        self.cache_clear_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::ClearCache { request_id }) {
            self.cache_clear_request = None;
            self.toast_message = Some("Could not clear cached data".into());
            tracing::warn!(%error, "could not request cache clear");
        }
    }

    fn delete_user_data(&mut self) {
        let request_id = self.next_request_id();
        self.user_data_delete_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::DeleteUserData { request_id }) {
            self.user_data_delete_request = None;
            self.toast_message = Some("Could not delete personal data".into());
            tracing::warn!(%error, "could not request user data deletion");
        }
    }

    fn apply_preferences(&mut self, mut preferences: AppPreferences) {
        preferences.validate();
        self.follows_system = preferences.theme == ThemePreference::System;
        if preferences.theme != ThemePreference::System {
            self.system_dark = preferences.theme == ThemePreference::Dark;
        }
        self.landscape_cards = preferences.landscape_cards;
        self.preferences = preferences;
        self.persist_preferences();
    }

    fn persist_preferences(&mut self) {
        self.preferences.validate();
        if let Err(error) = self.preferences_store.save(&self.preferences) {
            tracing::warn!(%error, "could not persist app preferences");
            self.toast_message = Some("Could not save settings".into());
        }
    }

    fn new(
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

    fn apply_event(&mut self, event: Event) -> bool {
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

    fn sync(&mut self, ui: &MainWindow) {
        let shelves = self.shelves_for_page();
        let genre_loading = self
            .genre_filter
            .as_ref()
            .is_some_and(|(kind, _, _, result)| {
                self.kind_for_page() == Some(*kind) && result.is_none()
            });
        let catalog_page = self.active_page == "Home"
            || self.kind_for_page().is_some()
            || self.active_page == "Trending";
        let anime_catalog_loading = self.active_page == "Anime"
            && shelves.is_empty()
            && (self.anime_base_catalog_request.is_some() || self.anime_catalog_request.is_some());
        let provider_catalog_loading = self.active_page == "Home"
            && self.selected_watch_provider.is_some()
            && self.provider_catalog_request.is_some();
        let content_loading = anime_catalog_loading
            || (shelves.is_empty()
                && (genre_loading
                    || provider_catalog_loading
                    || (catalog_page && self.home_request.is_some())));
        ui.set_content_loading(content_loading);
        let slides = self.hero_slides();
        let active_index = self.hero_index.checked_rem(slides.len()).unwrap_or(0);
        let preview_source: &[Shelf] = if self.active_page != "Home" {
            &[]
        } else if self.selected_watch_provider.is_some() {
            shelves.as_slice()
        } else if self
            .home
            .shelves
            .iter()
            .any(|shelf| shelf.key.0.contains("trending"))
        {
            self.home.shelves.as_ref()
        } else {
            shelves.as_slice()
        };
        let mut preview_ids = HashSet::new();
        let preview_items = preview_source
            .iter()
            .flat_map(|shelf| shelf.items.iter())
            .filter(|item| preview_ids.insert(item.id))
            .take(HOME_PREVIEW_ITEM_LIMIT)
            .cloned()
            .collect::<Vec<_>>();

        if let Some(item) = slides.get(active_index) {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w780") {
                self.request_image(key);
            }
            if let Some(key) = image_key(item, ImageKind::Backdrop, "original") {
                self.request_image(key);
            }
        }

        let provider_image_keys = self
            .watch_providers
            .iter()
            .filter_map(|provider| {
                provider.logo_path.as_ref().map(|path| ImageKey {
                    provider: cozi_core::ProviderId::Tmdb,
                    path: path.clone(),
                    kind: ImageKind::ProviderLogo,
                    size_bucket: "w92".to_string(),
                })
            })
            .collect::<Vec<_>>();
        for key in provider_image_keys {
            self.request_image(key);
        }

        if self.watch_provider_model.is_none() {
            let provider_models = self
                .watch_providers
                .iter()
                .map(|provider| {
                    let image_key = provider.logo_path.as_ref().map(|path| ImageKey {
                        provider: cozi_core::ProviderId::Tmdb,
                        path: path.clone(),
                        kind: ImageKind::ProviderLogo,
                        size_bucket: "w92".to_string(),
                    });
                    let logo = image_key.as_ref().and_then(|key| self.images.get(key));
                    WatchProviderModel {
                        id: provider.id as i32,
                        name: provider.name.clone().into(),
                        has_logo: logo.is_some(),
                        logo: logo.unwrap_or_default(),
                    }
                })
                .collect::<Vec<_>>();
            let model = Rc::new(VecModel::from(provider_models));
            ui.set_watch_providers(ModelRc::new(model.clone()));
            self.watch_provider_model = Some(model);
        }
        ui.set_selected_watch_provider(
            self.selected_watch_provider
                .as_ref()
                .map(|provider| provider.id as i32)
                .unwrap_or_default(),
        );

        for shelf in &shelves {
            for item in shelf.items.iter().take(CATALOG_RAIL_ITEM_LIMIT) {
                if let Some(key) = image_key(item, ImageKind::Poster, self.poster_size_bucket()) {
                    self.request_image(key);
                }
                if self.landscape_cards
                    && let Some(key) = image_key(item, ImageKind::Backdrop, "w780")
                {
                    self.request_image(key);
                }
            }
        }
        for item in slides.iter().take(5) {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w780") {
                self.request_image(key);
            }
        }
        for item in &preview_items {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w500") {
                self.request_image(key);
            }
        }

        if !slides.is_empty() {
            for index in [active_index, (active_index + 1) % slides.len()] {
                if let Some(key) = image_key(&slides[index], ImageKind::Backdrop, "original") {
                    self.request_image(key);
                }
                self.request_details(slides[index].id, false);
            }
        }
        self.retain_active_hero_images(&slides, active_index, &preview_items);

        let shelf_models = shelves
            .iter()
            .map(|shelf| {
                let items = shelf
                    .items
                    .iter()
                    .take(CATALOG_RAIL_ITEM_LIMIT)
                    .map(|item| self.media_model(item, false))
                    .collect::<Vec<_>>();
                ShelfModel {
                    key: shelf.key.0.clone().into(),
                    title: shelf.title.clone().into(),
                    items: ModelRc::new(VecModel::from(items)),
                }
            })
            .collect::<Vec<_>>();
        ui.set_shelves(ModelRc::new(VecModel::from(shelf_models)));

        let search_items = self
            .search_results
            .iter()
            .filter(|item| match self.search_filter.as_str() {
                "Films" => item.kind == MediaKind::Movie,
                "Series" => item.kind == MediaKind::Series,
                "Anime" => item.primary_provider == cozi_core::ProviderId::AniList,
                _ => true,
            })
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        let popular_items = self
            .home
            .shelves
            .iter()
            .find(|shelf| shelf.key.0.contains("trending"))
            .map(|shelf| shelf.items.iter().take(8).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let recent_items = self.recently_viewed.clone();
        for item in search_items
            .iter()
            .chain(popular_items.iter())
            .chain(recent_items.iter())
        {
            if let Some(key) = image_key(item, ImageKind::Poster, self.poster_size_bucket()) {
                self.request_image(key);
            }
        }
        let to_search_model = |controller: &mut Self, item: &TitleSummary| {
            let mut model = controller.media_model(item, false);
            model.landscape = false;
            model
        };
        ui.set_search_results(ModelRc::new(VecModel::from(
            search_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_popular_titles(ModelRc::new(VecModel::from(
            popular_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_popular_loading(self.home_request.is_some() && popular_items.is_empty());
        ui.set_recently_viewed(ModelRc::new(VecModel::from(
            recent_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_recent_searches(ModelRc::new(VecModel::from(
            self.recent_searches
                .iter()
                .cloned()
                .map(slint::SharedString::from)
                .collect::<Vec<_>>(),
        )));
        ui.set_search_query(self.search_query.clone().into());
        ui.set_search_loading(self.search_loading);
        ui.set_search_filter(self.search_filter.clone().into());

        let continue_items = preview_items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let image_key = image_key(item, ImageKind::Backdrop, "w500");
                let image_loading = image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
                let image = image_key
                    .and_then(|key| self.images.get(&key))
                    .unwrap_or_default();
                let logo = self
                    .title_details
                    .get(&item.id)
                    .and_then(|details| logo_image_key(details.as_ref()))
                    .and_then(|key| self.images.get(&key));
                let minutes_left = 94 - (index % 5) * 11;

                ContinueSummary {
                    id: item.id.0.to_string().into(),
                    title: item.title.clone().into(),
                    has_logo: logo.is_some(),
                    logo: logo.unwrap_or_default(),
                    subtitle: format!("{minutes_left} min left").into(),
                    image,
                    progress: 0.35 + (index % 5) as f32 * 0.1,
                    has_progress: true,
                    image_loading,
                }
            })
            .collect::<Vec<_>>();
        ui.set_continue_items(ModelRc::new(VecModel::from(continue_items)));

        let featured = slides.get(active_index);
        ui.set_has_featured(featured.is_some());
        if let Some(item) = featured {
            ui.set_featured_item(self.media_model(item, true));
            let backdrop = image_key(item, ImageKind::Backdrop, "original")
                .and_then(|key| self.images.get(&key))
                .or_else(|| {
                    image_key(item, ImageKind::Backdrop, "w780")
                        .and_then(|key| self.images.get(&key))
                });
            ui.set_has_hero_backdrop(backdrop.is_some());
            ui.set_hero_backdrop(backdrop.unwrap_or_default());
            let logo = self
                .title_details
                .get(&item.id)
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key));
            ui.set_has_hero_logo(logo.is_some());
            ui.set_hero_logo(logo.unwrap_or_default());
            let previous = if self.transition_title == Some(item.id) {
                self.previous_hero_backdrop.clone()
            } else {
                None
            };
            ui.set_has_previous_hero_backdrop(previous.is_some());
            ui.set_previous_hero_backdrop(previous.unwrap_or_default());
        } else {
            ui.set_featured_item(MediaSummary::default());
            ui.set_has_hero_backdrop(false);
            ui.set_hero_backdrop(Image::default());
            ui.set_has_hero_logo(false);
            ui.set_hero_logo(Image::default());
            ui.set_has_previous_hero_backdrop(false);
            ui.set_previous_hero_backdrop(Image::default());
        }
        ui.set_active_slide(active_index as i32);
        ui.set_total_slides(slides.len().max(1) as i32);
        ui.set_hero_transition_id(self.hero_index as i32);
        ui.set_slide_indicators(ModelRc::new(VecModel::from(
            (0..slides.len())
                .map(|index| index == active_index)
                .collect::<Vec<_>>(),
        )));

        self.sync_page_properties(ui, !slides.is_empty() || (catalog_page && content_loading));
        let selected_details = self
            .selected_detail
            .and_then(|id| self.title_details.get(&id));
        let selected_anime = self.selected_detail.and_then(|id| self.anime_summary(id));
        ui.set_has_detail(selected_details.is_some() || selected_anime.is_some());
        ui.set_details_loading(self.selected_detail.is_some_and(|id| {
            self.detail_requests
                .values()
                .any(|(requested, _)| *requested == id)
        }));
        ui.set_detail_title(
            selected_details
                .map(|details| details.summary.title.clone())
                .or_else(|| selected_anime.map(|item| item.title.clone()))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_metadata(
            selected_details
                .map(|details| detail_metadata(details.as_ref()))
                .or_else(|| {
                    selected_anime.map(|item| {
                        item.year
                            .map(|year| format!("{year}  ·  Anime"))
                            .unwrap_or_else(|| "Anime".to_string())
                    })
                })
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_genres(
            selected_details
                .map(|details| details.genres.join("  ·  "))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_overview(
            selected_details
                .map(|details| details.summary.overview.clone())
                .or_else(|| selected_anime.map(|item| item.overview.clone()))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_cast(
            selected_details
                .map(|details| {
                    details
                        .credits
                        .iter()
                        .take(8)
                        .map(|credit| credit.name.as_str())
                        .collect::<Vec<_>>()
                        .join("  ·  ")
                })
                .unwrap_or_default()
                .into(),
        );
        ui.set_status_text(self.home.status.clone().unwrap_or_default().into());
        ui.set_has_status(self.home.status.is_some());
        let selected_genre = if self.active_page == "Anime" {
            self.anime_genre_filter.clone().unwrap_or_default()
        } else {
            self.genre_filter
                .as_ref()
                .filter(|(kind, _, _, _)| self.kind_for_page() == Some(*kind))
                .map(|(_, id, _, _)| id.to_string())
                .unwrap_or_default()
        };
        ui.set_selected_genre(selected_genre.into());
        ui.set_genres(ModelRc::new(VecModel::from(self.genre_options())));
        ui.set_onboarding_step(self.onboarding_step);
        ui.set_onboarding_countries(ModelRc::new(VecModel::from(onboarding_country_choices(
            &self.onboarding_profile.country,
        ))));
        ui.set_onboarding_languages(ModelRc::new(VecModel::from(onboarding_language_choices(
            &self.onboarding_profile.languages,
        ))));
        ui.set_onboarding_content_types(ModelRc::new(VecModel::from(onboarding_content_choices(
            &self.onboarding_profile.content_types,
        ))));
        ui.set_onboarding_genres(ModelRc::new(VecModel::from(onboarding_genre_choices(
            &self.onboarding_profile.favorite_genres,
        ))));

        if self.active_page == "Onboarding" {
            let person_image_keys = self
                .onboarding_people
                .iter()
                .chain(self.onboarding_search_people.iter())
                .take(36)
                .filter_map(onboarding_person_image_key)
                .collect::<Vec<_>>();
            for key in person_image_keys {
                self.request_image(key);
            }
            let title_image_keys = self
                .onboarding_titles
                .iter()
                .take(24)
                .filter_map(onboarding_title_image_key)
                .collect::<Vec<_>>();
            for key in title_image_keys {
                self.request_image(key);
            }
        }

        let selected_people = self.onboarding_profile.favorite_person_ids.clone();
        let mut suggested_person_models = Vec::with_capacity(self.onboarding_people.len());
        for person in self.onboarding_people.clone() {
            let image_key = onboarding_person_image_key(&person);
            let profile = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_profile = profile.is_some();
            let profile_loading = !has_profile
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let initials = person
                .name
                .split_whitespace()
                .filter_map(|part| part.chars().next())
                .take(2)
                .collect::<String>();
            suggested_person_models.push(OnboardingPersonOption {
                id: person.id.to_string().into(),
                name: person.name.clone().into(),
                department: person.department.clone().into(),
                initials: initials.into(),
                profile: profile.unwrap_or_default(),
                has_profile,
                profile_loading,
                selected: selected_people.contains(&person.id),
            });
        }

        let mut search_person_models = Vec::with_capacity(self.onboarding_search_people.len());
        for person in self.onboarding_search_people.clone() {
            let image_key = onboarding_person_image_key(&person);
            let profile = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_profile = profile.is_some();
            let profile_loading = !has_profile
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let initials = person
                .name
                .split_whitespace()
                .filter_map(|part| part.chars().next())
                .take(2)
                .collect::<String>();
            search_person_models.push(OnboardingPersonOption {
                id: person.id.to_string().into(),
                name: person.name.clone().into(),
                department: person.department.clone().into(),
                initials: initials.into(),
                profile: profile.unwrap_or_default(),
                has_profile,
                profile_loading,
                selected: selected_people.contains(&person.id),
            });
        }

        let selected_titles = self.onboarding_profile.seed_media_ids.clone();
        let mut title_models = Vec::with_capacity(self.onboarding_titles.len().min(24));
        for title in self.onboarding_titles.iter().take(24) {
            let image_key = onboarding_title_image_key(title);
            let poster = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_poster = poster.is_some();
            let poster_loading = !has_poster
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let selected = selected_titles
                .iter()
                .any(|id| id.id == title.id && id.media_type == title.media_type);
            let detail = [
                title.year.map(|year| year.to_string()),
                title.original_language.clone(),
                title.vote_average.map(|rating| format!("{rating:.1}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ·  ");
            title_models.push(OnboardingTitleOption {
                id: title.id.to_string().into(),
                media_type: title.media_type.as_db_str().into(),
                title: title.title.clone().into(),
                detail: detail.into(),
                poster: poster.unwrap_or_default(),
                has_poster,
                poster_loading,
                selected,
                outside_preferences: title.outside_preferences,
            });
        }
        ui.set_onboarding_people(ModelRc::new(VecModel::from(suggested_person_models)));
        ui.set_onboarding_search_people(ModelRc::new(VecModel::from(search_person_models)));
        ui.set_onboarding_titles(ModelRc::new(VecModel::from(title_models)));
        ui.set_onboarding_search_query(self.onboarding_search_query.clone().into());
        ui.set_onboarding_loading(self.onboarding_loading);
        ui.set_onboarding_error(self.onboarding_error.clone().unwrap_or_default().into());
        ui.set_dark_mode(self.system_dark);
        apply_theme(ui, self.system_dark);
        ui.set_follows_system(self.follows_system);
        ui.set_landscape_cards(self.landscape_cards);
        ui.set_image_quality_high(self.preferences.image_quality == ImageQuality::High);
        ui.set_cache_stats(self.cache_stats.clone().into());
        ui.set_tmdb_key_configured(self.configured_secrets.contains("TMDB_API_KEY"));
        ui.set_tmdb_backup_configured(self.configured_secrets.contains("TMDB_API_KEY_BACKUP"));
        ui.set_trakt_key_configured(self.configured_secrets.contains("TRAKT_CLIENT_ID"));
        ui.set_mdblist_key_configured(self.configured_secrets.contains("MDBLIST_API_KEY"));
        ui.set_tvdb_key_configured(self.configured_secrets.contains("TVDB_API_KEY"));
        ui.set_fanart_key_configured(self.configured_secrets.contains("FANART_API_KEY"));
        ui.set_omdb_key_configured(self.configured_secrets.contains("OMDB_API_KEY"));
        ui.set_anilist_key_configured(self.configured_secrets.contains("ANILIST_CLIENT_ID"));
        ui.set_worker_threads(self.preferences.worker_threads as i32);
        ui.set_bitmap_ram_cap_mib(self.preferences.bitmap_ram_cap_mib as i32);
        ui.set_search_shortcut_enabled(self.preferences.search_shortcut_enabled);
        ui.set_active_page(self.active_page.clone().into());
        if let Some(message) = self.toast_message.take() {
            ui.set_toast_message(message.into());
        }
    }

    fn sync_page_properties(&self, ui: &MainWindow, has_featured: bool) {
        let spec = pages::spec(&self.active_page);
        ui.set_page_title(spec.title.into());
        ui.set_page_description(spec.description.into());
        ui.set_empty_title(spec.empty_title.into());
        ui.set_empty_description(spec.empty_description.into());
        ui.set_heading_top(if has_featured { 12.0_f32 } else { 72.0_f32 }.into());
    }

    fn poster_size_bucket(&self) -> &'static str {
        if self.preferences.image_quality == ImageQuality::High {
            "w500"
        } else {
            "w342"
        }
    }

    fn media_model(&mut self, item: &TitleSummary, featured: bool) -> MediaSummary {
        let poster_key = (!featured)
            .then(|| image_key(item, ImageKind::Poster, self.poster_size_bucket()))
            .flatten();
        let poster = poster_key.as_ref().and_then(|key| self.images.get(key));
        let poster_loading = poster.is_none()
            && poster_key
                .as_ref()
                .is_some_and(|key| self.requested_images.contains(key));
        let backdrop_key = if featured {
            image_key(item, ImageKind::Backdrop, "original")
        } else if self.landscape_cards {
            image_key(item, ImageKind::Backdrop, "w780")
        } else {
            None
        };
        let preview_backdrop = featured
            .then(|| image_key(item, ImageKind::Backdrop, "w780"))
            .flatten()
            .and_then(|key| self.images.get(&key));
        let backdrop = backdrop_key
            .as_ref()
            .and_then(|key| self.images.get(key))
            .or(preview_backdrop);
        let backdrop_loading = backdrop.is_none()
            && backdrop_key
                .as_ref()
                .is_some_and(|key| self.requested_images.contains(key));
        let details = self.title_details.get(&item.id);
        let logo = if featured {
            details
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key))
        } else {
            None
        };
        let kind_label = match (item.primary_provider, item.kind) {
            (cozi_core::ProviderId::AniList, _) => "Anime",
            (_, MediaKind::Series) => "Series",
            _ => "Movie",
        };
        let subtitle = match item.year {
            Some(year) => format!("{year}  ·  {kind_label}"),
            None => kind_label.to_string(),
        };
        let details_ref = details.map(Arc::as_ref);
        let metadata = hero_metadata(item, details_ref);
        let rating = item
            .vote_average
            .filter(|rating| rating.is_finite() && *rating > 0.0)
            .map(|rating| format!("{rating:.1}"));
        let tmdb_rating = (item.primary_provider == cozi_core::ProviderId::Tmdb)
            .then(|| rating.clone())
            .flatten();
        let anilist_rating = (item.primary_provider == cozi_core::ProviderId::AniList)
            .then(|| rating.clone())
            .flatten();
        let imdb_rating = external_rating(details_ref, "imdb");
        let rt_rating = external_rating(details_ref, "rotten tomatoes");
        let overview = hero_overview(item, details_ref);

        let has_poster = poster.is_some();
        let has_backdrop = backdrop.is_some();
        let has_logo = logo.is_some();
        MediaSummary {
            id: item.id.0.to_string().into(),
            title: item.title.clone().into(),
            subtitle: subtitle.into(),
            kind_label: kind_label.to_uppercase().into(),
            initials: item.title.chars().take(2).collect::<String>().into(),
            has_poster,
            has_backdrop,
            poster_loading,
            backdrop_loading,
            landscape: self.landscape_cards && !featured,
            poster: poster.unwrap_or_default(),
            backdrop: backdrop.unwrap_or_default(),
            logo: logo.unwrap_or_default(),
            has_logo,
            metadata: metadata.into(),
            has_tmdb_rating: tmdb_rating.is_some(),
            tmdb_rating: tmdb_rating.unwrap_or_default().into(),
            has_anilist_rating: anilist_rating.is_some(),
            anilist_rating: anilist_rating.unwrap_or_default().into(),
            has_imdb_rating: imdb_rating.is_some(),
            imdb_rating: imdb_rating.unwrap_or_default().into(),
            has_rt_rating: rt_rating.is_some(),
            rt_rating: rt_rating.unwrap_or_default().into(),
            overview: overview.into(),
        }
    }

    fn home_hero_items(&self, shelf_key: &str, kind: MediaKind) -> Vec<TitleSummary> {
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

    fn hero_slides(&self) -> Vec<TitleSummary> {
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

    fn shelves_for_page(&self) -> Vec<Shelf> {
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

    fn save_tmdb_api_key(&mut self, key: String) {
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

    fn request_onboarding_profile(&mut self) {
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

    fn start_onboarding(&mut self) {
        self.onboarding_step = 0;
        self.active_page = "Onboarding".into();
        self.onboarding_profile.completed = false;
        self.onboarding_error = None;
        self.save_onboarding_profile();
        if self.onboarding_people.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::People);
        }
    }

    fn set_onboarding_country(&mut self, country: String) {
        if self.onboarding_profile.country == country {
            return;
        }
        self.onboarding_profile.country = country;
        self.onboarding_preferences_changed(OnboardingPrefetchStep::People);
    }

    fn toggle_onboarding_language(&mut self, language: String) {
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

    fn toggle_onboarding_content_type(&mut self, content_type: &str) {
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

    fn toggle_onboarding_genre(&mut self, genre: String) {
        let genres = &mut self.onboarding_profile.favorite_genres;
        if genres.iter().any(|selected| selected == &genre) {
            genres.retain(|selected| selected != &genre);
        } else {
            genres.push(genre);
        }
        self.onboarding_preferences_changed(OnboardingPrefetchStep::Titles);
    }

    fn toggle_onboarding_person(&mut self, person_id: &str) {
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

    fn toggle_onboarding_title(&mut self, title_id: &str, media_type: &str) {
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

    fn search_onboarding_people(&mut self, query: String) {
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

    fn back_onboarding(&mut self) {
        self.onboarding_step = self.onboarding_step.saturating_sub(1).max(0);
        self.onboarding_error = None;
        self.save_onboarding_profile();
    }

    fn skip_onboarding_step(&mut self) {
        if self.onboarding_step >= 3 {
            self.finish_onboarding(true);
        } else {
            self.advance_onboarding_step();
        }
    }

    fn advance_onboarding(&mut self) {
        if self.onboarding_step >= 3 {
            self.finish_onboarding(false);
        } else {
            self.advance_onboarding_step();
        }
    }

    fn advance_onboarding_step(&mut self) {
        self.onboarding_step = (self.onboarding_step + 1).min(3);
        self.onboarding_error = None;
        self.save_onboarding_profile();
        if self.onboarding_step == 2 && self.onboarding_people.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::People);
        } else if self.onboarding_step == 3 && self.onboarding_titles.is_empty() {
            self.request_onboarding_prefetch(OnboardingPrefetchStep::Titles);
        }
    }

    fn finish_onboarding(&mut self, skipped: bool) {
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

    fn onboarding_preferences_changed(&mut self, step: OnboardingPrefetchStep) {
        self.onboarding_profile.completed = false;
        self.onboarding_profile.seed_media_ids.clear();
        self.onboarding_titles.clear();
        self.save_onboarding_profile();
        self.request_onboarding_prefetch(step);
    }

    fn save_onboarding_profile(&mut self) {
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

    fn request_onboarding_prefetch(&mut self, step: OnboardingPrefetchStep) {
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

    fn request_watch_providers(&mut self) {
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

    fn select_watch_provider(&mut self, provider_id: u32) {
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

    fn request_genres(&mut self, kind: MediaKind) {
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

    fn genre_options(&self) -> Vec<GenreOption> {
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

    fn kind_for_page(&self) -> Option<MediaKind> {
        pages::media_kind(&self.active_page)
    }

    fn request_anime_genres(&mut self) {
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

    fn request_anime_catalog(&mut self, genre: Option<String>) {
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

    fn select_genre(&mut self, genre: &str) {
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

    fn open_details(&mut self, title_id: TitleId) {
        self.selected_detail = Some(title_id);
        if let Some(summary) = self.find_title_summary(title_id).cloned() {
            self.recently_viewed.retain(|item| item.id != title_id);
            self.recently_viewed.insert(0, summary);
            self.recently_viewed.truncate(12);
        }
        self.active_page = "Details".to_string();
        self.request_details(title_id, true);
    }

    fn find_title_summary(&self, title_id: TitleId) -> Option<&TitleSummary> {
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

    fn anime_summary(&self, title_id: TitleId) -> Option<&TitleSummary> {
        self.anime_shelves
            .iter()
            .chain(self.anime_filtered_shelves.iter().flatten())
            .flat_map(|shelf| shelf.items.iter())
            .find(|item| item.id == title_id)
    }

    fn request_details(&mut self, title_id: TitleId, include_external_ratings: bool) {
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

    fn request_search(&mut self, query: String) {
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

    fn refresh_home(&mut self) {
        let request_id = self.next_request_id();
        self.home_request = Some(request_id);
        if let Err(error) = self.handle.send(Command::LoadHome { request_id }) {
            self.home_request = None;
            tracing::warn!(%error, "could not send home refresh request");
        }
    }

    fn request_image(&mut self, key: ImageKey) {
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

    fn advance_hero(&mut self) -> bool {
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

    fn finish_hero_transition(&mut self, now: Instant) -> bool {
        if self.hero_transition_until.is_some_and(|until| now >= until) {
            self.hero_transition_until = None;
            self.previous_hero_backdrop = None;
            self.transition_title = None;
            return true;
        }
        false
    }

    fn retain_active_hero_images(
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

    fn next_request_id(&mut self) -> RequestId {
        let request_id = RequestId(self.next_request_id);
        self.next_request_id = self.next_request_id.saturating_add(1);
        request_id
    }
}

#[derive(Default)]
struct ImageCache {
    images: HashMap<ImageKey, Image>,
    sizes: HashMap<ImageKey, usize>,
    order: VecDeque<ImageKey>,
    bytes: usize,
}

impl ImageCache {
    fn clear(&mut self) {
        self.images.clear();
        self.sizes.clear();
        self.order.clear();
        self.bytes = 0;
    }

    fn contains(&self, key: &ImageKey) -> bool {
        self.images.contains_key(key)
    }

    fn get(&mut self, key: &ImageKey) -> Option<Image> {
        let image = self.images.get(key)?.clone();
        self.order.retain(|cached| cached != key);
        self.order.push_back(key.clone());
        Some(image)
    }

    fn insert(&mut self, key: ImageKey, image: Image, byte_size: usize) {
        if byte_size > RENDER_IMAGE_CACHE_CAP_BYTES {
            tracing::warn!(byte_size, "image exceeds the UI image cache byte limit");
            return;
        }
        if let Some(previous_size) = self.sizes.remove(&key) {
            self.bytes -= previous_size;
            self.images.remove(&key);
            self.order.retain(|cached| cached != &key);
        }
        self.images.insert(key.clone(), image);
        self.sizes.insert(key.clone(), byte_size);
        self.order.push_back(key);
        self.bytes += byte_size;

        while self.bytes > RENDER_IMAGE_CACHE_CAP_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(size) = self.sizes.remove(&oldest) {
                self.images.remove(&oldest);
                self.bytes -= size;
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&ImageKey) -> bool) {
        self.images.retain(|key, _| keep(key));
        self.sizes.retain(|key, _| keep(key));
        self.order.retain(|key| keep(key));
        self.bytes = self.sizes.values().sum();
    }
}

fn onboarding_country_choices(selected: &str) -> Vec<OnboardingChoice> {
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

fn onboarding_language_choices(selected: &[String]) -> Vec<OnboardingChoice> {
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

fn onboarding_content_choices(selected: &[OnboardingContentType]) -> Vec<OnboardingChoice> {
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

fn onboarding_genre_choices(selected: &[String]) -> Vec<OnboardingChoice> {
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

fn onboarding_person_image_key(person: &OnboardingPerson) -> Option<ImageKey> {
    Some(ImageKey {
        provider: cozi_core::ProviderId::Tmdb,
        path: person.profile_path.clone()?,
        kind: ImageKind::Profile,
        size_bucket: "w185".into(),
    })
}

fn onboarding_title_image_key(title: &OnboardingTitle) -> Option<ImageKey> {
    Some(ImageKey {
        provider: cozi_core::ProviderId::Tmdb,
        path: title.poster_path.clone()?,
        kind: ImageKind::Poster,
        size_bucket: "w342".into(),
    })
}

fn image_key(item: &TitleSummary, kind: ImageKind, size_bucket: &str) -> Option<ImageKey> {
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

fn logo_image_key(details: &TitleDetails) -> Option<ImageKey> {
    Some(ImageKey {
        provider: details
            .logo_provider
            .unwrap_or(details.summary.primary_provider),
        path: details.logo_path.clone()?,
        kind: ImageKind::Logo,
        size_bucket: "w500".to_string(),
    })
}

fn detail_metadata(details: &TitleDetails) -> String {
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

fn hero_metadata(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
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

fn external_rating(details: Option<&TitleDetails>, source_name: &str) -> Option<String> {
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

fn hero_overview(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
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
