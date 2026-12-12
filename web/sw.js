// Service worker: makes the page cross-origin isolated on any static host by
// adding COOP/COEP to every response it serves (SharedArrayBuffer needs it), and
// keeps a copy of everything fetched (app shell, kernel, display, rootfs) so the
// app works offline. Network first: an online start always gets the current files.
const CACHE = "wlinux";

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()));

self.addEventListener("fetch", (e) => {
  const req = e.request;
  if (req.method !== "GET" || new URL(req.url).origin !== self.location.origin) return;
  // A DevTools quirk: such a request cannot be fetched from here.
  if (req.cache === "only-if-cached" && req.mode !== "same-origin") return;
  e.respondWith(respond(e, req));
});

/** The version of a response, if the host gives one. */
const version = (res) => res.headers.get("etag") || res.headers.get("last-modified");

async function respond(e, req) {
  const cache = await caches.open(CACHE);
  let res;
  try {
    // Revalidate (cheap 304s), never take the HTTP cache's word: hosts like GitHub Pages say
    // max-age=600, and a fresh rootfs/index.json beside a stale module fails the kernel's
    // sha256 check. A navigation cannot be re-made with options (and needs its manual redirects).
    res = await fetch(req.mode === "navigate" ? req : new Request(req, { cache: "no-cache" }));
    if (res.status === 200) {
      const copy = res.clone();
      // Rewriting unchanged multi-megabyte modules on every start would only wear the disk.
      const saved = cache.match(req).then((old) => (old && version(old) && version(old) === version(copy) ? copy.body?.cancel() : cache.put(req, copy)));
      try {
        e.waitUntil(saved); // allowed while respondWith is pending; if a browser refuses, the put still runs
      } catch {}
    }
  } catch (err) {
    res = (await cache.match(req, { ignoreSearch: true })) ?? (req.mode === "navigate" ? await cache.match(self.registration.scope) : undefined);
    if (!res) throw err;
  }
  return isolated(res);
}

function isolated(res) {
  if (res.status === 0) return res; // opaque (a redirect for a navigation): the browser follows it
  const headers = new Headers(res.headers);
  headers.set("Cross-Origin-Opener-Policy", "same-origin");
  headers.set("Cross-Origin-Embedder-Policy", "require-corp");
  return new Response(res.body, { status: res.status, statusText: res.statusText, headers });
}
