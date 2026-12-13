// The bridge (ADR 0069 in Spanwire/spanwire): what the app adds to its page before the page's own scripts.
// - window.spanwireNative.stations: this machine's stations by their door's name, { hello, sessions, error }.
// - "spanwire:local" on window, after every change of the stations (detail: the stations).
// - "spanwire:acp" on window, for each batch a station relays (detail: { station, messages }).
// - window.spanwireNative.request(station, action, args): one request to a station's door, resolving with its
//   response frame ({ ok, result } or { error }).
// - window.spanwireNative.hub: the hub, through the app, which holds the token (the page never does).
//   - signedIn: whether the person is signed in; "spanwire:hub" on window after every change (detail: { signedIn }).
//   - signIn(): sign-in in the system browser, resolving once the app has its tokens; signOut().
//   - request(method, path, body): a call to the hub's /api/v1, resolving with { status, body }; rejected with
//     "not signed in" when there is no token, or the hub no longer takes it.
// - <html class="spanwire-native macos|windows|linux">, for the web UI's own look inside the app.
(() => {
  if (window.spanwireNative) return;
  const { invoke } = window.__TAURI_INTERNALS__;
  const listen = (event, handler) =>
    invoke("plugin:event|listen", { event, target: { kind: "Any" }, handler: window.__TAURI_INTERNALS__.transformCallback(handler) });
  const ua = navigator.userAgent;
  const platform = /Mac/.test(ua) ? "macos" : /Windows/.test(ua) ? "windows" : "linux";

  let stations = {};
  let signedIn = false;
  const setSignedIn = (next) => {
    signedIn = next;
    window.dispatchEvent(new CustomEvent("spanwire:hub", { detail: { signedIn } }));
  };
  const hub = Object.freeze({
    get signedIn() {
      return signedIn;
    },
    signIn: () => invoke("hub_sign_in"),
    signOut: () => invoke("hub_sign_out"),
    request: (method, path, body) => invoke("hub_request", { method, path, body: body ?? null }),
  });
  const native = {
    hub,
    platform,
    get stations() {
      return stations;
    },
    request: (station, action, args) => invoke("door_request", { station, action, args }),
  };
  const setStations = (next) => {
    stations = next;
    window.dispatchEvent(new CustomEvent("spanwire:local", { detail: stations }));
  };
  window.spanwireNative = Object.freeze(native);

  document.documentElement.classList.add("spanwire-native", platform);
  listen("door:stations", (e) => setStations(e.payload));
  listen("door:acp", (e) => window.dispatchEvent(new CustomEvent("spanwire:acp", { detail: e.payload })));
  listen("hub:signed-in", (e) => setSignedIn(e.payload));
  invoke("door_stations").then(setStations, () => {});
  invoke("hub_signed_in").then(setSignedIn, () => {});
})();
