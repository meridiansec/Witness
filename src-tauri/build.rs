use std::path::PathBuf;

fn main() {
    let mut attributes = tauri_build::Attributes::new();

    if is_windows_msvc() {
        // Tauri normally embeds its Windows app manifest as a resource, which only reaches the app
        // executable. Test executables then start without it and fail with
        // STATUS_ENTRYPOINT_NOT_FOUND, because the native dialogs need Common Controls v6.
        // Embed the same manifest through the linker instead, so every executable gets it.
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }

    if let Err(error) = tauri_build::try_build(attributes) {
        println!("{error:#}");
        std::process::exit(1);
    }
}

fn is_windows_msvc() -> bool {
    std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
}
