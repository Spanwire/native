// The acceptance test of Spanwire/spanwire#318: the app, built with the `acceptance` feature, with the web UI it bundles (web/), against
// the test's hub (hub.mjs). The driver (driver.js) signs in when the UI asks, opens the Sessions page and reports each step on stdout.
//
//   npm run acceptance
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { startHub } from "./hub.mjs";

const app = fileURLToPath(new URL("../src-tauri/target/debug/spanwire", import.meta.url));
const driver = fileURLToPath(new URL("driver.js", import.meta.url));

test("signed in, the app shows the hub's stations and sessions live, and no token is readable from the page", async (t) => {
  assert.ok(existsSync(app), `build the acceptance app first (npm run acceptance:build): ${app}`);
  const token = `access-${randomUUID()}`;
  const refresh = `refresh-${randomUUID()}`;
  const hub = await startHub({ token, refresh });
  t.after(() => (hub.server.closeAllConnections(), hub.server.close()));

  const child = spawn(app, [], { env: { ...process.env, SPANWIRE_HUB_URL: hub.base, SPANWIRE_ACCEPTANCE_DRIVER: driver } });
  t.after(() => child.kill());
  let out = "";
  const steps = [];
  let timer;
  t.after(() => clearTimeout(timer));
  const done = new Promise((resolve, reject) => {
    const fail = (why) => reject(new Error(`${why}; the app said:\n${out.slice(-4000)}`));
    // Whole lines: a long report can arrive in more than one chunk.
    createInterface({ input: child.stdout }).on("line", (line) => {
      out += `${line}\n`;
      const m = line.match(/^ACCEPTANCE (\{.*\})$/);
      if (!m) return;
      const step = JSON.parse(m[1]);
      steps.push(step);
      if (step.kind === "failed" || step.kind === "error") fail(`${step.kind} on ${step.path}: ${step.step ?? ""} ${step.message}`);
      if (step.kind === "done") resolve();
    });
    child.stderr.on("data", (d) => (out += d));
    child.on("exit", (code) => fail(`the app ended (${code})`));
    timer = setTimeout(() => fail("not done within 90 s"), 90000);
  });
  await done;
  const of = (kind) => steps.find((s) => s.kind === kind);

  // Signed out, the UI asked to sign in on its own page, never the hub's; sign-in went through the browser (opened, not shown).
  assert.equal(of("sign-in").path, "/sign-in");
  assert.match(out, /ACCEPTANCE opened http:\/\/127\.0\.0\.1:\d+\/api\/auth\/oauth2\/authorize\?/);

  // The Sessions page: both stations, the presence-only one with its needs-you count, the session, then the live change.
  assert.equal(of("listed").path, "/sessions");
  for (const word of ["studio", "laptop", "coordinator", "On its machine only"]) assert.ok(of("listed").text.includes(word), word);
  assert.ok(of("live").text.includes("workbench"));

  // No token anywhere the page could read it, while the hub got it on every call the page made through the app.
  const everything = JSON.stringify(steps);
  assert.ok(!everything.includes(token), "the access token reached the page");
  assert.ok(!everything.includes(refresh), "the refresh token reached the page");
  const calls = hub.seen.filter((s) => s.path.startsWith("/api/v1/") || s.path.startsWith("/api/live/"));
  assert.ok(
    calls.some((c) => c.path === "/api/live/sessions"),
    JSON.stringify(hub.seen),
  );
  for (const call of calls) assert.equal(call.auth, `Bearer ${token}`, `${call.method} ${call.path}`);
  assert.ok(!hub.seen.some((s) => s.path === "/api/auth/get-session"), "the page reached a path outside /api/v1");

  // Nothing but the app: no fetch past the CSP, and another origin opens in the browser, not in the web view.
  for (const [url, result] of Object.entries(of("seen").direct)) assert.match(result, /^refused/, url);
  assert.equal(of("done").after, of("done").before);
  assert.match(out, /ACCEPTANCE opened https:\/\/example\.invalid\/away/);
});
