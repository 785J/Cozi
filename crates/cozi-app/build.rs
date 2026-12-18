use std::path::PathBuf;

fn main() {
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
