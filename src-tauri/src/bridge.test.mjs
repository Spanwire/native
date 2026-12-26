// The bridge's live streams and sockets (bridge.js), against a fake of Tauri's IPC: `node --test src-tauri/src`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const bridge = readFileSync(new URL("./bridge.js", import.meta.url), "utf8");

/** The bridge in a window of its own, told its platform as lib.rs tells it, with the commands it invoked and a way to
 * send it the app's events. */
function app({ refuse = [], platform = "macos", textSize = 1, applePush = "off", opened = [] } = {}) {
  const invoked = [];
  const listeners = {};
  const callbacks = [];
  const timers = [];
  const classes = new Set();
  const classList = {
    add: (...names) => names.forEach((n) => classes.add(n)),
    toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)),
  };
  const style = new Map();
  const window = new EventTarget();
  const visited = [];
  window.history = { pushState: (_state, _title, path) => visited.push(path) };
  class PopStateEvent extends Event {}
  const context = {
    window,
    navigator: { userAgent: "Macintosh" },
    document: { documentElement: { classList, style: { setProperty: (name, value) => style.set(name, value) } } },
    crypto,
    EventTarget,
    Event,
    MessageEvent,
    CustomEvent,
    PopStateEvent,
    setTimeout: (f) => timers.push(f),
  };
  window.__TAURI_INTERNALS__ = {
    transformCallback: (f) => callbacks.push(f) - 1,
    invoke: async (cmd, args) => {
      if (cmd === "plugin:event|listen") listeners[args.event] = callbacks[args.handler];
      else invoked.push({ cmd, args });
      if (refuse.includes(cmd)) throw new Error(`the app refused ${cmd}`);
      if (cmd === "push_opened") return opened.shift() ?? null;
      return cmd === "door_stations" ? {} : cmd === "hub_signed_in" ? true : undefined;
    },
  };
  vm.runInNewContext(
    bridge
      .replaceAll("__SPANWIRE_PLATFORM__", platform)
      .replaceAll("__SPANWIRE_TEXT_SIZE__", String(textSize))
      .replaceAll("__SPANWIRE_APPLE_PUSH__", applePush),
    context,
  );
  const emit = (event, payload) => listeners[event]({ payload });
  const streamsOpened = () => invoked.filter((i) => i.cmd === "hub_stream_open").map((i) => i.args);
  const tick = () => new Promise((r) => setImmediate(r));
  return { native: window.spanwireNative, window, visited, invoked, emit, opened: streamsOpened, timers, tick, classes, listeners, style };
}

/** Follows a stream as client/hub.ts does, with what it got and the states it went through. */
function follow(native, path, events) {
  const got = [];
  const states = [];
  const close = native.hub.stream(
    path,
    events,
    (event, data) => got.push([event, data]),
    (s) => states.push(s),
  );
  return { got, states, close };
}

test("a stream gives the named events with their data parsed", () => {
  const { native, emit, opened } = app();
  const { got, states } = follow(native, "/api/live/session?station=s&session=x", ["session", "acp"]);
  const [{ id, path, lastEventId }] = opened();
  assert.equal(path, "/api/live/session?station=s&session=x");
  assert.equal(lastEventId, null);

  emit("hub:stream", { id, kind: "open" });
  emit("hub:stream", { id, kind: "event", event: "acp", data: '{"seq":7}', lastEventId: "7" });
  emit("hub:stream", { id, kind: "event", event: "reload", data: "{}", lastEventId: "7" });
  emit("hub:stream", { id, kind: "event", event: "session", data: "not json", lastEventId: "7" });
  emit("hub:stream", { id: "another", kind: "event", event: "acp", data: "{}", lastEventId: "" });
  assert.deepEqual(states, ["live"]);
  assert.equal(
    JSON.stringify(got),
    JSON.stringify([
      ["acp", { seq: 7 }],
      ["session", "not json"],
    ]),
  );
});

test("a lost stream connects again with the last event's id", () => {
  const { native, emit, opened, timers } = app();
  const { got, states } = follow(native, "/api/live/session?station=s&session=x", ["acp"]);
  const { id } = opened()[0];
  emit("hub:stream", { id, kind: "open" });
  emit("hub:stream", { id, kind: "event", event: "acp", data: "{}", lastEventId: "7" });
  emit("hub:stream", { id, kind: "end", retry: true, error: "the hub ended the stream" });
  assert.deepEqual(states, ["live", "connecting"]);

  timers.shift()();
  const again = opened()[1];
  assert.notEqual(again.id, id);
  assert.equal(again.lastEventId, "7");
  // A late event of the old connection finds nothing.
  emit("hub:stream", { id, kind: "event", event: "acp", data: "{}", lastEventId: "8" });
  emit("hub:stream", { id: again.id, kind: "open" });
  assert.deepEqual(states, ["live", "connecting", "live"]);
  assert.equal(got.length, 1);
});

test("a refused stream is lost for good", () => {
  const { native, emit, opened, timers } = app();
  const { states } = follow(native, "/api/live/missing", ["session"]);
  const { id } = opened()[0];
  emit("hub:stream", { id, kind: "end", retry: false, status: 404, error: "no such session" });
  assert.deepEqual(states, ["lost"]);
  assert.equal(timers.length, 0);
});

test("the returned function stops the stream in the app", async () => {
  const { native, emit, opened, invoked, tick } = app();
  const { got, close } = follow(native, "/api/live/sessions", ["sessions"]);
  const { id } = opened()[0];
  emit("hub:stream", { id, kind: "open" });
  close();
  await tick();
  // From the bridge's own realm, so compared as JSON.
  assert.equal(JSON.stringify(invoked.at(-1)), JSON.stringify({ cmd: "hub_stream_close", args: { id } }));
  emit("hub:stream", { id, kind: "event", event: "sessions", data: "{}", lastEventId: "" });
  assert.equal(got.length, 0);
});

test("a stream the app refuses to open is lost for good", async () => {
  const { native, tick, timers } = app({ refuse: ["hub_stream_open"] });
  const { states } = follow(native, "/api/v1/me", ["x"]);
  await tick();
  assert.deepEqual(states, ["lost"]);
  assert.equal(timers.length, 0);
});

/** Opens the hub's ACP socket as the web UI would, with what its `on` heard. */
function socket(native, path = "/api/live/acp") {
  const heard = [];
  const ws = native.hub.socket(path, (...event) => heard.push(event));
  return { ws, heard };
}

/** The commands invoked for sockets, as JSON (they come from the bridge's own realm). */
const socketCalls = (invoked) => JSON.stringify(invoked.filter((i) => i.cmd.startsWith("hub_socket_")));

test("a socket's messages come in, and what the page sends goes to the app", async () => {
  const { native, emit, invoked, tick } = app();
  const { ws, heard } = socket(native);
  const [{ args }] = invoked.filter((i) => i.cmd === "hub_socket_open");
  const { id, path } = args;
  assert.equal(path, "/api/live/acp");

  emit("hub:socket", { id, kind: "open" });
  emit("hub:socket", { id, kind: "message", data: '{"jsonrpc":"2.0"}' });
  emit("hub:socket", { id: "another", kind: "message", data: "not for this one" });
  await ws.send('{"jsonrpc":"2.0","id":1}');
  assert.equal(JSON.stringify(heard), JSON.stringify([["open"], ["message", '{"jsonrpc":"2.0"}']]));
  await tick();
  assert.equal(
    socketCalls(invoked),
    JSON.stringify([
      { cmd: "hub_socket_open", args: { id, path: "/api/live/acp" } },
      { cmd: "hub_socket_send", args: { id, text: '{"jsonrpc":"2.0","id":1}' } },
    ]),
  );
});

test("the hub closing a socket tells the page once, with whether a new one may help", () => {
  const { native, emit, invoked } = app();
  const { heard } = socket(native);
  const { id } = invoked.find((i) => i.cmd === "hub_socket_open").args;
  emit("hub:socket", { id, kind: "open" });
  emit("hub:socket", { id, kind: "close", retry: true, code: 1001, reason: "bye" });
  emit("hub:socket", { id, kind: "message", data: "late" });
  assert.equal(JSON.stringify(heard), JSON.stringify([["open"], ["close", { retry: true, code: 1001, reason: "bye" }]]));
});

test("a refused socket says so, and that a new one won't help", () => {
  const { native, emit, invoked } = app();
  const { heard } = socket(native);
  const { id } = invoked.find((i) => i.cmd === "hub_socket_open").args;
  emit("hub:socket", { id, kind: "close", retry: false, status: 401, error: "not signed in" });
  assert.equal(JSON.stringify(heard), JSON.stringify([["close", { retry: false, status: 401, error: "not signed in" }]]));
});

test("close() closes the socket in the app, and the page hears nothing after", async () => {
  const { native, emit, invoked, tick } = app();
  const { ws, heard } = socket(native);
  const { id } = invoked.find((i) => i.cmd === "hub_socket_open").args;
  emit("hub:socket", { id, kind: "open" });
  ws.close();
  ws.close();
  await tick();
  assert.equal(invoked.filter((i) => i.cmd === "hub_socket_close").length, 1);
  assert.equal(JSON.stringify(invoked.at(-1)), JSON.stringify({ cmd: "hub_socket_close", args: { id } }));
  emit("hub:socket", { id, kind: "message", data: "late" });
  emit("hub:socket", { id, kind: "close", retry: true });
  assert.equal(heard.length, 1);
});

test("a socket the app refuses to open is closed for good", async () => {
  const { native, tick } = app({ refuse: ["hub_socket_open"] });
  const { heard } = socket(native, "/api/v1/me");
  await tick();
  assert.equal(JSON.stringify(heard), JSON.stringify([["close", { retry: false, error: "the app refused the socket" }]]));
});

test("the page's <html> says it is in the app on its platform, and in full screen while the window is", () => {
  const { emit, classes } = app();
  assert.deepEqual([...classes], ["spanwire-native", "macos"]);
  emit("window:fullscreen", true);
  assert.ok(classes.has("fullscreen"));
  emit("window:fullscreen", false);
  assert.ok(!classes.has("fullscreen"));
});

test("on a computer the page gets this machine's stations and its platform", async () => {
  const { native, invoked, emit, classes, listeners, tick } = app({ platform: "macos" });
  await tick();
  assert.equal(native.platform, "macos");
  assert.ok(classes.has("spanwire-native") && classes.has("macos"));
  assert.deepEqual(native.stations, {});
  assert.equal(typeof native.request, "function");
  assert.ok(invoked.some((i) => i.cmd === "door_stations"));
  assert.ok("door:stations" in listeners && "door:acp" in listeners);
  emit("door:stations", { one: {} });
  assert.deepEqual(native.stations, { one: {} });
});

test("on the iPhone the page sees only the hub: no stations, no doors, no window", async () => {
  const { native, invoked, classes, listeners, tick } = app({ platform: "ios" });
  await tick();
  assert.equal(native.platform, "ios");
  assert.ok(classes.has("spanwire-native") && classes.has("ios") && !classes.has("macos"));
  // No stations at all, as in a browser: the web UI's localStations() is null, so there is no "This Mac".
  assert.equal("stations" in native, false);
  assert.equal("request" in native, false);
  assert.deepEqual(
    invoked.map((i) => i.cmd),
    ["hub_signed_in"],
  );
  assert.deepEqual(Object.keys(listeners).sort(), ["hub:signed-in", "hub:socket", "hub:stream", "phone:text-size"]);
  assert.equal(native.hub.signedIn, true);
});

test("the bridge is told its platform, once", () => {
  assert.equal(bridge.split("__SPANWIRE_PLATFORM__").length, 2);
});

test("on the iPhone the page is told the person's text size, and each change of it", () => {
  const { emit, style } = app({ platform: "ios", textSize: 23 / 17 });
  assert.equal(style.get("--spanwire-text-size"), "135%");
  emit("phone:text-size", 1);
  assert.equal(style.get("--spanwire-text-size"), "100%");
});

test("on a computer the page is told no text size", () => {
  const { style, listeners } = app({ platform: "macos" });
  assert.equal(style.size, 0);
  assert.equal(listeners["phone:text-size"], undefined);
});

test("notifications through Apple only in an iPhone build with them", async () => {
  assert.equal("push" in app({ platform: "ios" }).native.hub, false);
  assert.equal("push" in app({ platform: "macos", applePush: "on" }).native.hub, false);
  const { native, invoked } = app({ platform: "ios", applePush: "on" });
  await native.hub.push.apple.on("de");
  await native.hub.push.apple.off();
  assert.equal(
    JSON.stringify(invoked.filter((i) => i.cmd.startsWith("push_"))),
    JSON.stringify([{ cmd: "push_opened" }, { cmd: "push_apple_on", args: { lang: "de" } }, { cmd: "push_apple_off" }]),
  );
});

test("the notification that started the app opens its path, and so does each tap later", async () => {
  const { window, visited, emit, tick } = app({
    platform: "ios",
    applePush: "on",
    opened: ["/sessions/studio/abc", "/account"],
  });
  let popped = 0;
  window.addEventListener("popstate", () => popped++);
  await tick();
  assert.deepEqual(visited, ["/sessions/studio/abc"]);
  emit("push:opened", null);
  await tick();
  assert.deepEqual(visited, ["/sessions/studio/abc", "/account"]);
  assert.equal(popped, 2);
  emit("push:opened", null);
  await tick();
  assert.equal(visited.length, 2, "nothing more was tapped");
});

test("the page may open a tapped path with its own router", async () => {
  const { window, visited, tick } = app({ platform: "ios", applePush: "on", opened: ["/account"] });
  const asked = [];
  // Listening before the bridge asks the app: the app answers asynchronously.
  window.addEventListener("spanwire:open", (e) => {
    asked.push(e.detail.path);
    e.preventDefault();
  });
  await tick();
  assert.deepEqual(asked, ["/account"]);
  assert.deepEqual(visited, []);
});

test("a tapped path that is not the page's own is not opened", async () => {
  const { visited, tick } = app({ platform: "ios", applePush: "on", opened: ["//evil.example/x"] });
  await tick();
  assert.deepEqual(visited, []);
});

test("without notifications through Apple nothing asks for a tapped path", async () => {
  const { invoked, listeners, tick } = app({ platform: "ios" });
  await tick();
  assert.equal(
    invoked.some((i) => i.cmd === "push_opened"),
    false,
  );
  assert.equal(listeners["push:opened"], undefined);
});
