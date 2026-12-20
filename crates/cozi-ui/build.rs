use std::path::PathBuf;

fn main() {
    for path in [
        "ui/app.slint",
        "ui/pages/search.slint",
        "ui/pages/empty_state.slint",
        "ui/pages/settings.slint",
        "ui/pages/settings_general.slint",
        "ui/pages/settings_themes.slint",
        "ui/pages/settings_artwork.slint",
        "ui/pages/settings_services.slint",
        "ui/pages/settings_discovery_profile.slint",
        "ui/pages/settings_data_storage.slint",
        "ui/pages/settings_performance.slint",
        "ui/pages/settings_about.slint",
        "ui/pages/onboarding.slint",
        "ui/pages/home.slint",
        "ui/pages/movies.slint",
        "ui/pages/tv.slint",
        "ui/pages/anime.slint",
        "ui/pages/details.slint",
        "ui/theme.slint",
        "ui/models.slint",
        "ui/components/continue_card.slint",
        "ui/components/continue_history_rail.slint",
        "ui/components/continue_wheel.slint",
        "ui/components/app_chrome.slint",
        "ui/components/catalog_page.slint",
        "ui/components/context_menu.slint",
        "ui/components/genre_chip.slint",
        "ui/components/hero_loading_skeleton.slint",
        "ui/components/watch_provider_rail.slint",
        "ui/components/toast.slint",
        "ui/components/hero_banner.slint",
        "ui/components/media_card.slint",
        "ui/components/media_rail.slint",
        "ui/components/sidebar.slint",
        "ui/components/skeleton_block.slint",
        "ui/components/skeleton_media_card.slint",
        "ui/components/setting_row.slint",
        "ui/components/setting_toggle.slint",
        "ui/components/setting_segmented.slint",
        "ui/components/setting_section_header.slint",
        "ui/components/service_key_row.slint",
        "ui/components/top_bar.slint",
        "assets/icons/home.svg",
        "assets/icons/sparkles.svg",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let include_paths = [manifest_dir.join("ui")];
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_include_paths(include_paths.into());

    slint_build::compile_with_config("ui/app.slint", config)
        .expect("failed to compile Slint application");
}
