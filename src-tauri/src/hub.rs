//! The app's client of the hub (ADR 0067, 0068, 0069 in Spanwire/spanwire): it signs the person in as a native OAuth
//! client and calls `/api/v1` for the page, so the token never reaches the page's JavaScript.
//!
//! Sign-in (RFC 8252): the app registers itself once by dynamic client registration, then runs the authorization code
//! flow with PKCE in the system browser, which comes back to a loopback port the app listens on. The client and its
//! tokens are kept in the vault (the system's keychain), by hub.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// The hub the app uses unless `SPANWIRE_HUB_URL` names another (a development or test hub).
pub const DEFAULT_HUB: &str = "https://app.spanwire.app";

/// How long sign-in waits for the browser to come back.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(300);

/// Where the app keeps its client and its tokens: the keychain, a map in the tests.
pub trait Vault: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str);
}

/// The system's keychain (macOS Keychain, Windows Credential Manager), under the app's identifier.
pub struct Keychain;

impl Keychain {
    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new("app.spanwire.native", key).map_err(|e| e.to_string())
    }
}

impl Vault for Keychain {
    fn get(&self, key: &str) -> Option<String> {
        Self::entry(key).ok()?.get_password().ok()
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        Self::entry(key)?
            .set_password(value)
            .map_err(|e| e.to_string())
    }
    fn delete(&self, key: &str) {
        if let Ok(e) = Self::entry(key) {
            let _ = e.delete_credential();
        }
    }
}

/// The client the app registered with a hub, and the loopback port it registered as its redirect.
#[derive(Serialize, Deserialize)]
struct Client {
    id: String,
    port: u16,
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access: String,
    refresh: Option<String>,
}

/// Opens a URL in the system browser.
type Browse = dyn Fn(&str) -> Result<(), String> + Send + Sync;

/// One hub, signed in or not.
#[derive(Clone)]
pub struct Hub {
    base: Url,
    http: reqwest::blocking::Client,
    vault: Arc<dyn Vault>,
    browse: Arc<Browse>,
    /// Told whether the person is signed in, after every change.
    changed: Arc<dyn Fn(bool) + Send + Sync>,
}

impl Hub {
    pub fn new(
        base: &str,
        vault: Arc<dyn Vault>,
        browse: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
        changed: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let base = Url::parse(base.trim_end_matches('/')).map_err(|e| e.to_string())?;
        // reqwest's native TLS checks certificates against the system's trust store (conventions: HTTPS clients).
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Hub {
            base,
            http,
            vault,
            browse: Arc::new(browse),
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

    /// Signs the person in through the system browser; returns once the hub has given the app its tokens.
    pub fn sign_in(&self) -> Result<(), String> {
        let (client, listener) = self.client()?;
        let redirect = redirect_uri(client.port);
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
        (self.browse)(authorize.as_str())?;
        let code = callback(&listener, &state, Instant::now() + SIGN_IN_WITHIN)?;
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

    /// The registered client and a listener on its redirect port. A client whose port is taken is replaced by a new
    /// one on a free port: a loopback redirect is registered with its port.
    fn client(&self) -> Result<(Client, TcpListener), String> {
        if let Some(c) = self.load::<Client>("client") {
            if let Ok(l) = TcpListener::bind(("127.0.0.1", c.port)) {
                return Ok((c, l));
            }
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let res = self
            .http
            .post(self.url("/api/auth/oauth2/register"))
            .json(&json!({
                "client_name": "Spanwire",
                "application_type": "native",
                "redirect_uris": [redirect_uri(port)],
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
        };
        self.save("client", &client)?;
        Ok((client, listener))
    }

    /// Asks the token endpoint, with the resource, and returns the tokens it gives.
    fn token(&self, form: &[(&str, &str)]) -> Result<Tokens, String> {
        let resource = self.resource();
        let mut form = form.to_vec();
        form.push(("resource", &resource));
        let res = self
            .http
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

    /// The page's call to the hub's API: `path` under `/api/v1`, answered as `{ status, body }`. An expired token is
    /// refreshed once; a token the hub no longer takes signs the person out.
    pub fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        // Checked after parsing too, which resolves dot segments ("%2e%2e" included).
        let parsed = Url::parse(&self.url(path)).ok();
        let api = parsed
            .as_ref()
            .is_some_and(|u| u.origin() == self.base.origin() && u.path().starts_with("/api/v1/"));
        if !path.starts_with("/api/v1/") || !api || path.contains('#') {
            return Err(format!("the app calls only /api/v1, not {path}"));
        }
        let method = reqwest::Method::from_bytes(method.to_uppercase().as_bytes())
            .map_err(|_| format!("no such method: {method}"))?;
        let tokens = self.load::<Tokens>("tokens").ok_or("not signed in")?;
        let mut res = self.send(&method, path, &body, &tokens.access)?;
        if res.status() == reqwest::StatusCode::UNAUTHORIZED {
            let fresh = self.refresh(&tokens)?;
            res = self.send(&method, path, &body, &fresh.access)?;
            if res.status() == reqwest::StatusCode::UNAUTHORIZED {
                self.sign_out();
                return Err("not signed in".into());
            }
        }
        let status = res.status().as_u16();
        let text = res.text().unwrap_or_default();
        let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        Ok(json!({ "status": status, "body": body }))
    }

    fn send(
        &self,
        method: &reqwest::Method,
        path: &str,
        body: &Option<Value>,
        token: &str,
    ) -> Result<reqwest::blocking::Response, String> {
        let mut req = self
            .http
            .request(method.clone(), self.url(path))
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.json(b);
        }
        req.send()
            .map_err(|e| format!("the hub can't be reached: {e}"))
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
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        let result = if q.get("state").map(String::as_str) != Some(state) {
            Err("the sign-in came back with the wrong state".to_string())
        } else if let Some(e) = q.get("error") {
            Err(format!("the hub refused the sign-in: {e}"))
        } else {
            q.get("code")
                .cloned()
                .ok_or_else(|| "the sign-in came back without a code".to_string())
        };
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

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, String>>);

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

    /// What the fake hub saw and how it behaves.
    #[derive(Default)]
    struct Seen {
        registered: Vec<Value>,
        authorize: Vec<HashMap<String, String>>,
        token: Vec<HashMap<String, String>>,
        api: Vec<(String, String, Option<String>)>,
        /// The access token `/api/v1` accepts.
        valid: String,
        /// Whether a refresh is answered with a new token.
        refreshes: bool,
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
                req.as_reader().read_to_string(&mut body).unwrap();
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
        let hub = Hub::new(base, vault.clone(), browser, move |s| {
            c.lock().unwrap().push(s)
        })
        .unwrap();
        (hub, vault, changes)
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
        assert_eq!(
            hub.request("GET", "/api/v1/me", None).unwrap_err(),
            "not signed in"
        );
        assert!(!hub.signed_in());
        assert_eq!(*changes.lock().unwrap(), vec![true, false]);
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
}
