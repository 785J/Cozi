use std::path::PathBuf;

fn main() {
    for path in [
        "ui/app.slint",
        "ui/pages/search_page.slint",
        "ui/pages/settings_page.slint",
        "../cozi-theme/ui/theme.slint",
        "../cozi-ui/ui/models.slint",
        "../cozi-ui/ui/components/continue_card.slint",
        "../cozi-ui/ui/components/hero_banner.slint",
        "../cozi-ui/ui/components/media_card.slint",
        "../cozi-ui/ui/components/media_rail.slint",
        "../cozi-ui/ui/components/sidebar.slint",
        "../cozi-ui/ui/components/top_bar.slint",
        "../cozi-ui/ui/pages/onboarding_page.slint",
        "../cozi-ui/assets/icons/home.svg",
        "../cozi-ui/assets/icons/sparkles.svg",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let include_paths = [
        manifest_dir.join("../cozi-theme/ui"),
        manifest_dir.join("../cozi-ui/ui"),
    ];
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_include_paths(include_paths.into());

    slint_build::compile_with_config("ui/app.slint", config)
        .expect("failed to compile Slint application");
}
