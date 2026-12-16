// The acceptance test of Spanwire/spanwire#318: the app, built with the `acceptance` feature, against a hub that answers
// sign-in as the contract tests' hub does (dynamic client registration, PKCE S256, a token for /api/v1) and serves
// stations and sessions over /api/v1 and /api/live. The app's page (acceptance/page) plays the web UI and reports what
// it saw; the test checks that against what the hub saw.
//
//   npm run acceptance:build && node --test acceptance/
import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

const app = fileURLToPath(new URL("../src-tauri/target/debug/spanwire", import.meta.url));
const token = `access-${randomUUID()}`;
const refresh = `refresh-${randomUUID()}`;

const stations = {
  stations: [
    { id: "st-1", name: "studio", boundary: "connected", online: true },
    { id: "st-2", name: "laptop", boundary: "presence", online: true, presence: { needsYou: 2 } },
  ],
};
const sessions = { sessions: [{ id: "se-1", station: "st-1", name: "coordinator", state: "running" }] };

/** The hub: what it was asked, and the page's report once it comes. */
function fakeHub() {
  const seen = [];
  const codes = new Map();
  let reported;
  const report = new Promise((resolve) => (reported = resolve));
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://hub");
    let body = "";
    for await (const chunk of req) body += chunk;
    seen.push({ method: req.method, path: url.pathname, auth: req.headers.authorization ?? null });
    const json = (status, value) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(value));
    };
    const bearer = req.headers.authorization === `Bearer ${token}`;
    if (url.pathname === "/api/auth/oauth2/register") {
      const client = JSON.parse(body);
      assert.equal(client.token_endpoint_auth_method, "none");
      return json(201, { client_id: "client-1", ...client });
    }
    if (url.pathname === "/api/auth/oauth2/authorize") {
      // The person signs in and allows the app at once: back to the app's loopback port with a code.
      const q = url.searchParams;
      const code = randomUUID();
      codes.set(code, q.get("code_challenge"));
      const back = new URL(q.get("redirect_uri"));
      back.searchParams.set("code", code);
      back.searchParams.set("state", q.get("state"));
      res.writeHead(302, { location: back.href });
      return res.end();
    }
    if (url.pathname === "/api/auth/oauth2/token") {
      const form = new URLSearchParams(body);
      const challenge = codes.get(form.get("code"));
      const verified = challenge && createHash("sha256").update(form.get("code_verifier")).digest("base64url") === challenge;
      if (form.get("grant_type") !== "authorization_code" || !verified) return json(400, { error: "invalid_grant" });
      codes.delete(form.get("code"));
      return json(200, { access_token: token, refresh_token: refresh, token_type: "Bearer", expires_in: 3600 });
    }
    if (!bearer) return json(401, { error: "sign in first" });
    if (req.method === "GET" && url.pathname === "/api/v1/stations") return json(200, stations);
    if (req.method === "GET" && url.pathname === "/api/v1/sessions") return json(200, sessions);
    if (req.method === "POST" && url.pathname === "/api/v1/acceptance") {
      reported(JSON.parse(body));
      return json(200, {});
    }
    if (url.pathname === "/api/live/sessions") {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      res.write(": connected\n\n");
      const send = (view) => res.write(`event: sessions\ndata: ${JSON.stringify(view)}\n\n`);
      send({ ...stations, ...sessions });
      const later = setTimeout(() => send({ ...stations, sessions: [] }), 300);
      req.on("close", () => clearTimeout(later));
      return;
    }
    json(404, { error: "not found" });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve({ server, seen, report, base: `http://127.0.0.1:${server.address().port}` })),
  );
}

test("the app signs in, shows the hub's stations and sessions live, and its page never holds a token", async (t) => {
  assert.ok(existsSync(app), `build the acceptance app first (npm run acceptance:build): ${app}`);
  const hub = await fakeHub();
  t.after(() => (hub.server.closeAllConnections(), hub.server.close()));
  const child = spawn(app, [], { env: { ...process.env, SPANWIRE_HUB_URL: hub.base } });
  let out = "";
  child.stdout.on("data", (d) => (out += d));
  child.stderr.on("data", (d) => (out += d));
  t.after(() => child.kill());

  let timer;
  t.after(() => clearTimeout(timer));
  const report = await Promise.race([
    hub.report,
    new Promise((_, reject) => (timer = setTimeout(() => reject(new Error(`no report within 60 s; the app said:\n${out}`)), 60000))),
    new Promise((_, reject) => child.on("exit", (code) => reject(new Error(`the app ended (${code}):\n${out}`)))),
  ]);

  assert.deepEqual(report.errors, []);
  assert.deepEqual(report.signedOut, { signedIn: false, status: 401 });
  assert.deepEqual(report.signIn, { signedIn: true });
  assert.deepEqual(report.stations, { status: 200, body: stations });
  assert.deepEqual(report.sessions, { status: 200, body: sessions });
  assert.deepEqual(report.live.events, [
    { ...stations, ...sessions },
    { ...stations, sessions: [] },
  ]);
  assert.ok(report.live.states.includes("live"), JSON.stringify(report.live.states));
  assert.deepEqual(report.signOut, { signedIn: false, status: 401 });

  // No token anywhere the page could read it, while the hub got it on every call the page made through the app.
  const everything = JSON.stringify(report);
  assert.ok(!everything.includes(token), "the access token reached the page");
  assert.ok(!everything.includes(refresh), "the refresh token reached the page");
  const calls = hub.seen.filter((s) => s.path.startsWith("/api/v1/") || s.path.startsWith("/api/live/"));
  assert.ok(calls.length >= 4, JSON.stringify(hub.seen));
  for (const call of calls) assert.equal(call.auth, `Bearer ${token}`, `${call.method} ${call.path}`);
  assert.ok(!hub.seen.some((s) => s.path === "/api/auth/get-session"), "the page reached a path outside /api/v1");

  // Nothing but the app: no fetch past the CSP, and another origin opens in the browser, not in the web view.
  for (const [url, result] of Object.entries(report.direct)) {
    assert.match(result, /^refused/, url);
  }
  assert.equal(report.navigation.after, report.navigation.before);
  assert.match(out, /ACCEPTANCE opened https:\/\/example\.invalid\/away/);
});
