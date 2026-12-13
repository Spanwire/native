// The app's own commands get permissions (allow-door-stations, allow-door-request), so the capability grants them by
// name, to the app's own window only.
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["door_stations", "door_request"]),
    ))
    .expect("tauri build failed");
}
