//! Spanwire's app (ADR 0069 in Spanwire/spanwire): the web UI, bundled, in a window that takes the platform's frame,
//! with this machine's stations from their local doors. The web view shows only what the app bundles; any other
//! address opens in the system browser, so no code from the hub or another site ever sees a local station's data.
//!
//! On a computer it reaches this machine's stations through their local doors and gives the page the window's frame.
//! On the iPhone there are no stations and no window to move: what only a computer has is left out by platform
//! (`desktop`), so the page sees only the hub's part of the bridge and shows what the hub may see.

#[cfg(desktop)]
mod door;
mod hub;
mod phone;
// Tested in every build; in the app only with the apple-push feature.
#[cfg(any(feature = "apple-push", test))]
mod push;
#[cfg(target_os = "ios")]
mod sheet;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager, Url, WebviewUrl, WebviewWindowBuilder};
#[cfg(not(feature = "acceptance"))]
use tauri_plugin_opener::OpenerExt;

/// Where the macOS window buttons sit: centered in the web UI's 52 px top row. tao makes the buttons' title bar view
/// 14 px (a button) + Y tall and leaves each button where AppKit put it in that view, about 9 px above its bottom on
/// macOS 26, so the buttons' center is Y + 14 - 9 - 7 from the top: 28 puts it at 26, the row's center. With 19 it
/// was at 17, above the side bar's mark.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_X: f64 = 20.0;
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_Y: f64 = 28.0;

/// The platform the page is told, as `spanwireNative.platform` and a class on its root.
const PLATFORM: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(target_os = "windows") {
    "windows"
} else if cfg!(target_os = "ios") {
    "ios"
} else if cfg!(target_os = "android") {
    "android"
} else {
    "linux"
};

/// The bridge, told its platform and, on the iPhone, the person's text size (phone.rs).
fn bridge() -> String {
    #[cfg(target_os = "ios")]
    let text_size = phone::text_size();
    #[cfg(not(target_os = "ios"))]
    let text_size = 1.0;
    include_str!("bridge.js")
        .replace("__SPANWIRE_PLATFORM__", PLATFORM)
        .replace(
            "__SPANWIRE_APPLE_PUSH__",
            if cfg!(feature = "apple-push") {
                "on"
            } else {
                "off"
            },
        )
        .replace("__SPANWIRE_TEXT_SIZE__", &text_size.to_string())
}

/// Every station with an open door, as the page's `spanwireNative.stations`.
#[cfg(desktop)]
#[tauri::command]
fn door_stations(doors: tauri::State<'_, door::Doors>) -> Value {
    doors.snapshot()
}

/// `spanwireNative.request(station, action, args)`: one request to that station's door, its response back.
#[cfg(desktop)]
#[tauri::command]
async fn door_request(
    doors: tauri::State<'_, door::Doors>,
    station: String,
    action: String,
    args: Value,
) -> Result<Value, String> {
    let doors = doors.inner().clone();
    tauri::async_runtime::spawn_blocking(move || doors.request(&station, &action, args))
        .await
        .map_err(|e| e.to_string())?
}

/// Whether the person is signed in to the hub, as `spanwireNative.hub.signedIn`.
#[tauri::command]
fn hub_signed_in(hub: tauri::State<'_, hub::Hub>) -> bool {
    hub.signed_in()
}

/// `spanwireNative.hub.signIn()`: through the system browser; resolves once the app has its tokens.
#[tauri::command]
async fn hub_sign_in(hub: tauri::State<'_, hub::Hub>) -> Result<(), String> {
    let hub = hub.inner().clone();
    tauri::async_runtime::spawn_blocking(move || hub.sign_in())
        .await
        .map_err(|e| e.to_string())?
}

/// `spanwireNative.hub.signOut()`.
#[tauri::command]
fn hub_sign_out(hub: tauri::State<'_, hub::Hub>) {
    hub.sign_out()
}

/// `spanwireNative.hub.request(method, path, body)`: a call to the hub's `/api/v1` with the app's token (or `GET /version.json` without it), which the page
/// never sees; resolves with `{ status, body }`.
#[tauri::command]
async fn hub_request(
    hub: tauri::State<'_, hub::Hub>,
    method: String,
    path: String,
    body: Option<Value>,
) -> Result<Value, String> {
    let hub = hub.inner().clone();
    tauri::async_runtime::spawn_blocking(move || hub.request(&method, &path, body))
        .await
        .map_err(|e| e.to_string())?
}

/// The live streams the page follows through the app, by the id the page gave each; set to stop one.
#[derive(Default)]
struct Streams(std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<AtomicBool>>>);

/// `spanwireNative.hub.stream(path)`: follows one of the hub's live streams with the app's token, once. What it gives
/// comes as `hub:stream` events with the page's `id`: `open`, each `event`, then `end` (with `retry` when connecting
/// again may help); the page connects again itself, with the last event's id, as an `EventSource` does.
#[tauri::command]
fn hub_stream_open(
    app: tauri::AppHandle,
    hub: tauri::State<'_, hub::Hub>,
    streams: tauri::State<'_, Streams>,
    id: String,
    path: String,
    last_event_id: Option<String>,
) -> Result<(), String> {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    {
        let mut open = streams.0.lock().unwrap();
        if open.contains_key(&id) {
            return Err(format!("a stream {id} is open already"));
        }
        open.insert(id.clone(), stop.clone());
    }
    let hub = hub.inner().clone();
    std::thread::spawn(move || {
        let emit = |payload: Value| {
            let _ = app.emit_to("main", "hub:stream", payload);
        };
        let end = hub.stream(&path, last_event_id.as_deref(), &stop, |live| match live {
            hub::Live::Open => emit(json!({ "id": id, "kind": "open" })),
            hub::Live::Event(e) => emit(json!({
                "id": id,
                "kind": "event",
                "event": e.event,
                "data": e.data,
                "lastEventId": e.last_event_id,
            })),
        });
        app.state::<Streams>().0.lock().unwrap().remove(&id);
        match end {
            hub::StreamEnd::Stopped => {}
            hub::StreamEnd::Lost(error) => {
                emit(json!({ "id": id, "kind": "end", "retry": true, "error": error }))
            }
            hub::StreamEnd::Refused { status, error } => emit(json!({
                "id": id,
                "kind": "end",
                "retry": false,
                "status": status,
                "error": error,
            })),
        }
    });
    Ok(())
}

/// The page closed a live stream: it ends at its next line, within one of the hub's pings.
#[tauri::command]
fn hub_stream_close(streams: tauri::State<'_, Streams>, id: String) {
    if let Some(stop) = streams.0.lock().unwrap().remove(&id) {
        stop.store(true, Ordering::Relaxed);
    }
}

/// The sockets the page has open through the app, by the id the page gave each: where what it sends goes.
#[derive(Default)]
struct Sockets(
    std::sync::Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<hub::Outgoing>>>,
);

/// `spanwireNative.hub.socket(path)`: the hub's ACP WebSocket (`/api/live/acp` only), opened by the app with its
/// token, which the page never sees. What it gives comes as `hub:socket` events with the page's `id`: `open`, each
/// `message`, then `close` (with `retry` when opening a new one may help), unless the page closed it.
#[tauri::command]
fn hub_socket_open(
    app: tauri::AppHandle,
    hub: tauri::State<'_, hub::Hub>,
    sockets: tauri::State<'_, Sockets>,
    id: String,
    path: String,
) -> Result<(), String> {
    let (send, outgoing) = std::sync::mpsc::channel();
    {
        let mut open = sockets.0.lock().unwrap();
        if open.contains_key(&id) {
            return Err(format!("a socket {id} is open already"));
        }
        open.insert(id.clone(), send);
    }
    let hub = hub.inner().clone();
    std::thread::spawn(move || {
        let emit = |payload: Value| {
            let _ = app.emit_to("main", "hub:socket", payload);
        };
        let end = hub.socket(&path, &outgoing, |s| match s {
            hub::Socket::Open => emit(json!({ "id": id, "kind": "open" })),
            hub::Socket::Message(data) => {
                emit(json!({ "id": id, "kind": "message", "data": data }))
            }
        });
        app.state::<Sockets>().0.lock().unwrap().remove(&id);
        match end {
            hub::SocketEnd::Stopped => {}
            hub::SocketEnd::Closed { code, reason } => emit(json!({
                "id": id,
                "kind": "close",
                "retry": true,
                "code": code,
                "reason": reason,
            })),
            hub::SocketEnd::Lost(error) => {
                emit(json!({ "id": id, "kind": "close", "retry": true, "error": error }))
            }
            hub::SocketEnd::Refused { status, error } => emit(json!({
                "id": id,
                "kind": "close",
                "retry": false,
                "status": status,
                "error": error,
            })),
        }
    });
    Ok(())
}

/// The page sends one text message on a socket; it goes out once the socket is open.
#[tauri::command]
fn hub_socket_send(
    sockets: tauri::State<'_, Sockets>,
    id: String,
    text: String,
) -> Result<(), String> {
    sockets
        .0
        .lock()
        .unwrap()
        .get(&id)
        .and_then(|s| s.send(hub::Outgoing::Text(text)).ok())
        .ok_or_else(|| format!("no socket {id} is open"))
}

/// The page closes a socket: the app sends the hub its close.
#[tauri::command]
fn hub_socket_close(sockets: tauri::State<'_, Sockets>, id: String) {
    if let Some(socket) = sockets.0.lock().unwrap().remove(&id) {
        let _ = socket.send(hub::Outgoing::Close);
    }
}

/// Whether the web view may show this address: only the app's own, bundled pages.
fn bundled(url: &Url) -> bool {
    match url.scheme() {
        "tauri" => true,
        "http" | "https" => url.host_str() == Some("tauri.localhost"),
        _ => false,
    }
}

/// Opens an address outside the app, in the system browser.
#[cfg(not(feature = "acceptance"))]
fn browse(app: &tauri::AppHandle, url: &str) -> Result<(), String> {
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

/// The acceptance build has no browser: it says what it would open, on stdout for the test, and follows it as a
/// browser would, so the test's hub can answer sign-in by sending the browser back to the app.
#[cfg(feature = "acceptance")]
fn browse(_: &tauri::AppHandle, url: &str) -> Result<(), String> {
    println!("ACCEPTANCE opened {url}");
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = reqwest::blocking::get(url);
    });
    Ok(())
}

/// The page's commands.
#[cfg(all(desktop, not(feature = "acceptance")))]
fn handlers() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        door_stations,
        door_request,
        hub_signed_in,
        hub_sign_in,
        hub_sign_out,
        hub_request,
        hub_stream_open,
        hub_stream_close,
        hub_socket_open,
        hub_socket_send,
        hub_socket_close
    ]
}

/// The page's commands on the iPhone: the hub's alone, with no door to reach.
#[cfg(all(mobile, not(feature = "acceptance"), not(feature = "apple-push")))]
fn handlers() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        hub_signed_in,
        hub_sign_in,
        hub_sign_out,
        hub_request,
        hub_stream_open,
        hub_stream_close,
        hub_socket_open,
        hub_socket_send,
        hub_socket_close
    ]
}

/// The iPhone's commands with notifications through Apple (push.rs).
#[cfg(all(mobile, not(feature = "acceptance"), feature = "apple-push"))]
fn handlers() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        hub_signed_in,
        hub_sign_in,
        hub_sign_out,
        hub_request,
        hub_stream_open,
        hub_stream_close,
        hub_socket_open,
        hub_socket_send,
        hub_socket_close,
        push_apple_on,
        push_apple_off,
        push_opened
    ]
}

/// Where the app remembers that notifications are on, and their language (push.rs).
#[cfg(all(target_os = "ios", feature = "apple-push"))]
fn push_memory(app: &tauri::AppHandle) -> Result<push::File, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(push::File(dir.join("push-apple")))
}

/// At start: taps on notifications reach the app, notifications show while it is open, and while they are on the hub
/// gets this iPhone's token again (Apple may have changed it).
#[cfg(all(target_os = "ios", feature = "apple-push"))]
fn push_start(app: &tauri::AppHandle, hub: hub::Hub) {
    let handle = app.clone();
    push::apple::start(app.clone(), move || {
        if !hub.signed_in() {
            return;
        }
        if let Ok(memory) = push_memory(&handle) {
            let _ = push::again(&push::apple::Device(handle.clone()), &hub, &memory);
        }
    });
}

/// `spanwireNative.hub.push.opened()`: the path of the notification the person tapped, once, or null.
#[cfg(all(target_os = "ios", feature = "apple-push"))]
#[tauri::command]
fn push_opened() -> Option<String> {
    push::take_opened()
}

/// `spanwireNative.hub.push.apple.on(lang)`: asks the person, registers with Apple and gives the hub the device token
/// for notifications written in `lang`; resolves with the token.
#[cfg(all(target_os = "ios", feature = "apple-push"))]
#[tauri::command]
async fn push_apple_on(
    app: tauri::AppHandle,
    hub: tauri::State<'_, hub::Hub>,
    lang: String,
) -> Result<String, String> {
    let hub = hub.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let memory = push_memory(&app)?;
        push::turn_on(&push::apple::Device(app), &hub, &memory, &lang)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `spanwireNative.hub.push.apple.off()`: the hub forgets this iPhone's token.
#[cfg(all(target_os = "ios", feature = "apple-push"))]
#[tauri::command]
async fn push_apple_off(
    app: tauri::AppHandle,
    hub: tauri::State<'_, hub::Hub>,
) -> Result<(), String> {
    let hub = hub.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let memory = push_memory(&app)?;
        push::turn_off(&push::apple::Device(app), &hub, &memory)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The page's commands, and the driver's report.
#[cfg(feature = "acceptance")]
fn handlers() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        door_stations,
        door_request,
        hub_signed_in,
        hub_sign_in,
        hub_sign_out,
        hub_request,
        hub_stream_open,
        hub_stream_close,
        hub_socket_open,
        hub_socket_send,
        hub_socket_close,
        acceptance_report
    ]
}

/// The acceptance build's driver (acceptance/driver.js) says what it saw: one line on stdout, for the test.
#[cfg(feature = "acceptance")]
#[tauri::command]
fn acceptance_report(line: String) {
    println!("ACCEPTANCE {line}");
}

/// The acceptance build's driver, from the file `SPANWIRE_ACCEPTANCE_DRIVER` names; it runs in every page the app loads.
#[cfg(feature = "acceptance")]
fn driver() -> String {
    std::env::var("SPANWIRE_ACCEPTANCE_DRIVER")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
}

/// The app's window with the bundled page and the bridge: on a computer with the platform's frame, the web view
/// showing only the app's own pages and handing any other address to the system browser.
fn window(app: &mut tauri::App) -> tauri::Result<tauri::WebviewWindow> {
    let handle = app.handle().clone();
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .initialization_script(bridge())
        .on_navigation(move |url| {
            if bundled(url) {
                return true;
            }
            // Anything else is the system browser's: the hub's pages, links in a chat.
            if matches!(url.scheme(), "http" | "https" | "mailto") {
                let _ = browse(&handle, url.as_str());
            }
            false
        });
    #[cfg(desktop)]
    let builder = builder
        .title("Spanwire")
        .inner_size(1280.0, 820.0)
        .min_inner_size(1000.0, 640.0);
    #[cfg(feature = "acceptance")]
    let builder = builder.initialization_script(driver());
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        // The window buttons centered in the web UI's top row in the app, 52 px tall (Spanwire/web's
        // `html.spanwire-native.macos`), as macOS apps with their own toolbar place them.
        .traffic_light_position(tauri::LogicalPosition::new(
            TRAFFIC_LIGHTS_X,
            TRAFFIC_LIGHTS_Y,
        ));
    builder.build()
}

/// The iPhone's entry point, which the Xcode project's `main.mm` calls: `tauri::mobile_entry_point`'s, without its
/// redirect of stdout and stderr through a pipe into os_log. Where os_log is mirrored to stderr (in the simulator,
/// under Xcode), the redirect's reader writes into the pipe it alone empties; once the pipe is full the app freezes,
/// a white page (Spanwire/spanwire#465). The app logs nothing, so it has nothing to redirect.
#[cfg(target_os = "ios")]
#[no_mangle]
#[inline(never)]
pub extern "C" fn start_app() {
    if std::panic::catch_unwind(run).is_err() {
        std::process::abort();
    }
}

/// The app: its window with the bundled page, the hub, and on a computer this machine's stations.
#[cfg_attr(target_os = "android", tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(handlers())
        .setup(|app| {
            let window = window(app)?;
            #[cfg(target_os = "ios")]
            phone::watch(app.handle().clone());
            // macOS hides the window buttons in full screen: the page then takes back the room it leaves them.
            #[cfg(target_os = "macos")]
            {
                let w = window.clone();
                window.on_window_event(move |e| {
                    if let tauri::WindowEvent::Resized(_) = e {
                        let _ = w.emit("window:fullscreen", w.is_fullscreen().unwrap_or(false));
                    }
                });
            }

            let base = hub_url();
            let events = window.clone();
            #[cfg(not(feature = "acceptance"))]
            let vault = std::sync::Arc::new(hub::Keychain);
            #[cfg(feature = "acceptance")]
            let vault = std::sync::Arc::new(hub::Memory::default());
            let hub = hub::Hub::new(&base, vault, way_back(app.handle()), move |signed_in| {
                let _ = events.emit("hub:signed-in", signed_in);
            })?;
            #[cfg(all(target_os = "ios", feature = "apple-push"))]
            push_start(app.handle(), hub.clone());
            app.manage(hub);
            app.manage(Streams::default());
            app.manage(Sockets::default());

            #[cfg(desktop)]
            {
                let doors = door::Doors::new(door::default_folder(), move |e| {
                    let _ = match e {
                        door::Event::Stations(s) => window.emit("door:stations", s),
                        door::Event::Acp(a) => window.emit("door:acp", a),
                    };
                });
                doors.watch();
                app.manage(doors);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("the app could not start");
}

/// The hub: `SPANWIRE_HUB_URL` when the app is started with it (a development or test hub; in the simulator
/// `SIMCTL_CHILD_SPANWIRE_HUB_URL`), else Spanwire's.
fn hub_url() -> String {
    std::env::var("SPANWIRE_HUB_URL").unwrap_or_else(|_| hub::DEFAULT_HUB.into())
}

/// How sign-in comes back: on a computer to a loopback port, from the system browser.
#[cfg(not(target_os = "ios"))]
fn way_back(app: &tauri::AppHandle) -> hub::Return {
    let app = app.clone();
    hub::Return::loopback(move |url| browse(&app, url))
}

/// How sign-in comes back: on the iPhone to the app's own address, from the system's sign-in sheet.
#[cfg(target_os = "ios")]
fn way_back(app: &tauri::AppHandle) -> hub::Return {
    let app = app.clone();
    hub::Return::sheet(&sheet::redirect(&app), move |url, scheme| {
        sheet::show(&app, url, scheme)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_is_told_its_platform() {
        let b = bridge();
        assert!(!b.contains("__SPANWIRE_PLATFORM__"));
        assert!(b.contains(&format!("const platform = \"{PLATFORM}\";")));
        #[cfg(target_os = "macos")]
        assert_eq!(PLATFORM, "macos");
    }

    #[test]
    fn only_bundled_pages_are_shown() {
        for ok in ["tauri://localhost/index.html", "http://tauri.localhost/"] {
            assert!(bundled(&Url::parse(ok).unwrap()), "{ok}");
        }
        for no in [
            "https://app.spanwire.app/",
            "http://localhost:3000/",
            "https://tauri.localhost.example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(!bundled(&Url::parse(no).unwrap()), "{no}");
        }
    }
}
