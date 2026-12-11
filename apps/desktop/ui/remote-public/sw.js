// The phone app's service worker: it keeps the app shell so Henia opens offline (to a
// "computer offline" state) and installs to the home screen. The relay (/v1/) never goes
// through it, and it caches nothing but the app's own files.
const CACHE = "henia-remote-2";
// The text of a notification in the app's language, kept by the app (src/remote/push.ts).
const TEXT_CACHE = "henia-push";

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(CACHE).then((cache) => cache.addAll(["/", "/manifest.webmanifest", "/icon.svg"])));
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE && k !== TEXT_CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

// A push carries nothing: only that the computer has something for its owner. A notification
// is always shown, since browsers end the subscription of a push that shows none.
self.addEventListener("push", (event) => {
  event.waitUntil(
    caches
      .open(TEXT_CACHE)
      .then((cache) => cache.match("/push-text"))
      .then((kept) => (kept ? kept.text() : ""))
      .catch(() => "")
      .then((text) =>
        self.registration.showNotification("Henia", {
          body: text || "An agent needs your attention",
          icon: "/icon-256.png",
          tag: "henia",
          renotify: true,
        }),
      ),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(
    self.clients
      .matchAll({ type: "window", includeUncontrolled: true })
      .then((windows) => (windows.length ? windows[0].focus() : self.clients.openWindow("/"))),
  );
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  if (event.request.method !== "GET" || url.origin !== self.location.origin || url.pathname.startsWith("/v1/")) return;
  if (event.request.mode === "navigate") {
    // The newest app when online, the kept one when not.
    event.respondWith(
      fetch(event.request)
        .then((response) => {
          if (response.ok) caches.open(CACHE).then((cache) => cache.put("/", response.clone()));
          return response;
        })
        .catch(() => caches.match("/")),
    );
    return;
  }
  if (url.pathname.startsWith("/assets/")) {
    // Built files have their hash in the name: once kept, they never change.
    event.respondWith(
      caches.match(event.request).then(
        (hit) =>
          hit ||
          fetch(event.request).then((response) => {
            if (response.ok) caches.open(CACHE).then((cache) => cache.put(event.request, response.clone()));
            return response;
          }),
      ),
    );
  }
});
