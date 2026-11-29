fn main() {
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
    let icon_dst = out_dir.join("icon.ico");
    if std::path::Path::new("icons/icon.ico").exists() {
        let _ = std::fs::copy("icons/icon.ico", &icon_dst);
    }

    let windows = tauri_build::WindowsAttributes::new().window_icon_path(icon_dst);
    let attrs = tauri_build::Attributes::new().windows_attributes(windows);
    tauri_build::try_build(attrs).expect("failed to run tauri-build");
}
