// The bridge's live streams (bridge.js), against a fake of Tauri's IPC: `node --test src-tauri/src`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const bridge = readFileSync(new URL("./bridge.js", import.meta.url), "utf8");

/** The bridge in a window of its own, with the commands it invoked and a way to send it the app's events. */
function app({ refuse = [] } = {}) {
  const invoked = [];
  const listeners = {};
  const callbacks = [];
  const timers = [];
  const window = new EventTarget();
  const context = {
    window,
    navigator: { userAgent: "Macintosh" },
    document: { documentElement: { classList: { add() {} } } },
    crypto,
    EventTarget,
    Event,
    MessageEvent,
    CustomEvent,
    setTimeout: (f) => timers.push(f),
  };
  window.__TAURI_INTERNALS__ = {
    transformCallback: (f) => callbacks.push(f) - 1,
    invoke: async (cmd, args) => {
      if (cmd === "plugin:event|listen") listeners[args.event] = callbacks[args.handler];
      else invoked.push({ cmd, args });
      if (refuse.includes(cmd)) throw new Error(`the app refused ${cmd}`);
      return cmd === "door_stations" ? {} : cmd === "hub_signed_in" ? true : undefined;
    },
  };
  vm.runInNewContext(bridge, context);
  const emit = (event, payload) => listeners[event]({ payload });
  const opened = () => invoked.filter((i) => i.cmd === "hub_stream_open").map((i) => i.args);
  const tick = () => new Promise((r) => setImmediate(r));
  return { native: window.spanwireNative, invoked, emit, opened, timers, tick };
}

test("a stream dispatches what the app relays, as an EventSource would", () => {
  const { native, emit, opened } = app();
  const es = native.hub.stream("/api/live/session?station=s&session=x");
  const [{ id, path, lastEventId }] = opened();
  assert.equal(path, "/api/live/session?station=s&session=x");
  assert.equal(lastEventId, null);
  assert.equal(es.readyState, 0);

  const got = [];
  es.onopen = () => got.push("open");
  es.addEventListener("acp", (e) => got.push(`acp ${e.data} ${e.lastEventId}`));
  es.onmessage = (e) => got.push(`message ${e.data}`);
  emit("hub:stream", { id, kind: "open" });
  emit("hub:stream", { id, kind: "event", event: "acp", data: "{}", lastEventId: "7" });
  emit("hub:stream", { id, kind: "event", event: "message", data: "plain", lastEventId: "7" });
  emit("hub:stream", { id: "another", kind: "event", event: "acp", data: "not mine", lastEventId: "" });
  assert.equal(es.readyState, 1);
  assert.deepEqual(got, ["open", "acp {} 7", "message plain"]);
});

test("a lost stream connects again with the last event's id", () => {
  const { native, emit, opened, timers } = app();
  const es = native.hub.stream("/api/live/session?station=s&session=x");
  const { id } = opened()[0];
  let errors = 0;
  es.onerror = () => errors++;
  emit("hub:stream", { id, kind: "open" });
  emit("hub:stream", { id, kind: "event", event: "acp", data: "{}", lastEventId: "7" });
  emit("hub:stream", { id, kind: "end", retry: true, error: "the hub ended the stream" });
  assert.equal(es.readyState, 0);
  assert.equal(errors, 1);

  timers.shift()();
  const again = opened()[1];
  assert.notEqual(again.id, id);
  assert.equal(again.lastEventId, "7");
  // A late event of the old connection finds nothing.
  emit("hub:stream", { id, kind: "event", event: "acp", data: "late", lastEventId: "8" });
  emit("hub:stream", { id: again.id, kind: "open" });
  assert.equal(es.readyState, 1);
});

test("a refused stream closes for good", () => {
  const { native, emit, opened, timers } = app();
  const es = native.hub.stream("/api/live/missing");
  const { id } = opened()[0];
  let errors = 0;
  es.addEventListener("error", () => errors++);
  emit("hub:stream", { id, kind: "end", retry: false, status: 404, error: "no such session" });
  assert.equal(es.readyState, 2);
  assert.equal(errors, 1);
  assert.equal(timers.length, 0);
});

test("closing a stream stops it in the app", async () => {
  const { native, emit, opened, invoked, tick } = app();
  const es = native.hub.stream("/api/live/sessions");
  const { id } = opened()[0];
  emit("hub:stream", { id, kind: "open" });
  let got = 0;
  es.addEventListener("sessions", () => got++);
  es.close();
  await tick();
  assert.equal(es.readyState, 2);
  // From the bridge's own realm, so compared as JSON.
  assert.equal(JSON.stringify(invoked.at(-1)), JSON.stringify({ cmd: "hub_stream_close", args: { id } }));
  emit("hub:stream", { id, kind: "event", event: "sessions", data: "{}", lastEventId: "" });
  assert.equal(got, 0);
});

test("a stream the app refuses to open closes for good", async () => {
  const { native, tick, timers } = app({ refuse: ["hub_stream_open"] });
  const es = native.hub.stream("/api/v1/me");
  let errors = 0;
  es.onerror = () => errors++;
  await tick();
  assert.equal(es.readyState, 2);
  assert.equal(errors, 1);
  assert.equal(timers.length, 0);
});
