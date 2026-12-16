// Plays the web UI in the app against the test's hub: signs in, reads the stations and sessions over /api/v1 and
// /api/live, signs out, and collects everything the page can see, so the test can say no token is among it. Signed in
// again, it reports by POST /api/v1/acceptance through the app, the one way out the page has.
const { hub } = window.spanwireNative;
const report = { errors: [], seen: [] };
const see = (what, value) => report.seen.push({ what, value: JSON.stringify(value) ?? String(value) });
const step = async (name, run) => {
  try {
    report[name] = await run();
  } catch (e) {
    report.errors.push(`${name}: ${e?.message ?? e}`);
  }
};
const within = (ms, what) => new Promise((_, reject) => setTimeout(() => reject(new Error(`no ${what} within ${ms} ms`)), ms));

await step("signedOut", async () => {
  const res = await hub.request("GET", "/api/v1/stations");
  see("request signed out", res);
  return { signedIn: hub.signedIn, status: res.status };
});

await step("signIn", async () => {
  await hub.signIn();
  return { signedIn: hub.signedIn };
});

await step("stations", async () => {
  const res = await hub.request("GET", "/api/v1/stations");
  see("stations", res);
  return res;
});

await step("sessions", async () => {
  const res = await hub.request("GET", "/api/v1/sessions");
  see("sessions", res);
  return res;
});

// Live: the first two `sessions` events, so a change after the first arrives too.
await step("live", () => {
  const events = [];
  const states = [];
  let stop;
  const done = new Promise((resolve) => {
    stop = hub.stream(
      "/api/live/sessions",
      ["sessions"],
      (event, data) => {
        see(`live ${event}`, data);
        events.push(data);
        if (events.length === 2) resolve();
      },
      (state) => states.push(state),
    );
  });
  return Promise.race([done, within(10000, "two live events")]).then(
    () => (stop(), { events, states }),
    (e) => {
      stop();
      throw e;
    },
  );
});

// The page can't reach anything but the app: no fetch past the CSP, to the hub or elsewhere, no other hub path.
await step("direct", async () => {
  const tries = {};
  for (const url of ["https://app.spanwire.app/api/v1/stations", "http://127.0.0.1:9/api/v1/stations"]) {
    tries[url] = await fetch(url).then(
      (r) => `answered ${r.status}`,
      () => "refused",
    );
  }
  tries.otherPath = await hub.request("GET", "/api/auth/get-session").then(
    (r) => `answered ${r.status}`,
    (e) => `refused: ${e?.message ?? e}`,
  );
  return tries;
});

// The web view refuses other origins: navigating away leaves this page where it is.
await step("navigation", async () => {
  const before = location.href;
  location.href = "https://example.invalid/away";
  await new Promise((r) => setTimeout(r, 1500));
  return { before, after: location.href };
});

// Everything a page's script could read the token from.
see("cookie", document.cookie);
see("localStorage", { ...localStorage });
see("sessionStorage", { ...sessionStorage });
see("spanwireNative", window.spanwireNative);
see("hub", { signedIn: hub.signedIn, keys: Object.getOwnPropertyNames(hub) });
see("globals", Object.getOwnPropertyNames(window));
see("html", document.documentElement.outerHTML);

await step("signOut", async () => {
  await hub.signOut();
  const res = await hub.request("GET", "/api/v1/stations");
  return { signedIn: hub.signedIn, status: res.status };
});

// Signed in again, the report goes out through the app like any call.
await hub.signIn();
await hub.request("POST", "/api/v1/acceptance", report);
