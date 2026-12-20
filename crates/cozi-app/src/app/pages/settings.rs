use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "",
        description: "",
        empty_title: "",
        empty_description: "",
        media_kind: None,
    }
}

use std::rc::Rc;

use super::super::controller::AppState;
use super::super::preferences::{AppPreferences, ImageQuality, ThemePreference};
use super::super::window;
use cozi_core::OnboardingProfile;
use cozi_ui::MainWindow;
use slint::ComponentHandle;

pub(in crate::app) fn connect_callbacks(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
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
        window::update_system_appearance_from_winit(&weak, &controller_for_import);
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
        window::update_system_appearance_from_winit(&weak, &controller_for_system);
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
        window::update_system_appearance_from_winit(&weak, &controller_for_reset);
    });
}
