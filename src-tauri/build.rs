// The app's own commands get permissions (allow-door-stations, allow-hub-request, …), so the capability grants them by
// name, to the app's own window only.
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "door_stations",
            "door_request",
            "hub_signed_in",
            "hub_sign_in",
            "hub_sign_out",
            "hub_request",
            "hub_stream_open",
            "hub_stream_close",
        ]),
    ))
    .expect("tauri build failed");
}
