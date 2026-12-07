fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "get_app_info",
        "health_check",
        "start_task",
        "cancel_task",
        "submit_approval",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("Tauri configuration failed");
}
