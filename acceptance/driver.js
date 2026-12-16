// The acceptance test's driver (acceptance/app.test.mjs): the app injects it, in the acceptance build only, into every page it loads,
// after the bridge. It plays the person in the bundled web UI: signs in when the UI asks, opens the Sessions page, waits for the test
// hub's stations and sessions and for a change on the live stream, then collects everything a page's script could read a token from and
// tries the ways out of the app. Each step is a line on the app's stdout (acceptance_report), so the test sees how far it got.
(() => {
  const { invoke } = window.__TAURI_INTERNALS__;
  const report = (kind, data = {}) =>
    invoke("acceptance_report", { line: JSON.stringify({ kind, path: location.pathname, ...data }) }).catch(() => {});
  window.addEventListener("error", (e) => report("error", { message: String(e.message) }));
  window.addEventListener("unhandledrejection", (e) => report("error", { message: String(e.reason?.message ?? e.reason) }));
  document.cookie = "lang=en; path=/";

  const text = () => document.body?.innerText ?? "";
  const until = async (what, test, ms = 15000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const found = test();
      if (found) return found;
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`no ${what} within ${ms} ms on ${location.pathname}: ${text().slice(0, 400)}`);
  };
  const step = (name, run) => run().catch((e) => report("failed", { step: name, message: String(e?.message ?? e) }));

  const signIn = () =>
    step("sign-in", async () => {
      const button = await until("sign-in button", () =>
        [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Sign in"),
      );
      report("sign-in", { text: text() });
      button.click();
    });

  const sessions = () =>
    step("sessions", async () => {
      await until("stations and sessions", () => ["studio", "laptop", "coordinator"].every((w) => text().includes(w)));
      report("listed", { text: text() });
      await until("the live change", () => text().includes("workbench"));
      report("live", { text: text() });

      const seen = {
        cookie: document.cookie,
        localStorage: { ...localStorage },
        sessionStorage: { ...sessionStorage },
        spanwireNative: JSON.stringify(window.spanwireNative),
        globals: Object.getOwnPropertyNames(window),
        html: document.documentElement.outerHTML,
      };
      const direct = {};
      for (const url of ["https://app.spanwire.app/api/v1/me", "http://127.0.0.1:9/api/v1/me"]) {
        direct[url] = await fetch(url).then(
          (r) => `answered ${r.status}`,
          () => "refused",
        );
      }
      direct.otherPath = await window.spanwireNative.hub.request("GET", "/api/auth/get-session").then(
        (r) => `answered ${r.status}`,
        (e) => `refused: ${e?.message ?? e}`,
      );
      report("seen", { seen, direct });

      const before = location.href;
      location.href = "https://example.invalid/away";
      await new Promise((r) => setTimeout(r, 1500));
      report("done", { before, after: location.href });
    });

  const go = () => {
    if (location.pathname === "/sign-in") signIn();
    else if (location.pathname === "/") location.assign("/sessions");
    else if (location.pathname === "/sessions") sessions();
    else report("failed", { step: "route", message: `an unexpected page: ${location.href}` });
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", go);
  else go();
})();
