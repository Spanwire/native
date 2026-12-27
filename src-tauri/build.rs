// The app's own commands get permissions (allow-door-stations, allow-hub-request, …), so the capability grants them by
// name, to the app's own window only.
const COMMANDS: &[&str] = &[
    "door_stations",
    "door_request",
    "hub_signed_in",
    "hub_sign_in",
    "hub_sign_out",
    "hub_request",
    "hub_stream_open",
    "hub_stream_close",
    "push_apple_on",
    "push_apple_off",
    "push_opened",
    "hub_socket_open",
    "hub_socket_send",
    "hub_socket_close",
];

// The acceptance build's report too (src-tauri/tauri.acceptance.conf.json grants it); a release has no such command.
const ACCEPTANCE: &[&str] = &[
    "door_stations",
    "door_request",
    "hub_signed_in",
    "hub_sign_in",
    "hub_sign_out",
    "hub_request",
    "hub_stream_open",
    "hub_stream_close",
    "hub_socket_open",
    "hub_socket_send",
    "hub_socket_close",
    "acceptance_report",
];

fn main() {
    let commands = if std::env::var_os("CARGO_FEATURE_ACCEPTANCE").is_some() {
        ACCEPTANCE
    } else {
        COMMANDS
    };
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("tauri build failed");
}
