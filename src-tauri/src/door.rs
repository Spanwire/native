//! The client of this machine's stations' local doors (station ADR 0017). Each station opens a Unix socket in one
//! folder; only a process signed as Spanwire's app gets in. Over it, one JSON frame per line (Spanwire's local-door
//! wire, `testdata/wire/local`): the station says `hello` and its `sessions`, then pushes `sessions` and `acp` frames
//! as they change and answers each `request` with a `response` of the same id.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Where the stations' doors are on this platform. Only macOS has them so far (station ADR 0017).
pub fn default_folder() -> PathBuf {
    #[cfg(target_os = "macos")]
    return dirs::home_dir()
        .unwrap_or_default()
        .join("Library/Application Support/Spanwire/stations");
    #[cfg(not(target_os = "macos"))]
    return dirs::data_dir()
        .unwrap_or_default()
        .join("spanwire/stations");
}

/// How long a request waits for the door's response.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// The pause before a door that refused the app is knocked on again; it doubles with each refusal, up to `LAST_RETRY`.
const FIRST_RETRY: Duration = Duration::from_secs(3);
const LAST_RETRY: Duration = Duration::from_secs(60);

/// The pause after one more refusal.
fn next_retry(wait: Duration) -> Duration {
    (wait * 2).min(LAST_RETRY)
}

/// A socket file as it is now: a station that restarts opens a new one in the old one's place.
fn identity(path: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.ino(), m.modified().ok()?))
}

/// What the doors tell the app, for the page.
pub enum Event {
    /// Every station and its sessions, after any change.
    Stations(Value),
    /// A station relayed messages of its driven sessions: `{ station, messages }`.
    Acp(Value),
}

#[derive(Default)]
struct Station {
    hello: Value,
    sessions: Vec<Value>,
    /// The sends and searches the station holds for the person's approval (door protocol 3), in the order it held
    /// them; each leaves with its `settled`.
    pending: Vec<Value>,
    /// Why the door is closed to this app, when it is.
    error: Option<String>,
    writer: Option<UnixStream>,
    waiting: HashMap<String, Sender<Value>>,
    /// While the app is connected or connecting to the door, so one door gets one connection.
    connecting: bool,
    /// After a refusal: the socket as it was, the pause that followed, and when the door is knocked on again.
    refused: Option<Refused>,
}

struct Refused {
    socket: Option<(u64, SystemTime)>,
    wait: Duration,
    again: Instant,
}

impl Station {
    /// Holds a request the station waits on the person for; a repeated one replaces the one it had.
    fn hold(&mut self, frame: Value) {
        self.settle(&frame);
        self.pending.push(frame);
    }

    /// Drops a request the station settled.
    fn settle(&mut self, frame: &Value) {
        self.pending.retain(|p| p["id"] != frame["id"]);
    }

    /// Whether to connect again to a door the app knows: one that refused it, once its socket was replaced (its station
    /// restarted) or its pause is over; never while a connection is open or being made.
    fn knock(&self, path: &Path) -> bool {
        match &self.refused {
            _ if self.connecting => false,
            None => false,
            Some(r) => identity(path) != r.socket || Instant::now() >= r.again,
        }
    }
}

/// Every station of this machine with an open door.
#[derive(Clone)]
pub struct Doors {
    folder: PathBuf,
    stations: Arc<Mutex<HashMap<String, Station>>>,
    event: Arc<dyn Fn(Event) + Send + Sync>,
}

impl Doors {
    pub fn new(folder: PathBuf, event: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Doors {
            folder,
            stations: Default::default(),
            event: Arc::new(event),
        }
    }

    /// Connects to every door in the folder it isn't connected to yet, and again to one that refused the app once its
    /// station restarted or its pause is over; called again now and then, since a door opens and closes with its station.
    pub fn scan(&self) {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return;
        };
        for path in entries.flatten().map(|e| e.path()) {
            if path.extension().and_then(|x| x.to_str()) != Some("sock") {
                continue;
            }
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            {
                let mut all = self.stations.lock().unwrap();
                let known = all.contains_key(&name);
                let st = all.entry(name.clone()).or_default();
                if known && !st.knock(&path) {
                    continue;
                }
                st.connecting = true;
            }
            let doors = self.clone();
            std::thread::spawn(move || doors.read(&name, &path));
        }
    }

    /// Scans every three seconds, on a thread of its own.
    pub fn watch(&self) {
        let doors = self.clone();
        std::thread::spawn(move || loop {
            doors.scan();
            std::thread::sleep(Duration::from_secs(3));
        });
    }

    fn read(&self, name: &str, path: &Path) {
        let stream = match UnixStream::connect(path) {
            Ok(s) => s,
            Err(e) => return self.closed(name, path, Some(format!("cannot connect: {e}"))),
        };
        if let Some(st) = self.stations.lock().unwrap().get_mut(name) {
            st.writer = stream.try_clone().ok();
        }
        let mut greeted = false;
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            greeted = true;
            self.frame(name, frame);
        }
        // The door closes at once on a peer it doesn't accept, before any hello.
        let reason = (!greeted).then(|| {
            "the door didn't let this app in: is it signed as the station expects?".to_string()
        });
        self.closed(name, path, reason);
    }

    /// Takes one frame of a station's door into its state, or hands it to whoever waits for it.
    fn frame(&self, name: &str, frame: Value) {
        match frame["type"].as_str() {
            Some("hello") => self.update(name, |st| {
                st.hello = frame;
                st.error = None;
                st.refused = None;
            }),
            Some("sessions") => self.update(name, |st| {
                st.sessions = frame["snapshot"]["sessions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            }),
            Some("pending") => self.update(name, |st| st.hold(frame)),
            Some("settled") => self.update(name, |st| st.settle(&frame)),
            Some("acp") => (self.event)(Event::Acp(
                json!({ "station": name, "messages": frame["messages"] }),
            )),
            Some("response") => {
                let waiter = frame["id"].as_str().and_then(|id| {
                    self.stations
                        .lock()
                        .unwrap()
                        .get_mut(name)
                        .and_then(|st| st.waiting.remove(id))
                });
                if let Some(tx) = waiter {
                    let _ = tx.send(frame);
                }
            }
            _ => {}
        }
    }

    fn update(&self, name: &str, change: impl FnOnce(&mut Station)) {
        if let Some(st) = self.stations.lock().unwrap().get_mut(name) {
            change(st);
        }
        (self.event)(Event::Stations(self.snapshot()));
    }

    /// A station that stopped is forgotten; one whose door refused the app stays, with the reason, and is knocked on
    /// again after a pause that grows with each refusal, or at once when its socket is replaced.
    fn closed(&self, name: &str, path: &Path, refused: Option<String>) {
        {
            let mut all = self.stations.lock().unwrap();
            match refused {
                None => {
                    all.remove(name);
                }
                Some(reason) => {
                    if let Some(st) = all.get_mut(name) {
                        let wait = st
                            .refused
                            .as_ref()
                            .map_or(FIRST_RETRY, |r| next_retry(r.wait));
                        st.writer = None;
                        st.waiting.clear();
                        st.pending.clear();
                        st.error = Some(reason);
                        st.connecting = false;
                        st.refused = Some(Refused {
                            socket: identity(path),
                            wait,
                            again: Instant::now() + wait,
                        });
                    }
                }
            }
        }
        (self.event)(Event::Stations(self.snapshot()));
    }

    /// Every station by its door's name: `{ hello, sessions, pending, error }`.
    pub fn snapshot(&self) -> Value {
        let all = self.stations.lock().unwrap();
        let mut out = Map::new();
        for (name, st) in all.iter() {
            out.insert(
                name.clone(),
                json!({
                    "hello": st.hello,
                    "sessions": st.sessions,
                    "pending": st.pending,
                    "error": st.error
                }),
            );
        }
        Value::Object(out)
    }

    /// Sends one request to a station's door and waits for its response frame.
    pub fn request(&self, station: &str, action: &str, args: Value) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = channel();
        {
            let mut all = self.stations.lock().unwrap();
            let st = all.get_mut(station).ok_or("no such station")?;
            let mut line =
                json!({ "type": "request", "id": id, "action": action, "args": args }).to_string();
            line.push('\n');
            st.waiting.insert(id.clone(), tx); // before writing: the response may come back at once
            let written = match st.writer.as_mut() {
                Some(w) => w.write_all(line.as_bytes()).map_err(|e| e.to_string()),
                None => Err("the door is not open".to_string()),
            };
            if let Err(e) = written {
                st.waiting.remove(&id);
                return Err(e);
            }
        }
        rx.recv_timeout(ANSWER_WITHIN)
            .map_err(|_| "no answer from the door".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;

    /// A fixture of Spanwire's local-door wire.
    fn fixture(name: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../testdata/wire/local")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A door that lets everyone in: hello, sessions and relayed messages, then each request answered with
    /// `answer(request)`.
    fn door(folder: &Path, name: &str, answer: fn(&Value) -> Value) {
        let listener = UnixListener::bind(folder.join(format!("{name}.sock"))).unwrap();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut w = conn.try_clone().unwrap();
                    for f in [
                        fixture("hello.json"),
                        fixture("sessions.json"),
                        fixture("acp.json"),
                        fixture("pending.json"),
                        fixture("pending-search.json"),
                        fixture("settled.json"),
                    ] {
                        writeln!(w, "{f}").unwrap();
                    }
                    for line in BufReader::new(conn).lines().map_while(Result::ok) {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        let mut res = answer(&req);
                        res["id"] = req["id"].clone();
                        writeln!(w, "{res}").unwrap();
                    }
                });
            }
        });
    }

    /// A door that closes every connection at once, as the station's does to an unsigned peer; counts the knocks.
    fn shut_door(folder: &Path, name: &str) -> Arc<AtomicUsize> {
        let listener = UnixListener::bind(folder.join(format!("{name}.sock"))).unwrap();
        let knocks = Arc::new(AtomicUsize::new(0));
        let counted = knocks.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                counted.fetch_add(1, Ordering::SeqCst);
                drop(conn);
            }
        });
        knocks
    }

    fn doors(folder: &Path) -> (Doors, Receiver<Value>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let doors = Doors::new(folder.to_path_buf(), move |e| {
            let v = match e {
                Event::Stations(s) => json!({ "stations": s }),
                Event::Acp(a) => json!({ "acp": a }),
            };
            let _ = tx.lock().unwrap().send(v);
        });
        (doors, rx)
    }

    /// Waits for the first event that `ok` accepts.
    fn until(rx: &Receiver<Value>, ok: impl Fn(&Value) -> bool) -> Value {
        loop {
            let e = rx.recv_timeout(Duration::from_secs(5)).expect("no event");
            if ok(&e) {
                return e;
            }
        }
    }

    #[test]
    fn a_station_is_known_by_its_hello_and_sessions() {
        let dir = tempfile::tempdir().unwrap();
        door(dir.path(), "devbox", |_| json!({}));
        let (doors, rx) = doors(dir.path());
        doors.scan();
        let e = until(&rx, |e| {
            e["stations"]["devbox"]["sessions"]
                .as_array()
                .is_some_and(|s| !s.is_empty())
        });
        let st = &e["stations"]["devbox"];
        assert_eq!(st["hello"]["boundary"], fixture("hello.json")["boundary"]);
        assert_eq!(
            st["sessions"],
            fixture("sessions.json")["snapshot"]["sessions"]
        );
        assert!(st["error"].is_null());
    }

    #[test]
    fn held_sends_reach_the_page_until_they_are_settled() {
        let dir = tempfile::tempdir().unwrap();
        door(dir.path(), "devbox", |_| json!({}));
        let (doors, rx) = doors(dir.path());
        doors.scan();
        // pending.json is settled (settled.json); pending-search.json still waits
        let e = until(&rx, |e| {
            e["stations"]["devbox"]["pending"]
                .as_array()
                .is_some_and(|p| p.len() == 1 && p[0]["kind"] == "search")
        });
        assert_eq!(
            e["stations"]["devbox"]["pending"][0],
            fixture("pending-search.json")
        );
    }

    #[test]
    fn relayed_messages_reach_the_page_with_their_station() {
        let dir = tempfile::tempdir().unwrap();
        door(dir.path(), "devbox", |_| json!({}));
        let (doors, rx) = doors(dir.path());
        doors.scan();
        let e = until(&rx, |e| !e["acp"].is_null());
        assert_eq!(e["acp"]["station"], "devbox");
        assert_eq!(e["acp"]["messages"], fixture("acp.json")["messages"]);
    }

    #[test]
    fn a_request_gets_the_response_of_its_own_id() {
        let dir = tempfile::tempdir().unwrap();
        door(dir.path(), "devbox", |req| {
            assert_eq!(req["action"], "history");
            fixture("response-history.json")
        });
        let (doors, rx) = doors(dir.path());
        doors.scan();
        until(&rx, |e| !e["stations"]["devbox"]["hello"].is_null());
        let args = fixture("request-history.json")["args"].clone();
        let res = doors.request("devbox", "history", args).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["result"], fixture("response-history.json")["result"]);
    }

    #[test]
    fn a_door_that_refuses_the_app_says_so() {
        let dir = tempfile::tempdir().unwrap();
        shut_door(dir.path(), "apple");
        let (doors, rx) = doors(dir.path());
        doors.scan();
        let e = until(&rx, |e| !e["stations"]["apple"]["error"].is_null());
        assert!(e["stations"]["apple"]["error"]
            .as_str()
            .unwrap()
            .contains("signed"));
        assert!(doors.request("apple", "history", json!({})).is_err());
    }

    #[test]
    fn a_refused_door_that_opens_again_is_let_in_without_restarting_the_app() {
        let dir = tempfile::tempdir().unwrap();
        shut_door(dir.path(), "personal");
        let (doors, rx) = doors(dir.path());
        doors.scan();
        until(&rx, |e| !e["stations"]["personal"]["error"].is_null());
        // The station restarts as a build that lets the app in: a new socket in the old one's place.
        std::fs::remove_file(dir.path().join("personal.sock")).unwrap();
        door(dir.path(), "personal", |_| json!({}));
        doors.scan();
        let e = until(&rx, |e| {
            e["stations"]["personal"]["hello"]["name"] == "devbox"
        });
        assert!(e["stations"]["personal"]["error"].is_null());
    }

    #[test]
    fn a_door_that_keeps_refusing_is_not_knocked_on_in_a_tight_loop() {
        let dir = tempfile::tempdir().unwrap();
        let knocks = shut_door(dir.path(), "apple");
        let (doors, rx) = doors(dir.path());
        doors.scan();
        until(&rx, |e| !e["stations"]["apple"]["error"].is_null());
        for _ in 0..20 {
            doors.scan();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(knocks.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_pause_before_knocking_again_grows_to_a_limit() {
        let waits: Vec<u64> = std::iter::successors(Some(FIRST_RETRY), |w| Some(next_retry(*w)))
            .take(7)
            .map(|w| w.as_secs())
            .collect();
        assert_eq!(waits, [3, 6, 12, 24, 48, 60, 60]);
    }

    #[test]
    fn an_unknown_station_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let (doors, _rx) = doors(dir.path());
        assert_eq!(
            doors.request("nowhere", "stop", json!({})).unwrap_err(),
            "no such station"
        );
    }
}
