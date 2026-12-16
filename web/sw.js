// Spanwire's service worker (#285, ADR 0064): shows a push as a notification and opens its page on a tap. It caches nothing: Spanwire
// stays an online app. A push's payload is JSON from backend/domain/push.ts: { title, body, url, tag }.

/** The payload of a push event, or a plain notification when it isn't JSON. */
function messageOf(event) {
  try {
    return event.data ? event.data.json() : {};
  } catch {
    return { body: event.data ? event.data.text() : "" };
  }
}

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", event => event.waitUntil(self.clients.claim()));

self.addEventListener("push", event => {
  const m = messageOf(event);
  event.waitUntil(
    self.registration.showNotification(m.title || "Spanwire", {
      body: m.body || "",
      tag: m.tag || undefined,
      renotify: Boolean(m.tag),
      icon: "/apple-icon.png",
      badge: "/apple-icon.png",
      data: { url: m.url || "/" },
    }),
  );
});

/** The page a push names, on this origin only; anything else opens Spanwire's start page. */
function pageOf(url) {
  try {
    const u = new URL(url, self.location.origin);
    return u.origin === self.location.origin ? u.href : `${self.location.origin}/`;
  } catch {
    return `${self.location.origin}/`;
  }
}

/** Focuses a window already on `url`, or navigates one of Spanwire's windows there, or opens a new one. */
async function openPage(url) {
  const target = pageOf(url);
  const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  const same = windows.find(w => w.url === target);
  if (same) {
    return same.focus();
  }
  const any = windows.find(w => new URL(w.url).origin === self.location.origin);
  if (any) {
    await any.focus();
    return any.navigate(target);
  }
  return self.clients.openWindow(target);
}

self.addEventListener("notificationclick", event => {
  event.notification.close();
  event.waitUntil(openPage((event.notification.data && event.notification.data.url) || "/"));
});
