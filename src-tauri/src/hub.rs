//! The app's client of the hub (ADR 0067, 0068, 0069 in Spanwire/spanwire): it signs the person in as a native OAuth
//! client and calls `/api/v1` for the page, so the token never reaches the page's JavaScript.
//!
//! Sign-in (RFC 8252): the app registers itself once by dynamic client registration, then runs the authorization code
//! flow with PKCE. On a computer the system browser comes back to a loopback port the app listens on (§7.3); on the
//! iPhone the system's sign-in sheet comes back to the app's own address, a private-use scheme (§7.1), and hands it to
//! the app alone. The client and its tokens are kept in the vault (the system's keychain), by hub.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};
use url::Url;

/// The hub the app uses unless `SPANWIRE_HUB_URL` names another (a development or test hub).
pub const DEFAULT_HUB: &str = "https://app.spanwire.app";

/// How long sign-in waits for the browser to come back.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(300);

/// The hub's ACP endpoint (its `live.md`, ADR 0078 and 0079 in Spanwire/spanwire): the one path the app opens a
/// WebSocket to for the page.
pub const ACP_PATH: &str = "/api/live/acp";

/// The subprotocol the hub's ACP WebSocket speaks.
const ACP_PROTOCOL: &str = "acp";

/// How long a socket's thread waits for the hub before it looks again for what the page sends.
const SOCKET_POLL: Duration = Duration::from_millis(25);

/// A socket the hub has said nothing on for this long is pinged; after three times as long it is lost.
const SOCKET_QUIET: Duration = Duration::from_secs(30);

/// How long connecting, the upgrade and each write may take, and how long a closed socket waits for the hub's close.
const SOCKET_WITHIN: Duration = Duration::from_secs(30);

/// Where the app keeps its client and its tokens: the keychain, a map in the tests.
pub trait Vault: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str);
}

/// The system's keychain (macOS Keychain, Windows Credential Manager, Linux's Secret Service, the iPhone's keychain),
/// under the app's identifier.
#[cfg_attr(feature = "acceptance", allow(dead_code))]
pub struct Keychain;

/// The keychain's error as a plain sentence: on Linux, the Secret Service's dbus errors come in shapes the app can
/// name ("no Secret Service is running"); anything else keeps its own words.
#[cfg(not(target_os = "ios"))]
#[cfg_attr(feature = "acceptance", allow(dead_code))]
fn plain(e: keyring::Error) -> String {
    #[cfg(target_os = "linux")]
    if let Some(sentence) = dbus_words(&e) {
        return sentence.to_string();
    }
    e.to_string()
}

/// The sentence for the dbus error found by walking the error chain; `None` when there is no dbus error in it,
/// or when its name isn't one the app names.
#[cfg(target_os = "linux")]
#[cfg_attr(feature = "acceptance", allow(dead_code))]
fn dbus_words(e: &keyring::Error) -> Option<&'static str> {
    let mut source = std::error::Error::source(e);
    while let Some(err) = source {
        if let Some(dbus_secret_service::Error::Dbus(dbus)) = err.downcast_ref() {
            return dbus_sentence(dbus.name());
        }
        source = err.source();
    }
    None
}

/// The app's own sentence for a dbus error name it names; `None` for the rest, which keep their own words.
#[cfg(target_os = "linux")]
#[cfg_attr(feature = "acceptance", allow(dead_code))]
fn dbus_sentence(name: Option<&str>) -> Option<&'static str> {
    match name {
        // No Secret Service answers on the bus, or no bus to ask on: either way nothing stores the tokens.
        Some("org.freedesktop.DBus.Error.ServiceUnknown")
        | Some("org.freedesktop.DBus.Error.NotSupported") => {
            Some("no Secret Service is running, so the app can't keep its tokens")
        }
        // DBUS_SESSION_BUS_ADDRESS points at a bus that isn't there.
        Some("org.freedesktop.DBus.Error.FileNotFound")
        | Some("org.freedesktop.DBus.Error.BadAddress") => {
            Some("the session bus the app was pointed at isn't there")
        }
        _ => None,
    }
}

#[cfg(not(target_os = "ios"))]
#[cfg_attr(feature = "acceptance", allow(dead_code))]
impl Keychain {
    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, key).map_err(plain)
    }
}

/// The keychain's service for the app's items: its identifier.
#[cfg_attr(feature = "acceptance", allow(dead_code))]
const SERVICE: &str = "app.spanwire.native";

#[cfg(not(target_os = "ios"))]
impl Vault for Keychain {
    fn get(&self, key: &str) -> Option<String> {
        Self::entry(key).ok()?.get_password().ok()
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        Self::entry(key)?.set_password(value).map_err(plain)
    }
    fn delete(&self, key: &str) {
        if let Ok(e) = Self::entry(key) {
            let _ = e.delete_credential();
        }
    }
}

/// On the iPhone the tokens stay on this device: readable after the first unlock (a notification's answer may need them
/// while the phone is locked), never in a backup, never on another device, never in iCloud.
#[cfg(target_os = "ios")]
mod device {
    use security_framework::access_control::{ProtectionMode, SecAccessControl};
    use security_framework::passwords::{
        delete_generic_password_options, generic_password, set_generic_password_options,
        PasswordOptions,
    };

    /// The item, in the keychain that isn't synchronized.
    fn item(key: &str) -> PasswordOptions {
        let mut o = PasswordOptions::new_generic_password(super::SERVICE, key);
        o.set_access_synchronized(Some(false));
        o
    }

    pub fn get(key: &str) -> Option<String> {
        String::from_utf8(generic_password(item(key)).ok()?).ok()
    }

    /// Made anew each time, so an item from before keeps no other accessibility.
    pub fn set(key: &str, value: &str) -> Result<(), String> {
        delete(key);
        let mut o = item(key);
        let access = SecAccessControl::create_with_protection(
            Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
            0,
        )
        .map_err(|e| e.to_string())?;
        o.set_access_control(access);
        set_generic_password_options(value.as_bytes(), o).map_err(|e| e.to_string())
    }

    pub fn delete(key: &str) {
        let mut o = PasswordOptions::new_generic_password(super::SERVICE, key);
        o.set_access_synchronized(None);
        let _ = delete_generic_password_options(o);
    }
}

#[cfg(target_os = "ios")]
impl Vault for Keychain {
    fn get(&self, key: &str) -> Option<String> {
        device::get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        device::set(key, value)
    }
    fn delete(&self, key: &str) {
        device::delete(key)
    }
}

/// A vault in memory: the tests', and the acceptance build's, which must leave the keychain alone.
#[cfg(any(test, feature = "acceptance"))]
#[derive(Default)]
pub struct Memory(std::sync::Mutex<std::collections::HashMap<String, String>>);

#[cfg(any(test, feature = "acceptance"))]
impl Vault for Memory {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().unwrap().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) {
        self.0.lock().unwrap().remove(key);
    }
}

/// The client the app registered with a hub, and where it registered the sign-in to come back to: a loopback port, or
/// the app's own address.
#[derive(Serialize, Deserialize)]
struct Client {
    id: String,
    port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    redirect: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access: String,
    refresh: Option<String>,
}

/// Opens a URL in the system browser.
type Browse = dyn Fn(&str) -> Result<(), String> + Send + Sync;

/// Shows the sign-in sheet at a URL until it comes to an address with the scheme given; returns that address.
type Sheet = dyn Fn(&str, &str) -> Result<String, String> + Send + Sync;

/// How sign-in comes back to the app.
#[derive(Clone)]
pub enum Return {
    /// On a computer: the system browser, back to a loopback port the app listens on.
    #[cfg_attr(target_os = "ios", allow(dead_code))]
    Loopback(Arc<Browse>),
    /// On the iPhone: the system's sign-in sheet (ASWebAuthenticationSession), back to the app's own address, which the
    /// sheet hands to the app that opened it and to no other.
    Sheet { redirect: String, show: Arc<Sheet> },
}

impl Return {
    #[cfg_attr(target_os = "ios", allow(dead_code))]
    pub fn loopback(browse: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Return::Loopback(Arc::new(browse))
    }

    #[cfg_attr(not(any(test, target_os = "ios")), allow(dead_code))]
    pub fn sheet(
        redirect: &str,
        show: impl Fn(&str, &str) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Return::Sheet {
            redirect: redirect.into(),
            show: Arc::new(show),
        }
    }
}

/// A listener on the loopback port, or the app's own address.
enum Back {
    Port(TcpListener),
    Address(String),
}

/// The client in `lazy`, built with `with` the first time. reqwest's native TLS checks certificates against the system's
/// trust store (conventions: HTTPS clients).
fn client(
    lazy: &Lazy,
    with: impl FnOnce(reqwest::blocking::ClientBuilder) -> reqwest::blocking::ClientBuilder,
) -> Result<&reqwest::blocking::Client, String> {
    lazy.get_or_init(|| {
        with(reqwest::blocking::Client::builder().redirect(reqwest::redirect::Policy::none()))
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// A hub's answer as the page gets it: `{ status, body }`, the body parsed where it is JSON.
fn answer(res: reqwest::blocking::Response) -> Value {
    let status = res.status().as_u16();
    let text = res.text().unwrap_or_default();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    json!({ "status": status, "body": body })
}

/// One hub, signed in or not.
#[derive(Clone)]
pub struct Hub {
    base: Url,
    http: Lazy,
    /// For the live streams: no time limit on the whole answer, but on each read, three of the hub's pings long.
    streams: Lazy,
    vault: Arc<dyn Vault>,
    back: Return,
    /// Told whether the person is signed in, after every change.
    changed: Arc<dyn Fn(bool) + Send + Sync>,
}

/// An HTTP client, built on first use. A blocking client starts a thread and waits for it; built in `new`, that wait
/// would be on the main thread while the app starts, which the iPhone's UI tests see as a hang (Spanwire/spanwire#465).
type Lazy = Arc<OnceLock<Result<reqwest::blocking::Client, String>>>;

impl Hub {
    /// For calls: 30 seconds for the whole answer.
    fn http(&self) -> Result<&reqwest::blocking::Client, String> {
        client(&self.http, |b| b.timeout(Duration::from_secs(30)))
    }

    /// For live streams: 30 seconds to connect, 45 for each read.
    fn streams(&self) -> Result<&reqwest::blocking::Client, String> {
        client(&self.streams, |b| {
            b.connect_timeout(Duration::from_secs(30))
                .timeout(Duration::from_secs(45))
        })
    }

    pub fn new(
        base: &str,
        vault: Arc<dyn Vault>,
        back: Return,
        changed: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let base = Url::parse(base.trim_end_matches('/')).map_err(|e| e.to_string())?;
        Ok(Hub {
            base,
            http: Lazy::default(),
            streams: Lazy::default(),
            vault,
            back,
            changed: Arc::new(changed),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base.as_str().trim_end_matches('/'), path)
    }

    /// The audience of the app's tokens: only a token for `/api/v1` may manage tokens and connections (ADR 0068).
    fn resource(&self) -> String {
        self.url("/api/v1")
    }

    fn key(&self, what: &str) -> String {
        format!("{what} {}", self.base.as_str().trim_end_matches('/'))
    }

    fn load<T: for<'de> Deserialize<'de>>(&self, what: &str) -> Option<T> {
        serde_json::from_str(&self.vault.get(&self.key(what))?).ok()
    }

    fn save<T: Serialize>(&self, what: &str, value: &T) -> Result<(), String> {
        self.vault
            .set(&self.key(what), &serde_json::to_string(value).unwrap())
    }

    pub fn signed_in(&self) -> bool {
        self.load::<Tokens>("tokens").is_some()
    }

    /// Signs the person in through the system browser or the sign-in sheet; returns once the hub has given the app its
    /// tokens.
    pub fn sign_in(&self) -> Result<(), String> {
        let (client, back) = self.client()?;
        let redirect = match &back {
            Back::Port(_) => redirect_uri(client.port),
            Back::Address(a) => a.clone(),
        };
        let verifier = random();
        let state = random();
        let mut authorize = Url::parse(&self.url("/api/auth/oauth2/authorize")).unwrap();
        authorize
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", "openid offline_access")
            .append_pair("code_challenge", &B64.encode(Sha256::digest(&verifier)))
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", &self.resource());
        let code = match (&back, &self.back) {
            (Back::Port(listener), Return::Loopback(browse)) => {
                browse(authorize.as_str())?;
                callback(listener, &state, Instant::now() + SIGN_IN_WITHIN)?
            }
            (Back::Address(_), Return::Sheet { show, .. }) => {
                let scheme = redirect.split(':').next().unwrap_or_default();
                let came = show(authorize.as_str(), scheme)?;
                code_at(&came, &redirect, &state)?
            }
            _ => unreachable!("the client is made for the way back"),
        };
        let tokens = self.token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", &client.id),
            ("code_verifier", &verifier),
        ])?;
        self.save("tokens", &tokens)?;
        (self.changed)(true);
        Ok(())
    }

    /// The registered client and the way back to it: a listener on its redirect port, or the app's own address. A
    /// client whose port is taken is replaced by a new one on a free port (a loopback redirect is registered with its
    /// port), and one registered for another address by one for the app's.
    fn client(&self) -> Result<(Client, Back), String> {
        let saved = self.load::<Client>("client");
        let (back, port, redirect) = match &self.back {
            Return::Loopback(_) => {
                let reused = saved.filter(|c| c.redirect.is_none()).and_then(|c| {
                    let listener = TcpListener::bind(("127.0.0.1", c.port)).ok()?;
                    Some((c, listener))
                });
                if let Some((c, listener)) = reused {
                    return Ok((c, Back::Port(listener)));
                }
                let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
                let port = listener.local_addr().map_err(|e| e.to_string())?.port();
                (Back::Port(listener), port, redirect_uri(port))
            }
            Return::Sheet { redirect, .. } => {
                if let Some(c) = saved.filter(|c| c.redirect.as_ref() == Some(redirect)) {
                    return Ok((c, Back::Address(redirect.clone())));
                }
                (Back::Address(redirect.clone()), 0, redirect.clone())
            }
        };
        let res = self
            .http()?
            .post(self.url("/api/auth/oauth2/register"))
            .json(&json!({
                "client_name": "Spanwire",
                "application_type": "native",
                "redirect_uris": [redirect],
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "resources": [self.resource()],
            }))
            .send()
            .map_err(|e| format!("the hub can't be reached: {e}"))?;
        let status = res.status();
        let body: Value = res.json().unwrap_or(Value::Null);
        let id = body["client_id"]
            .as_str()
            .ok_or_else(|| format!("the hub refused to register the app ({status})"))?;
        let client = Client {
            id: id.to_string(),
            port,
            redirect: matches!(back, Back::Address(_)).then_some(redirect),
        };
        self.save("client", &client)?;
        Ok((client, back))
    }

    /// Asks the token endpoint, with the resource, and returns the tokens it gives.
    fn token(&self, form: &[(&str, &str)]) -> Result<Tokens, String> {
        let resource = self.resource();
        let mut form = form.to_vec();
        form.push(("resource", &resource));
        let res = self
            .http()?
            .post(self.url("/api/auth/oauth2/token"))
            .form(&form)
            .send()
            .map_err(|e| format!("the hub can't be reached: {e}"))?;
        let status = res.status();
        let body: Value = res.json().unwrap_or(Value::Null);
        let access = body["access_token"]
            .as_str()
            .ok_or_else(|| format!("the hub gave no token ({status})"))?;
        Ok(Tokens {
            access: access.to_string(),
            refresh: body["refresh_token"].as_str().map(str::to_string),
        })
    }

    /// Forgets the tokens; the registered client stays for the next sign-in.
    pub fn sign_out(&self) {
        self.vault.delete(&self.key("tokens"));
        (self.changed)(false);
    }

    /// Whether `path` is a path of this hub under `prefix`, checked after parsing too, which resolves dot segments
    /// ("%2e%2e" included).
    fn under(&self, path: &str, prefix: &str) -> bool {
        let parsed = Url::parse(&self.url(path)).ok();
        let inside = parsed
            .as_ref()
            .is_some_and(|u| u.origin() == self.base.origin() && u.path().starts_with(prefix));
        path.starts_with(prefix) && inside && !path.contains('#')
    }

    /// Sends a request with the app's token. An expired token is refreshed once; a token the hub no longer takes signs
    /// the person out.
    fn authorized(
        &self,
        send: impl Fn(&str) -> Result<reqwest::blocking::Response, String>,
    ) -> Result<reqwest::blocking::Response, String> {
        self.authorized_by(send, |res| {
            res.status() == reqwest::StatusCode::UNAUTHORIZED
        })
    }

    /// `authorized` for any kind of answer, with `refused` saying which answers are the hub's 401.
    fn authorized_by<T>(
        &self,
        send: impl Fn(&str) -> Result<T, String>,
        refused: impl Fn(&T) -> bool,
    ) -> Result<T, String> {
        let tokens = self.load::<Tokens>("tokens").ok_or("not signed in")?;
        let res = send(&tokens.access)?;
        if !refused(&res) {
            return Ok(res);
        }
        let fresh = self.refresh(&tokens)?;
        let res = send(&fresh.access)?;
        if refused(&res) {
            self.sign_out();
            return Err("not signed in".into());
        }
        Ok(res)
    }

    /// The page's call to the hub's API: `path` under `/api/v1`, answered as `{ status, body }`. An expired token is
    /// refreshed once; a token the hub no longer takes signs the person out. Signed out, it answers as the hub answers
    /// a signed-out page, `401` with `{ error: "not signed in" }`, so the web UI reads it as it does in a browser; an
    /// error is only what a browser's fetch rejects on too, a hub that can't be reached.
    ///
    /// The one other path is `GET /version.json`, which names the deployed web UI (ADR 0144): the page compares it with
    /// its own. It goes without the token, so also signed out.
    pub fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let method = reqwest::Method::from_bytes(method.to_uppercase().as_bytes())
            .map_err(|_| format!("no such method: {method}"))?;
        if method == reqwest::Method::GET && self.exactly(path, "/version.json") {
            let res = self
                .http()?
                .get(self.url(path))
                .send()
                .map_err(|e| format!("the hub can't be reached: {e}"))?;
            return Ok(answer(res));
        }
        if !self.under(path, "/api/v1/") {
            return Err(format!("the app calls only /api/v1, not {path}"));
        }
        let res = self.authorized(|token| {
            let mut req = self
                .http()?
                .request(method.clone(), self.url(path))
                .bearer_auth(token);
            if let Some(b) = &body {
                req = req.json(b);
            }
            req.send()
                .map_err(|e| format!("the hub can't be reached: {e}"))
        });
        let res = match res {
            Ok(res) => res,
            Err(e) if e == "not signed in" => {
                return Ok(json!({ "status": 401, "body": { "error": e } }))
            }
            Err(e) => return Err(e),
        };
        Ok(answer(res))
    }

    /// Follows one of the hub's live streams (`path` under `/api/live`, its `live.md`) with the app's token, once:
    /// `on` gets `Open`, then each event as an `EventSource` would dispatch it, until the stream ends or `stop` is set
    /// (looked at after every line; the hub pings every 15 seconds). Reconnecting is the caller's, with the last
    /// event's id.
    pub fn stream(
        &self,
        path: &str,
        last_event_id: Option<&str>,
        stop: &AtomicBool,
        mut on: impl FnMut(Live),
    ) -> StreamEnd {
        if !self.under(path, "/api/live/") {
            return StreamEnd::Refused {
                status: None,
                error: format!("the app follows only /api/live, not {path}"),
            };
        }
        let res = self.authorized(|token| {
            let mut req = self
                .streams()?
                .get(self.url(path))
                .bearer_auth(token)
                .header("Accept", "text/event-stream");
            if let Some(id) = last_event_id.filter(|id| !id.is_empty()) {
                req = req.header("Last-Event-ID", id);
            }
            req.send()
                .map_err(|e| format!("the hub can't be reached: {e}"))
        });
        let res = match res {
            Ok(res) => res,
            Err(e) if e == "not signed in" => {
                return StreamEnd::Refused {
                    status: Some(401),
                    error: e,
                }
            }
            Err(e) => return StreamEnd::Lost(e),
        };
        let status = res.status();
        let sse = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        if away(status.as_u16()) {
            return StreamEnd::Lost(format!("the hub can't be reached right now ({status})"));
        }
        if !status.is_success() || !sse {
            // As an EventSource does: an answer that is no stream fails it for good.
            let body = res.text().unwrap_or_default();
            let error = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|b| b["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| format!("the hub answered {status} without a stream"));
            return StreamEnd::Refused {
                status: Some(status.as_u16()),
                error,
            };
        }
        on(Live::Open);
        let mut events = Events::new(last_event_id.unwrap_or_default());
        let mut lines = BufReader::new(res);
        let mut line = String::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                return StreamEnd::Stopped;
            }
            line.clear();
            match lines.read_line(&mut line) {
                Ok(0) => return StreamEnd::Lost("the hub ended the stream".into()),
                Ok(_) => {
                    if let Some(e) = events.line(line.trim_end_matches(['\n', '\r'])) {
                        if stop.load(Ordering::Relaxed) {
                            return StreamEnd::Stopped;
                        }
                        on(Live::Event(e));
                    }
                }
                Err(e) => return StreamEnd::Lost(format!("the stream broke off: {e}")),
            }
        }
    }

    /// Opens the hub's ACP WebSocket (`path` is `/api/live/acp`, nothing else) with the app's token on the upgrade,
    /// which the hub takes there instead of a ticket, and relays it until either side closes it: `on` gets `Open`, then
    /// each of the hub's messages; `outgoing` brings what the page sends, and `Close` (or its sender dropped) closes the
    /// socket. An expired token is refreshed once; a token the hub refuses signs the person out. Opening a new socket
    /// is the caller's.
    pub fn socket(
        &self,
        path: &str,
        outgoing: &Receiver<Outgoing>,
        mut on: impl FnMut(Socket),
    ) -> SocketEnd {
        if !self.exactly(path, ACP_PATH) {
            return SocketEnd::Refused {
                status: None,
                error: format!("the app opens a socket only to {ACP_PATH}, not {path}"),
            };
        }
        let Some(url) = ws_url(&self.url(path)) else {
            return SocketEnd::Refused {
                status: None,
                error: format!("no socket to {}", self.base),
            };
        };
        let res = self.authorized_by(
            |token| upgrade(&url, token),
            |up| matches!(up, Upgrade::Refused(401)),
        );
        let ws = match res {
            Ok(Upgrade::Open(ws)) => ws,
            Ok(Upgrade::Refused(status)) if away(status) => {
                return SocketEnd::Lost(format!("the hub can't be reached right now ({status})"))
            }
            Ok(Upgrade::Refused(status)) => {
                return SocketEnd::Refused {
                    status: Some(status),
                    error: format!("the hub refused the socket ({status})"),
                }
            }
            Err(e) if e == "not signed in" => {
                return SocketEnd::Refused {
                    status: Some(401),
                    error: e,
                }
            }
            Err(e) => return SocketEnd::Lost(e),
        };
        on(Socket::Open);
        relay(*ws, outgoing, on)
    }

    /// Whether `path` is exactly `exact`, a path of this hub: no query, no fragment, no dot segment, no other origin.
    fn exactly(&self, path: &str, exact: &str) -> bool {
        path == exact && self.under(path, exact)
    }

    fn refresh(&self, tokens: &Tokens) -> Result<Tokens, String> {
        let client = self.load::<Client>("client");
        let (Some(refresh), Some(client)) = (&tokens.refresh, client) else {
            self.sign_out();
            return Err("not signed in".into());
        };
        match self.token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", &client.id),
        ]) {
            Ok(mut fresh) => {
                fresh.refresh = fresh.refresh.or_else(|| tokens.refresh.clone());
                self.save("tokens", &fresh)?;
                Ok(fresh)
            }
            Err(_) => {
                self.sign_out();
                Err("not signed in".into())
            }
        }
    }
}

/// What a live stream gives while it runs.
#[derive(Debug, PartialEq)]
pub enum Live {
    /// The hub answered with the stream.
    Open,
    Event(Event),
}

/// One event of a live stream, as an `EventSource` dispatches it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    /// The event's type: `message` unless the hub named one.
    pub event: String,
    pub data: String,
    #[serde(rename = "lastEventId")]
    pub last_event_id: String,
}

/// Why a live stream ended.
#[derive(Debug, PartialEq)]
pub enum StreamEnd {
    /// The caller stopped it.
    Stopped,
    /// The connection ended or broke: worth trying again, with the last event's id.
    Lost(String),
    /// The hub won't give this stream (not signed in, not found, not a stream): trying again won't help.
    Refused { status: Option<u16>, error: String },
}

/// What the page sends on a socket.
#[derive(Debug, PartialEq)]
pub enum Outgoing {
    /// One text message.
    Text(String),
    /// The page closes the socket.
    Close,
}

/// What a socket gives while it runs.
#[derive(Debug, PartialEq)]
pub enum Socket {
    /// The hub took the upgrade.
    Open,
    /// One of the hub's messages.
    Message(String),
}

/// Why a socket ended.
#[derive(Debug, PartialEq)]
pub enum SocketEnd {
    /// The page closed it.
    Stopped,
    /// The hub closed it, with its close frame's code and reason, if it gave one.
    Closed { code: Option<u16>, reason: String },
    /// The connection broke, or the hub couldn't take it right now: worth opening a new one.
    Lost(String),
    /// The hub, or the app, won't open this socket (not signed in, not allowed): opening a new one won't help.
    Refused { status: Option<u16>, error: String },
}

/// The hub's answer to a socket's upgrade.
enum Upgrade {
    Open(Box<WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>>),
    /// The hub answered with this status instead.
    Refused(u16),
}

/// The socket's address for an `http(s)` address of the hub: `ws(s)`.
fn ws_url(http: &str) -> Option<Url> {
    let mut url = Url::parse(http).ok()?;
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" => "ws",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    Some(url)
}

/// Whether an answer says the hub is away for now, not that it refuses: its proxy finds no hub while it restarts (502,
/// 504), the hub can't check the sign-in yet (503), or a network in front of it has its own code for that (52x, 530).
/// Trying again helps, so a stream or socket isn't given up.
fn away(status: u16) -> bool {
    status >= 500
}

/// Asks the hub to upgrade to its ACP WebSocket with `token`, offering the `acp` subprotocol. TLS (for `wss`) is
/// native TLS, which checks certificates against the system's trust store, as reqwest's does (conventions: HTTPS
/// clients).
fn upgrade(url: &Url, token: &str) -> Result<Upgrade, String> {
    let unreachable = |e: &dyn std::fmt::Display| format!("the hub can't be reached: {e}");
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|e| unreachable(&e))?;
    let headers = req.headers_mut();
    headers.insert(
        "Authorization",
        format!("Bearer {token}")
            .parse()
            .map_err(|_| "the token can't be sent".to_string())?,
    );
    headers.insert(
        "Sec-WebSocket-Protocol",
        tungstenite::http::HeaderValue::from_static(ACP_PROTOCOL),
    );
    let host = url.host_str().unwrap_or_default();
    let port = url.port_or_known_default().unwrap_or_default();
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| unreachable(&e))?;
    let mut last = None;
    let tcp = addrs
        .into_iter()
        .find_map(|a| {
            TcpStream::connect_timeout(&a, SOCKET_WITHIN)
                .map_err(|e| last = Some(e))
                .ok()
        })
        .ok_or_else(|| match last {
            Some(e) => unreachable(&e),
            None => unreachable(&"no address"),
        })?;
    let poll = tcp.try_clone().map_err(|e| unreachable(&e))?;
    tcp.set_read_timeout(Some(SOCKET_WITHIN))
        .and_then(|_| tcp.set_write_timeout(Some(SOCKET_WITHIN)))
        .and_then(|_| tcp.set_nodelay(true))
        .map_err(|e| unreachable(&e))?;
    match tungstenite::client_tls_with_config(req, tcp, None, None) {
        Ok((ws, _)) => {
            // Short reads from here on, so the thread looks for the page's messages between the hub's.
            poll.set_read_timeout(Some(SOCKET_POLL))
                .map_err(|e| unreachable(&e))?;
            Ok(Upgrade::Open(Box::new(ws)))
        }
        Err(HandshakeError::Failure(tungstenite::Error::Http(res))) => {
            Ok(Upgrade::Refused(res.status().as_u16()))
        }
        Err(e) => Err(unreachable(&e)),
    }
}

/// Whether a socket's error only says that nothing came within its short read timeout.
fn idle(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

/// Relays an open socket: the hub's messages to `on`, the page's from `outgoing`, until one side closes it. A hub that
/// says nothing for a while is pinged, and one that doesn't answer is lost.
fn relay<S: Read + Write>(
    mut ws: WebSocket<S>,
    outgoing: &Receiver<Outgoing>,
    mut on: impl FnMut(Socket),
) -> SocketEnd {
    let mut heard = Instant::now();
    let mut pinged = Instant::now();
    loop {
        if let Some(end) = send_outgoing(&mut ws, outgoing) {
            return end;
        }
        let end = match ws.read() {
            Ok(message) => {
                heard = Instant::now();
                received(&mut ws, message, &mut on)
            }
            Err(e) if idle(&e) => keep_alive(&mut ws, heard, &mut pinged),
            Err(tungstenite::Error::ConnectionClosed) => Some(SocketEnd::Closed {
                code: None,
                reason: String::new(),
            }),
            Err(e) => Some(SocketEnd::Lost(format!("the socket broke off: {e}"))),
        };
        if let Some(end) = end {
            return end;
        }
    }
}

/// Sends what the page has sent since the last look; a message the hub doesn't take at once goes out with the next
/// read. The page closing the socket, or letting go of it, closes it.
fn send_outgoing<S: Read + Write>(
    ws: &mut WebSocket<S>,
    outgoing: &Receiver<Outgoing>,
) -> Option<SocketEnd> {
    loop {
        let text = match outgoing.try_recv() {
            Ok(Outgoing::Text(text)) => text,
            Ok(Outgoing::Close) | Err(TryRecvError::Disconnected) => return Some(close(ws)),
            Err(TryRecvError::Empty) => return None,
        };
        let failed = ws.send(Message::text(text)).err().filter(|e| !idle(e));
        if let Some(e) = failed {
            return Some(SocketEnd::Lost(format!("the socket broke off: {e}")));
        }
    }
}

/// One of the hub's messages: text for the page (binary too, when it is UTF-8), or its close.
fn received<S: Read + Write>(
    ws: &mut WebSocket<S>,
    message: Message,
    on: &mut impl FnMut(Socket),
) -> Option<SocketEnd> {
    match message {
        Message::Text(text) => on(Socket::Message(text.to_string())),
        Message::Binary(bytes) => String::from_utf8(bytes.to_vec())
            .ok()
            .map(Socket::Message)
            .into_iter()
            .for_each(on),
        Message::Close(frame) => {
            // The answering close goes out with this flush.
            let _ = ws.flush();
            return Some(SocketEnd::Closed {
                code: frame.as_ref().map(|f| u16::from(f.code)),
                reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
            });
        }
        _ => {}
    }
    None
}

/// Pings a hub that has been quiet for a while; one quiet for much longer is lost.
fn keep_alive<S: Read + Write>(
    ws: &mut WebSocket<S>,
    heard: Instant,
    pinged: &mut Instant,
) -> Option<SocketEnd> {
    if heard.elapsed() > SOCKET_QUIET * 3 {
        return Some(SocketEnd::Lost("the hub stopped answering".into()));
    }
    if heard.elapsed() > SOCKET_QUIET && pinged.elapsed() > SOCKET_QUIET {
        *pinged = Instant::now();
        let _ = ws.send(Message::Ping(Default::default()));
    }
    None
}

/// Closes a socket for the page, and waits a moment for the hub's close.
fn close<S: Read + Write>(ws: &mut WebSocket<S>) -> SocketEnd {
    let _ = ws.close(Some(CloseFrame {
        code: CloseCode::Normal,
        reason: "".into(),
    }));
    let until = Instant::now() + SOCKET_WITHIN;
    while Instant::now() < until {
        let ended = ws.read().err().is_some_and(|e| !idle(&e));
        if ended {
            break;
        }
    }
    SocketEnd::Stopped
}

/// The event-stream format's parser (the HTML standard's "server-sent events"), line by line.
struct Events {
    event: String,
    data: String,
    last_event_id: String,
}

impl Events {
    fn new(last_event_id: &str) -> Self {
        Events {
            event: String::new(),
            data: String::new(),
            last_event_id: last_event_id.into(),
        }
    }

    /// Takes one line without its line break; returns the event a blank line completes.
    fn line(&mut self, line: &str) -> Option<Event> {
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            let mut data = std::mem::take(&mut self.data);
            if data.is_empty() {
                return None;
            }
            data.pop();
            return Some(Event {
                event: if event.is_empty() {
                    "message".into()
                } else {
                    event
                },
                data,
                last_event_id: self.last_event_id.clone(),
            });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = value.into(),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.last_event_id = value.into(),
            _ => {}
        }
        None
    }
}

/// The code in the address the sign-in came back to, after checking its state.
fn code_of(url: &Url, state: &str) -> Result<String, String> {
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    if q.get("state").map(String::as_str) != Some(state) {
        Err("the sign-in came back with the wrong state".to_string())
    } else if let Some(e) = q.get("error") {
        Err(format!("the hub refused the sign-in: {e}"))
    } else {
        q.get("code")
            .cloned()
            .ok_or_else(|| "the sign-in came back without a code".to_string())
    }
}

/// The code the sheet came back with, after checking it came back to the app's own address and with its state.
fn code_at(came: &str, redirect: &str, state: &str) -> Result<String, String> {
    let url =
        Url::parse(came).map_err(|_| "the sign-in came back to another address".to_string())?;
    let mut at = url.clone();
    at.set_query(None);
    if at.as_str() != redirect {
        return Err("the sign-in came back to another address".into());
    }
    code_of(&url, state)
}

fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// 32 random bytes, base64url: a PKCE verifier or a state.
fn random() -> String {
    let mut b = [0u8; 32];
    rand::rng().fill_bytes(&mut b);
    B64.encode(b)
}

/// Waits for the browser's request to `/callback` and returns its code, after checking its state. Anything else on the
/// port (a favicon, a stray request) is answered 404 and ignored.
fn callback(listener: &TcpListener, state: &str, until: Instant) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    loop {
        let (mut conn, _) = match listener.accept() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() > until {
                    return Err("sign-in took too long".into());
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        conn.set_nonblocking(false).ok();
        conn.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut line = String::new();
        BufReader::new(&conn).read_line(&mut line).ok();
        let target = line.split_whitespace().nth(1).unwrap_or("");
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
            continue;
        };
        if url.path() != "/callback" {
            let _ = conn.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        }
        let result = code_of(&url, state);
        let page = if result.is_ok() {
            "Signed in to Spanwire. You can close this tab."
        } else {
            "Spanwire couldn't sign you in. Go back to the app and try again."
        };
        let _ = write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        return result;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// What the fake hub saw and how it behaves.
    #[derive(Default)]
    struct Seen {
        registered: Vec<Value>,
        authorize: Vec<HashMap<String, String>>,
        token: Vec<HashMap<String, String>>,
        api: Vec<(String, String, Option<String>)>,
        /// Each live stream asked for: its path and `Last-Event-ID`.
        live: Vec<(String, Option<String>)>,
        /// The access token `/api/v1` accepts.
        valid: String,
        /// Whether a refresh is answered with a new token.
        refreshes: bool,
        /// Each upgrade to the ACP socket: the subprotocols it offered.
        sockets: Vec<String>,
        /// What the page sent on the socket.
        socket_got: Vec<String>,
        /// The close codes the app sent on the socket.
        socket_closes: Vec<Option<u16>>,
        /// The status the socket's upgrade is refused with though the token is valid (403 read-only, 503 unavailable).
        socket_refuses: Option<u16>,
        /// The `Authorization` of each read of `/version.json`.
        version: Vec<Option<String>>,
    }

    /// A hub with the endpoints the app uses, as Better Auth answers them in the contract tests' hub.
    fn fake_hub() -> (String, Arc<Mutex<Seen>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let seen = Arc::new(Mutex::new(Seen {
            valid: "access-1".into(),
            refreshes: true,
            ..Default::default()
        }));
        let s = seen.clone();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let url = Url::parse(&format!("http://hub{}", req.url())).unwrap();
                let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
                let mut body = String::new();
                // An upgrade's body is the socket that follows: it isn't read here.
                if url.path() != ACP_PATH {
                    req.as_reader().read_to_string(&mut body).unwrap();
                }
                let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                let json = |v: Value| {
                    tiny_http::Response::from_string(v.to_string()).with_status_code(200)
                };
                let mut seen = s.lock().unwrap();
                let res = match url.path() {
                    "/api/auth/oauth2/register" => {
                        seen.registered.push(serde_json::from_str(&body).unwrap());
                        json(json!({ "client_id": format!("client-{}", seen.registered.len()) }))
                    }
                    "/api/auth/oauth2/authorize" => {
                        seen.authorize.push(query.clone());
                        let to = format!(
                            "{}?code=code-1&state={}",
                            query["redirect_uri"], query["state"]
                        );
                        tiny_http::Response::from_string("")
                            .with_status_code(302)
                            .with_header(tiny_http::Header::from_bytes("Location", to).unwrap())
                    }
                    "/api/auth/oauth2/token" => {
                        seen.token.push(form.clone());
                        if form["grant_type"] == "refresh_token" && !seen.refreshes {
                            json(json!({ "error": "invalid_grant" })).with_status_code(400)
                        } else {
                            let n = seen.token.len();
                            seen.valid = format!("access-{n}");
                            json(
                                json!({ "access_token": seen.valid, "refresh_token": format!("refresh-{n}") }),
                            )
                        }
                    }
                    "/version.json" => {
                        seen.version.push(header(&req, "Authorization"));
                        json(json!({ "commit": "abc", "committedAt": "2026-12-30T00:00:00Z" }))
                    }
                    ACP_PATH => {
                        upgrade_acp(req, seen, &s);
                        continue;
                    }
                    path if path.starts_with("/api/live/") => {
                        let header = |name: &'static str| {
                            req.headers()
                                .iter()
                                .find(|h| h.field.equiv(name))
                                .map(|h| h.value.to_string())
                        };
                        seen.live.push((path.to_string(), header("Last-Event-ID")));
                        let signed_in =
                            header("Authorization") == Some(format!("Bearer {}", seen.valid));
                        let res = live(path, signed_in);
                        drop(seen);
                        let _ = req.respond(res);
                        continue;
                    }
                    path => {
                        let auth = req
                            .headers()
                            .iter()
                            .find(|h| h.field.equiv("Authorization"))
                            .map(|h| h.value.to_string())
                            .unwrap_or_default();
                        seen.api.push((
                            req.method().to_string(),
                            path.to_string(),
                            (!body.is_empty()).then_some(body),
                        ));
                        if auth == format!("Bearer {}", seen.valid) {
                            json(json!({ "path": path }))
                        } else {
                            json(json!({ "error": "unauthorized" })).with_status_code(401)
                        }
                    }
                };
                drop(seen);
                let _ = req.respond(res);
            }
        });
        (base, seen)
    }

    /// The value of a request's header.
    fn header(req: &tiny_http::Request, name: &'static str) -> Option<String> {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.to_string())
    }

    /// The hub's answer on a live stream's path: a stream, or what a hub that has none for it answers.
    fn live(path: &str, signed_in: bool) -> tiny_http::ResponseBox {
        let sse = tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap();
        let answer = |status: u16, body: String| {
            tiny_http::Response::from_string(body)
                .with_status_code(status)
                .boxed()
        };
        if !signed_in {
            return answer(401, json!({ "error": "sign in first" }).to_string());
        }
        match path {
            "/api/live/missing" => answer(404, json!({ "error": "no such session" }).to_string()),
            "/api/live/away" => answer(502, "Bad Gateway".into()),
            "/api/live/page" => answer(200, "<html>".into()),
            "/api/live/forever" => {
                tiny_http::Response::new(200.into(), vec![sse], Pings, None, None).boxed()
            }
            _ => tiny_http::Response::from_string(SESSION_STREAM)
                .with_header(sse)
                .boxed(),
        }
    }

    /// The hub's answer to an upgrade to the ACP socket, as `backend/hub/acp.ts` gives it: a bare 401 without the valid
    /// token, the status `socket_refuses` names, or the socket with the `acp` subprotocol.
    fn upgrade_acp(
        req: tiny_http::Request,
        mut seen: std::sync::MutexGuard<'_, Seen>,
        shared: &Arc<Mutex<Seen>>,
    ) {
        seen.sockets
            .push(header(&req, "Sec-WebSocket-Protocol").unwrap_or_default());
        let valid = header(&req, "Authorization") == Some(format!("Bearer {}", seen.valid));
        let refused = if valid {
            seen.socket_refuses
        } else {
            Some(401)
        };
        drop(seen);
        if let Some(status) = refused {
            let _ = req.respond(tiny_http::Response::empty(status));
            return;
        }
        let key = header(&req, "Sec-WebSocket-Key").unwrap();
        let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
        let res = tiny_http::Response::empty(101)
            .with_header(tiny_http::Header::from_bytes("Sec-WebSocket-Accept", accept).unwrap())
            .with_header(tiny_http::Header::from_bytes("Sec-WebSocket-Protocol", "acp").unwrap());
        let stream = req.upgrade("websocket", res);
        let shared = shared.clone();
        std::thread::spawn(move || acp(stream, shared));
    }

    /// The hub's end of the ACP socket: answers each message with "echo <message>", and closes the socket itself
    /// (1001, "bye") when the page says "bye".
    fn acp(stream: Box<dyn tiny_http::ReadWrite + Send>, seen: Arc<Mutex<Seen>>) {
        let mut ws = WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Server, None);
        loop {
            match ws.read() {
                Ok(Message::Text(t)) if t.as_str() == "bye" => {
                    let _ = ws.close(Some(CloseFrame {
                        code: CloseCode::Away,
                        reason: "bye".into(),
                    }));
                }
                Ok(Message::Text(t)) => {
                    seen.lock().unwrap().socket_got.push(t.to_string());
                    let _ = ws.send(Message::text(format!("echo {t}")));
                }
                Ok(Message::Close(frame)) => seen
                    .lock()
                    .unwrap()
                    .socket_closes
                    .push(frame.map(|f| u16::from(f.code))),
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }

    /// Opens the ACP socket on a thread of its own, as the app does: what the page sends goes into the returned
    /// sender; what the socket gives, then how it ended, come out of the receiver.
    fn open_socket(
        hub: &Hub,
        path: &str,
    ) -> (
        std::sync::mpsc::Sender<Outgoing>,
        std::sync::mpsc::Receiver<Result<Socket, SocketEnd>>,
    ) {
        let (send, outgoing) = std::sync::mpsc::channel();
        let (tell, got) = std::sync::mpsc::channel();
        let hub = hub.clone();
        let path = path.to_string();
        std::thread::spawn(move || {
            let end = hub.socket(&path, &outgoing, |s| tell.send(Ok(s)).unwrap());
            let _ = tell.send(Err(end));
        });
        (send, got)
    }

    fn next<T>(got: &std::sync::mpsc::Receiver<T>) -> T {
        got.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn the_acp_socket_relays_messages_both_ways_and_the_page_closes_it() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let (send, got) = open_socket(&hub, ACP_PATH);
        // Sent before the hub took the upgrade: it goes out once the socket is open.
        send.send(Outgoing::Text("hello".into())).unwrap();
        assert_eq!(next(&got), Ok(Socket::Open));
        assert_eq!(next(&got), Ok(Socket::Message("echo hello".into())));
        send.send(Outgoing::Text(r#"{"jsonrpc":"2.0"}"#.into()))
            .unwrap();
        assert_eq!(
            next(&got),
            Ok(Socket::Message(r#"echo {"jsonrpc":"2.0"}"#.into()))
        );
        send.send(Outgoing::Close).unwrap();
        assert_eq!(next(&got), Err(SocketEnd::Stopped));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.sockets, vec!["acp"]);
        assert_eq!(seen.socket_got, vec!["hello", r#"{"jsonrpc":"2.0"}"#]);
        assert_eq!(seen.socket_closes, vec![Some(1000)]);
    }

    #[test]
    fn the_hub_closing_the_socket_ends_it_with_its_code_and_reason() {
        let (base, _) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let (send, got) = open_socket(&hub, ACP_PATH);
        assert_eq!(next(&got), Ok(Socket::Open));
        send.send(Outgoing::Text("bye".into())).unwrap();
        assert_eq!(
            next(&got),
            Err(SocketEnd::Closed {
                code: Some(1001),
                reason: "bye".into()
            })
        );
    }

    #[test]
    fn a_socket_the_page_lets_go_of_is_closed() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let (send, got) = open_socket(&hub, ACP_PATH);
        assert_eq!(next(&got), Ok(Socket::Open));
        drop(send);
        assert_eq!(next(&got), Err(SocketEnd::Stopped));
        assert_eq!(seen.lock().unwrap().socket_closes, vec![Some(1000)]);
    }

    #[test]
    fn the_socket_refreshes_an_expired_token_and_a_refused_one_signs_out() {
        let (base, seen) = fake_hub();
        let (hub, _, changes) = hub(&base);
        hub.sign_in().unwrap();
        seen.lock().unwrap().valid = "rotated-away".into();
        let (_send, got) = open_socket(&hub, ACP_PATH);
        assert_eq!(next(&got), Ok(Socket::Open));
        assert_eq!(seen.lock().unwrap().sockets.len(), 2);
        {
            let mut s = seen.lock().unwrap();
            s.valid = "revoked".into();
            s.refreshes = false;
        }
        let (_send, got) = open_socket(&hub, ACP_PATH);
        assert_eq!(
            next(&got),
            Err(SocketEnd::Refused {
                status: Some(401),
                error: "not signed in".into()
            })
        );
        assert!(!hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true, false]);
        // Tried once more after the refresh, not again and again; signed out, the hub isn't asked at all.
        assert_eq!(seen.lock().unwrap().sockets.len(), 3);
        let (_send, got) = open_socket(&hub, ACP_PATH);
        assert!(matches!(
            next(&got),
            Err(SocketEnd::Refused {
                status: Some(401),
                ..
            })
        ));
        assert_eq!(seen.lock().unwrap().sockets.len(), 3);
    }

    #[test]
    fn a_read_only_token_is_refused_and_an_unavailable_hub_tried_again() {
        let (base, seen) = fake_hub();
        let (hub, _, changes) = hub(&base);
        hub.sign_in().unwrap();
        seen.lock().unwrap().socket_refuses = Some(403);
        let (_send, got) = open_socket(&hub, ACP_PATH);
        assert!(matches!(
            next(&got),
            Err(SocketEnd::Refused {
                status: Some(403),
                ..
            })
        ));
        for away in [502, 503, 504, 530] {
            seen.lock().unwrap().socket_refuses = Some(away);
            let (_send, got) = open_socket(&hub, ACP_PATH);
            assert!(matches!(next(&got), Err(SocketEnd::Lost(_))), "{away}");
        }
        assert!(hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true]);
    }

    #[test]
    fn only_the_acp_socket_is_opened() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        for path in [
            "/api/live/acp/ticket",
            "/api/live/session",
            "/api/v1/me",
            "/api/live/acp?x=1",
            "/api/live/acp#x",
            "/api/live/acp/",
            "/api/live/x/../acp",
            "/api/live/%61cp",
            "/api/live/acp/%2e%2e/acp",
            "//evil.example/api/live/acp",
            "https://evil.example/api/live/acp",
            "api/live/acp",
        ] {
            let (_send, got) = open_socket(&hub, path);
            assert!(
                matches!(next(&got), Err(SocketEnd::Refused { status: None, .. })),
                "{path}"
            );
        }
        assert!(seen.lock().unwrap().sockets.is_empty());
    }

    #[test]
    fn an_unreachable_hub_loses_the_socket() {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (hub, vault, _) = hub(&format!("http://127.0.0.1:{port}"));
        vault
            .set(&hub.key("tokens"), r#"{"access":"a","refresh":null}"#)
            .unwrap();
        let (_send, got) = open_socket(&hub, ACP_PATH);
        assert!(
            matches!(next(&got), Err(SocketEnd::Lost(ref e)) if e.starts_with("the hub can't be reached")),
        );
    }

    #[test]
    fn the_socket_goes_to_the_hubs_address_as_ws() {
        assert_eq!(
            ws_url("https://hub.example/api/live/acp").unwrap().as_str(),
            "wss://hub.example/api/live/acp"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:4000/api/live/acp")
                .unwrap()
                .as_str(),
            "ws://127.0.0.1:4000/api/live/acp"
        );
        assert!(ws_url("file:///api/live/acp").is_none());
    }

    /// `/api/live/session` as `live.md` describes it: comments, a named event, a numbered one in two data lines, a
    /// line break without a carriage return and one with.
    const SESSION_STREAM: &str = ": connected\n\nevent: session\ndata: {\"state\":\"idle\"}\n\nevent: acp\nid: 7\ndata: {\"a\":1,\r\ndata: \"b\":2}\r\n\r\n: ping\n\ndata:plain\n\n";

    /// A stream that never ends: pings every 20 ms.
    struct Pings;

    impl std::io::Read for Pings {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(20));
            // As many pings as fit, so that the server's buffer sends them at once.
            let ping = b": ping\n\n";
            let n = buf.len() / ping.len() * ping.len();
            for chunk in buf[..n].chunks_mut(ping.len()) {
                chunk.copy_from_slice(ping);
            }
            Ok(n)
        }
    }

    /// Follows a stream until it ends, with what it gave.
    fn follow(hub: &Hub, path: &str, last: Option<&str>) -> (Vec<Live>, StreamEnd) {
        let mut got = vec![];
        let end = hub.stream(path, last, &AtomicBool::new(false), |l| got.push(l));
        (got, end)
    }

    fn event(event: &str, data: &str, id: &str) -> Live {
        Live::Event(Event {
            event: event.into(),
            data: data.into(),
            last_event_id: id.into(),
        })
    }

    #[test]
    fn a_live_stream_comes_as_an_event_source_would_dispatch_it() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let (got, end) = follow(&hub, "/api/live/session?station=s&session=x", Some("6"));
        assert_eq!(
            got,
            vec![
                Live::Open,
                event("session", r#"{"state":"idle"}"#, "6"),
                event("acp", "{\"a\":1,\n\"b\":2}", "7"),
                event("message", "plain", "7"),
            ]
        );
        assert_eq!(end, StreamEnd::Lost("the hub ended the stream".into()));
        assert_eq!(
            seen.lock().unwrap().live,
            vec![("/api/live/session".into(), Some("6".into()))]
        );
    }

    #[test]
    fn only_the_live_streams_are_followed() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        for path in [
            "/api/v1/me",
            "/api/live/../auth/x",
            "/api/live/%2e%2e/v1/x",
            "https://evil.example/api/live/sessions",
        ] {
            let (got, end) = follow(&hub, path, None);
            assert!(got.is_empty(), "{path}");
            assert!(
                matches!(end, StreamEnd::Refused { status: None, .. }),
                "{path}"
            );
        }
        assert!(seen.lock().unwrap().live.is_empty());
    }

    #[test]
    fn an_answer_that_is_no_stream_ends_it_for_good() {
        let (base, _) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        assert_eq!(
            follow(&hub, "/api/live/missing", None).1,
            StreamEnd::Refused {
                status: Some(404),
                error: "no such session".into()
            }
        );
        assert!(matches!(
            follow(&hub, "/api/live/page", None).1,
            StreamEnd::Refused {
                status: Some(200),
                ..
            }
        ));
    }

    #[test]
    fn a_hub_away_behind_its_proxy_is_tried_again() {
        let (base, _) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let (got, end) = follow(&hub, "/api/live/away", None);
        assert!(got.is_empty());
        assert!(matches!(end, StreamEnd::Lost(ref e) if e.contains("502")));
        assert!(hub.signed_in());
    }

    #[test]
    fn a_stream_refreshes_an_expired_token_and_a_revoked_one_signs_out() {
        let (base, seen) = fake_hub();
        let (hub, _, changes) = hub(&base);
        hub.sign_in().unwrap();
        seen.lock().unwrap().valid = "rotated-away".into();
        let (got, _) = follow(&hub, "/api/live/sessions", None);
        assert_eq!(got[0], Live::Open);
        {
            let mut s = seen.lock().unwrap();
            s.valid = "revoked".into();
            s.refreshes = false;
        }
        assert_eq!(
            follow(&hub, "/api/live/sessions", None).1,
            StreamEnd::Refused {
                status: Some(401),
                error: "not signed in".into()
            }
        );
        assert!(!hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn a_stream_stops_when_asked() {
        let (base, _) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            s.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let end = hub.stream("/api/live/forever", None, &stop, |_| {});
        assert_eq!(end, StreamEnd::Stopped);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A browser that follows the hub's redirect back to the app, as the person's would after consent.
    fn browser(url: &str) -> Result<(), String> {
        let url = url.to_string();
        std::thread::spawn(move || {
            let _ = reqwest::blocking::get(url);
        });
        Ok(())
    }

    fn hub(base: &str) -> (Hub, Arc<Memory>, Arc<Mutex<Vec<bool>>>) {
        let vault = Arc::new(Memory::default());
        let changes = Arc::new(Mutex::new(vec![]));
        let c = changes.clone();
        let hub = Hub::new(base, vault.clone(), Return::loopback(browser), move |s| {
            c.lock().unwrap().push(s)
        })
        .unwrap();
        (hub, vault, changes)
    }

    /// The iPhone's address of its own, as the app registers it.
    const SHEET: &str = "app.spanwire.ios:/callback";

    /// A sign-in sheet that follows the hub's redirect and hands back where it went, as ASWebAuthenticationSession
    /// does once the address has the scheme it waits for; `answer` may change that address on the way.
    fn sheet(
        base: &str,
        asked: Arc<Mutex<Vec<String>>>,
        answer: impl Fn(String) -> Result<String, String> + Send + Sync + 'static,
    ) -> (Hub, Arc<Mutex<Vec<bool>>>) {
        let changes = Arc::new(Mutex::new(vec![]));
        let c = changes.clone();
        let follow = move |url: &str, scheme: &str| {
            asked.lock().unwrap().push(scheme.to_string());
            let res = reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap()
                .get(url)
                .send()
                .map_err(|e| e.to_string())?;
            let to = res.headers()["location"].to_str().unwrap().to_string();
            assert!(to.starts_with(&format!("{scheme}:")), "{to}");
            answer(to)
        };
        let hub = Hub::new(
            base,
            Arc::new(Memory::default()),
            Return::sheet(SHEET, follow),
            move |s| c.lock().unwrap().push(s),
        )
        .unwrap();
        (hub, changes)
    }

    #[test]
    fn on_the_iphone_the_sheet_comes_back_to_the_apps_own_address() {
        let (base, seen) = fake_hub();
        let asked = Arc::new(Mutex::new(vec![]));
        let (hub, changes) = sheet(&base, asked.clone(), Ok);
        hub.sign_in().unwrap();
        assert!(hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true]);
        assert_eq!(*asked.lock().unwrap(), vec!["app.spanwire.ios"]);

        let seen = seen.lock().unwrap();
        let reg = &seen.registered[0];
        assert_eq!(reg["application_type"], "native");
        assert_eq!(reg["redirect_uris"], json!([SHEET]));
        let auth = &seen.authorize[0];
        assert_eq!(auth["redirect_uri"], SHEET);
        assert_eq!(auth["code_challenge_method"], "S256");
        let token = &seen.token[0];
        assert_eq!(token["redirect_uri"], SHEET);
        assert_eq!(token["code"], "code-1");
        let challenge = B64.encode(Sha256::digest(token["code_verifier"].as_bytes()));
        assert_eq!(auth["code_challenge"], challenge);
    }

    #[test]
    fn the_sheet_keeps_its_registered_client() {
        let (base, seen) = fake_hub();
        let (hub, _) = sheet(&base, Default::default(), Ok);
        hub.sign_in().unwrap();
        hub.sign_out();
        hub.sign_in().unwrap();
        assert_eq!(seen.lock().unwrap().registered.len(), 1);
    }

    #[test]
    fn a_client_registered_for_another_address_is_registered_again() {
        let (base, seen) = fake_hub();
        let (hub, _) = sheet(&base, Default::default(), Ok);
        hub.save(
            "client",
            &Client {
                id: "old".into(),
                port: 4242,
                redirect: None,
            },
        )
        .unwrap();
        hub.sign_in().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.registered.len(), 1);
        assert_eq!(seen.authorize[0]["client_id"], "client-1");
    }

    /// What a forged answer makes of the real state.
    type Forge = fn(&str) -> String;

    #[test]
    fn a_sheet_answer_with_another_state_or_address_is_refused() {
        let cases: [(Forge, &str); 3] = [
            (
                |_| "app.spanwire.ios:/callback?code=code-1&state=forged".into(),
                "wrong state",
            ),
            (
                |s| format!("app.spanwire.ios:/elsewhere?code=code-1&state={s}"),
                "another address",
            ),
            (
                |s| format!("other.app:/callback?code=code-1&state={s}"),
                "another address",
            ),
        ];
        for (forge, why) in cases {
            let (base, seen) = fake_hub();
            let (hub, changes) = sheet(&base, Default::default(), move |to| {
                let url = Url::parse(&to).unwrap();
                let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
                Ok(forge(&state))
            });
            let err = hub.sign_in().unwrap_err();
            assert!(err.contains(why), "{why}: {err}");
            assert!(!hub.signed_in());
            assert!(changes.lock().unwrap().is_empty());
            assert!(seen.lock().unwrap().token.is_empty(), "{why}");
        }
    }

    #[test]
    fn a_sheet_the_person_closes_signs_nobody_in() {
        let (base, seen) = fake_hub();
        let (hub, changes) = sheet(&base, Default::default(), |_| Err("cancelled".into()));
        assert_eq!(hub.sign_in().unwrap_err(), "cancelled");
        assert!(!hub.signed_in());
        assert!(changes.lock().unwrap().is_empty());
        assert!(seen.lock().unwrap().token.is_empty());
    }

    #[test]
    fn signing_in_registers_a_native_client_and_runs_pkce_for_the_api() {
        let (base, seen) = fake_hub();
        let (hub, _, changes) = hub(&base);
        hub.sign_in().unwrap();
        assert!(hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true]);

        let seen = seen.lock().unwrap();
        let reg = &seen.registered[0];
        assert_eq!(reg["application_type"], "native");
        assert_eq!(reg["token_endpoint_auth_method"], "none");
        assert_eq!(reg["resources"], json!([format!("{base}/api/v1")]));
        let redirect = reg["redirect_uris"][0].as_str().unwrap();
        assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));

        let auth = &seen.authorize[0];
        assert_eq!(auth["client_id"], "client-1");
        assert_eq!(auth["redirect_uri"], redirect);
        assert_eq!(auth["scope"], "openid offline_access");
        assert_eq!(auth["code_challenge_method"], "S256");
        assert_eq!(auth["resource"], format!("{base}/api/v1"));

        let token = &seen.token[0];
        assert_eq!(token["grant_type"], "authorization_code");
        assert_eq!(token["code"], "code-1");
        assert_eq!(token["resource"], format!("{base}/api/v1"));
        let challenge = B64.encode(Sha256::digest(token["code_verifier"].as_bytes()));
        assert_eq!(
            auth["code_challenge"], challenge,
            "the verifier matches the challenge"
        );
    }

    #[test]
    fn a_second_sign_in_keeps_the_registered_client() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        hub.sign_out();
        assert!(!hub.signed_in());
        hub.sign_in().unwrap();
        assert_eq!(seen.lock().unwrap().registered.len(), 1);
    }

    #[test]
    fn the_page_calls_the_api_with_the_apps_token() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        let res = hub
            .request(
                "post",
                "/api/v1/stations",
                Some(json!({ "name": "devbox" })),
            )
            .unwrap();
        assert_eq!(
            res,
            json!({ "status": 200, "body": { "path": "/api/v1/stations" } })
        );
        let api = &seen.lock().unwrap().api;
        assert_eq!(api[0].0, "POST");
        assert_eq!(api[0].2.as_deref(), Some(r#"{"name":"devbox"}"#));
    }

    #[test]
    fn the_deployed_version_is_read_without_the_token() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        let version = json!({ "status": 200, "body": { "commit": "abc", "committedAt": "2026-12-30T00:00:00Z" } });
        assert_eq!(hub.request("get", "/version.json", None).unwrap(), version);
        hub.sign_in().unwrap();
        assert_eq!(hub.request("GET", "/version.json", None).unwrap(), version);
        for (method, path) in [
            ("POST", "/version.json"),
            ("GET", "/version.json?x=1"),
            ("GET", "/version.json#x"),
            ("GET", "/version.json/x"),
            ("GET", "/x/../version.json"),
            ("GET", "https://evil.example/version.json"),
        ] {
            assert!(hub.request(method, path, None).is_err(), "{method} {path}");
        }
        assert_eq!(seen.lock().unwrap().version, vec![None, None]);
    }

    #[test]
    fn only_the_api_is_reachable() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        for path in [
            "/api/auth/oauth2/token",
            "/mcp",
            "/api/v1/../auth/x",
            "/api/v1/%2e%2e/auth/x",
            "/api/v1@evil.example/x",
            "https://evil.example/api/v1/x",
            "api/v1/x",
        ] {
            assert!(hub.request("GET", path, None).is_err(), "{path}");
        }
        assert!(seen.lock().unwrap().api.is_empty());
    }

    #[test]
    fn an_expired_token_is_refreshed_once() {
        let (base, seen) = fake_hub();
        let (hub, _, _) = hub(&base);
        hub.sign_in().unwrap();
        seen.lock().unwrap().valid = "rotated-away".into();
        let res = hub.request("GET", "/api/v1/me", None).unwrap();
        assert_eq!(res["status"], 200);
        let seen = seen.lock().unwrap();
        let refresh = &seen.token[1];
        assert_eq!(refresh["grant_type"], "refresh_token");
        assert_eq!(refresh["refresh_token"], "refresh-1");
        assert_eq!(refresh["resource"], format!("{base}/api/v1"));
    }

    #[test]
    fn a_revoked_token_signs_the_person_out() {
        let (base, seen) = fake_hub();
        let (hub, _, changes) = hub(&base);
        hub.sign_in().unwrap();
        {
            let mut s = seen.lock().unwrap();
            s.valid = "revoked".into();
            s.refreshes = false;
        }
        let signed_out = json!({ "status": 401, "body": { "error": "not signed in" } });
        assert_eq!(hub.request("GET", "/api/v1/me", None).unwrap(), signed_out);
        assert!(!hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true, false]);
        // Signed out, the page's next call is answered the same, without asking the hub.
        let asked = seen.lock().unwrap().api.len();
        assert_eq!(hub.request("GET", "/api/v1/me", None).unwrap(), signed_out);
        assert_eq!(seen.lock().unwrap().api.len(), asked);
    }

    #[test]
    fn an_unreachable_hub_is_an_error() {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (hub, vault, _) = hub(&format!("http://127.0.0.1:{port}"));
        vault
            .set(&hub.key("tokens"), r#"{"access":"a","refresh":null}"#)
            .unwrap();
        let err = hub.request("GET", "/api/v1/me", None).unwrap_err();
        assert!(err.starts_with("the hub can't be reached"), "{err}");
    }

    #[test]
    fn a_callback_with_the_wrong_state_is_refused() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let _ = reqwest::blocking::get(format!("http://127.0.0.1:{port}/favicon.ico"));
            let _ = reqwest::blocking::get(format!(
                "http://127.0.0.1:{port}/callback?code=c&state=forged"
            ));
        });
        let err = callback(
            &listener,
            "expected",
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(err.contains("wrong state"), "{err}");
    }

    /// The chain a missing Secret Service comes as: keyring wraps dbus-secret-service, which wraps the dbus error.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_keychain_without_a_secret_service_says_so_plainly() {
        let missing = |name: &str| {
            keyring::Error::PlatformFailure(Box::new(dbus_secret_service::Error::Dbus(
                dbus::Error::new_custom(name, "no Secret Service here"),
            )))
        };
        assert_eq!(
            plain(missing("org.freedesktop.DBus.Error.ServiceUnknown")),
            "no Secret Service is running, so the app can't keep its tokens"
        );
        assert_eq!(
            plain(missing("org.freedesktop.DBus.Error.NotSupported")),
            "no Secret Service is running, so the app can't keep its tokens"
        );
        assert_eq!(
            plain(missing("org.freedesktop.DBus.Error.FileNotFound")),
            "the session bus the app was pointed at isn't there"
        );
        assert_eq!(
            plain(missing("org.freedesktop.DBus.Error.BadAddress")),
            "the session bus the app was pointed at isn't there"
        );
        // A dbus error the app doesn't name keeps its own words.
        assert_eq!(
            plain(missing("org.freedesktop.DBus.Error.AccessDenied")),
            "Platform secure storage failure: DBus error: no Secret Service here"
        );
    }
}
