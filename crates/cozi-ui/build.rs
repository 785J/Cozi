use std::path::PathBuf;

fn main() {
    for path in [
        "ui/app.slint",
        "ui/pages/search_page.slint",
        "ui/pages/empty_state.slint",
        "ui/pages/settings_page.slint",
        "ui/pages/onboarding_page.slint",
        "ui/theme.slint",
        "ui/models.slint",
        "ui/components/continue_card.slint",
        "ui/components/continue_wheel.slint",
        "ui/components/hero_banner.slint",
        "ui/components/media_card.slint",
        "ui/components/media_rail.slint",
        "ui/components/sidebar.slint",
        "ui/components/skeleton_block.slint",
        "ui/components/skeleton_media_card.slint",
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
