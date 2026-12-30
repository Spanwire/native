// The bridge (ADR 0069 in Spanwire/spanwire): what the app adds to its page before the page's own scripts.
// - window.spanwireNative.platform: "macos", "windows", "linux" or "ios", as the app tells it. On a phone there is no
//   stations, request, "spanwire:local" or "spanwire:acp": it has no stations of its own, so the page sees only the hub.
// - window.spanwireNative.stations: this machine's stations by their door's name, { hello, sessions, error }.
// - "spanwire:local" on window, after every change of the stations (detail: the stations).
// - "spanwire:acp" on window, for each batch a station relays (detail: { station, messages }).
// - window.spanwireNative.request(station, action, args): one request to a station's door, resolving with its
//   response frame ({ ok, result } or { error }).
// - window.spanwireNative.hub: the hub, through the app, which holds the token (the page never does).
//   - signedIn: whether the person is signed in; "spanwire:hub" on window after every change (detail: { signedIn }).
//   - signIn(): sign-in in the system browser (on the iPhone its sign-in sheet), resolving once the app has its tokens; signOut().
//   - push.apple.on(lang), push.apple.off(): only in an iPhone build with notifications through Apple (the apple-push
//     feature): asks the person, registers with Apple and gives the hub the device token (resolving with it), or takes
//     it back. Without them there is no push. In that build a tapped notification opens its path (push.rs) in the
//     page: "spanwire:open" on window first (cancelable, detail: { path }), which the page may handle with its own
//     router and cancel; else the bridge moves the page's history there and tells the router with a "popstate".
//   - request(method, path, body): a call to the hub's /api/v1, resolving with { status, body }, as fetch would. Signed
//     out (no token, or the hub no longer takes it) it resolves with { status: 401, body: { error: "not signed in" } };
//     it rejects only when the hub can't be reached. GET /version.json, the deployed web UI's version, is the one path
//     outside /api/v1; it is asked without the token.
//   - stream(path, events, on, state): follows one of the hub's live streams (path under /api/live, the hub's
//     live.md) until the returned function is called. on(event, data) gets each of the named events with its data
//     parsed; state("live" | "connecting" | "lost") says how the connection goes, as the web UI's client/hub.ts reads
//     an EventSource. A lost connection is tried again with the last event's id; a refusal (not signed in, not
//     found) ends it for good.
//   - socket(path, on): the hub's ACP WebSocket (path "/api/live/acp" only, the hub's live.md), opened by the app with its
//     token, returning { send(text), close() }. on("open"), on("message", text) for each of the hub's messages, then
//     on("close", { code, reason, retry, status, error }) once, unless the page closed it; retry says whether a new one may help.
// - <html class="spanwire-native macos|windows|linux|ios">, for the web UI's own look inside the app, with "fullscreen" while
//   the window is in full screen (macOS hides its window buttons there).
// - On the iPhone, --spanwire-text-size on <html>: the text size the person chose in Settings as a share of the default
//   ("135%"), kept current; it styles nothing itself, the web UI's CSS applies it.
(() => {
  if (window.spanwireNative) return;
  const { invoke } = window.__TAURI_INTERNALS__;
  const listen = (event, handler) =>
    invoke("plugin:event|listen", { event, target: { kind: "Any" }, handler: window.__TAURI_INTERNALS__.transformCallback(handler) });
  // Told by the app (lib.rs), not read from the user agent, which says "Mac OS X" on an iPhone too.
  const platform = "__SPANWIRE_PLATFORM__";
  // On the iPhone, the person's text size as a share of the default (phone.rs), told at start and on every change.
  const textSize = Number("__SPANWIRE_TEXT_SIZE__");
  // Only a computer has stations of its own; on a phone the page sees the hub alone, as in a browser.
  const computer = platform !== "ios" && platform !== "android";

  function setTextSize(share) {
    document.documentElement.style.setProperty("--spanwire-text-size", `${Math.round(share * 100)}%`);
  }

  let stations = {};
  let signedIn = false;
  const setSignedIn = (next) => {
    signedIn = next;
    window.dispatchEvent(new CustomEvent("spanwire:hub", { detail: { signedIn } }));
  };
  const parse = (data) => {
    try {
      return JSON.parse(data);
    } catch {
      return data;
    }
  };
  // The live streams by their id; each connection gets a new one, so a late event of a closed one finds nothing.
  const streams = new Map();
  class HubStream extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSED = 2;
    #id = null;
    #last = "";
    constructor(path) {
      super();
      this.url = path;
      this.withCredentials = false;
      this.readyState = HubStream.CONNECTING;
      this.onopen = this.onmessage = this.onerror = null;
      this.#connect();
    }
    #fire(event) {
      const handler = this[`on${event.type}`];
      if (typeof handler === "function") handler.call(this, event);
      this.dispatchEvent(event);
    }
    #connect() {
      const id = crypto.randomUUID();
      this.#id = id;
      streams.set(id, this);
      invoke("hub_stream_open", { id, path: this.url, lastEventId: this.#last || null }).catch(() =>
        this.got({ id, kind: "end", retry: false }),
      );
    }
    got(p) {
      if (p.id !== this.#id || this.readyState === HubStream.CLOSED) return;
      if (p.kind === "open") {
        this.readyState = HubStream.OPEN;
        this.#fire(new Event("open"));
      } else if (p.kind === "event") {
        this.#last = p.lastEventId;
        this.#fire(new MessageEvent(p.event, { data: p.data, lastEventId: p.lastEventId }));
      } else if (p.kind === "end") {
        streams.delete(p.id);
        this.#id = null;
        if (p.retry) {
          this.readyState = HubStream.CONNECTING;
          this.#fire(new Event("error"));
          setTimeout(() => this.readyState === HubStream.CONNECTING && this.#connect(), 3000);
        } else {
          this.readyState = HubStream.CLOSED;
          this.#fire(new Event("error"));
        }
      }
    }
    close() {
      this.readyState = HubStream.CLOSED;
      if (this.#id) {
        streams.delete(this.#id);
        invoke("hub_stream_close", { id: this.#id }).catch(() => {});
        this.#id = null;
      }
    }
  }
  // Notifications through Apple, only in an iPhone build with them (push.rs); else there is no hub.push.
  let push;
  if (platform === "ios" && "__SPANWIRE_APPLE_PUSH__" === "on") {
    push = Object.freeze({
      apple: Object.freeze({
        on(lang) {
          return invoke("push_apple_on", { lang });
        },
        off: () => invoke("push_apple_off"),
      }),
    });
  }
  // The path of a tapped notification, from the app, which keeps it until the page is there: at start (the tap that
  // started the app) and when the app says there is one. Only the page's own paths, as the app checked.
  function openPath(path) {
    if (typeof path !== "string" || !path.startsWith("/") || path.startsWith("//")) {
      return;
    }
    const asked = new CustomEvent("spanwire:open", { detail: { path }, cancelable: true });
    if (window.dispatchEvent(asked)) {
      window.history.pushState(null, "", path);
      window.dispatchEvent(new PopStateEvent("popstate", { state: null }));
    }
  }
  const openTapped = () => invoke("push_opened").then(openPath, () => {});
  // The hub's sockets by their id, each with the page's `on`; a closed one is gone, so a late message finds nothing.
  const sockets = new Map();
  const socketEvent = ({ payload }) => {
    const { id, kind, data, ...end } = payload;
    const on = sockets.get(id);
    if (!on) {
      return;
    }
    if (kind === "close") {
      sockets.delete(id);
      on("close", end);
    } else if (kind === "message") {
      on(kind, data);
    } else {
      on(kind);
    }
  };
  // A socket the app refused to open closes at once, for good.
  const refuseSocket = ({ id, on }) => {
    if (sockets.delete(id)) {
      on("close", { retry: false, error: "the app refused the socket" });
    }
  };
  const closeSocket = ({ id, opened }) => {
    if (sockets.delete(id)) {
      opened.then(() => invoke("hub_socket_close", { id })).catch(() => {});
    }
  };
  // Sent once the app has the socket: what the page sends before the hub took it goes out once it has.
  const sendOnSocket = ({ id, opened }, text) => opened.then(() => invoke("hub_socket_send", { id, text }));
  const openSocket = (path, on) => {
    const socket = { id: crypto.randomUUID(), on };
    sockets.set(socket.id, on);
    socket.opened = invoke("hub_socket_open", { id: socket.id, path });
    socket.opened.catch(() => refuseSocket(socket));
    return Object.freeze({ send: sendOnSocket.bind(null, socket), close: closeSocket.bind(null, socket) });
  };
  const hub = Object.freeze({
    ...(push && { push }),
    get signedIn() {
      return signedIn;
    },
    signIn: () => invoke("hub_sign_in"),
    signOut: () => invoke("hub_sign_out"),
    request: (method, path, body) => invoke("hub_request", { method, path, body: body ?? null }),
    stream: (path, events, on, state = () => {}) => {
      const source = new HubStream(path);
      source.onopen = () => state("live");
      source.onerror = () => state(source.readyState === HubStream.CLOSED ? "lost" : "connecting");
      for (const event of events) source.addEventListener(event, (e) => on(event, parse(e.data)));
      return () => source.close();
    },
    socket: openSocket,
  });
  const native = { hub, platform };
  if (computer) {
    Object.defineProperties(native, {
      stations: { get: () => stations, enumerable: true },
      request: {
        value: (station, action, args) => invoke("door_request", { station, action, args }),
        enumerable: true,
      },
    });
  }
  const setStations = (next) => {
    stations = next;
    window.dispatchEvent(new CustomEvent("spanwire:local", { detail: stations }));
  };
  window.spanwireNative = Object.freeze(native);

  document.documentElement.classList.add("spanwire-native", platform);
  listen("hub:signed-in", (e) => setSignedIn(e.payload));
  listen("hub:stream", (e) => streams.get(e.payload.id)?.got(e.payload));
  listen("hub:socket", socketEvent);
  if (computer) {
    listen("door:stations", (e) => setStations(e.payload));
    listen("door:acp", (e) => window.dispatchEvent(new CustomEvent("spanwire:acp", { detail: e.payload })));
    listen("window:fullscreen", (e) => document.documentElement.classList.toggle("fullscreen", e.payload === true));
    invoke("door_stations").then(setStations, () => {});
  }
  if (push) {
    listen("push:opened", openTapped);
    openTapped();
  }
  if (platform === "ios") {
    setTextSize(textSize);
    listen("phone:text-size", ({ payload }) => setTextSize(payload));
  }
  invoke("hub_signed_in").then(setSignedIn, () => {});
})();
