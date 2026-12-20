use std::rc::Rc;
use std::time::Instant;

use cozi_core::EngineConfig;
use cozi_engine::Engine;
use cozi_ui::MainWindow;
use slint::{ComponentHandle, Timer, TimerMode};

use super::controller::{
    AppState, EVENT_POLL_INTERVAL, HERO_INTERVAL, HERO_RETRY_INTERVAL, connect_callbacks,
};
use super::preferences::{AppPreferences, PreferencesStore};
use super::window;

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
    window::connect_window_events(&ui, &controller);
    window::update_system_appearance(&ui, &controller);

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
    window::update_system_appearance(&ui, &controller);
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
