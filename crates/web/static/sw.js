// Keeps the client on the device, so that it opens at once, and fetches new
// versions in the background. scripts/build-web.sh fills in the files.

// By path: a hash of what is in it, and its size.
const FILES = {};
const CACHE = "beamspeak";
const HOME = new URL("./", location).pathname;

// The 3D client is large, so only those who have used it get it ahead of time.
const isLarge = (path) => /^(beamspeak-spatial|tower)/.test(path);
const key = (path) => `${HOME}${path}?${FILES[path][0]}`;

async function hash(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

// Fails if the file is of another version than this script.
async function keep(cache, path, response) {
  const bytes = await response.arrayBuffer();
  if (!response.ok || (await hash(bytes)) !== FILES[path][0]) throw new Error(`${path} is of another version`);
  const headers = { "content-type": response.headers.get("content-type") ?? "" };
  await cache.put(key(path), new Response(bytes, { headers }));
}

async function tell(message) {
  for (const client of await clients.matchAll({ includeUncontrolled: true })) client.postMessage(message);
}

async function download() {
  const cache = await caches.open(CACHE);
  const known = (await cache.keys()).map((request) => new URL(request.url));
  const has = (path) => known.some((url) => url.pathname + url.search === key(path));
  const had = (path) => known.some((url) => url.pathname === HOME + path);
  const missing = Object.keys(FILES).filter((path) => !has(path) && (!isLarge(path) || had(path)));
  const total = missing.reduce((sum, path) => sum + FILES[path][1], 0);
  let done = 0;
  let told = 0;
  for (const path of missing) {
    const response = await fetch(HOME + path, { cache: "no-cache" });
    const counted = response.body.pipeThrough(new TransformStream({
      transform(chunk, controller) {
        done += chunk.length;
        controller.enqueue(chunk);
        if (Date.now() - told > 100) {
          told = Date.now();
          tell({ progress: done / total });
        }
      },
    }));
    await keep(cache, path, new Response(counted, response));
  }
}

async function forgetOthers() {
  const cache = await caches.open(CACHE);
  const wanted = new Set(Object.keys(FILES).map(key));
  for (const request of await cache.keys()) {
    const { pathname, search } = new URL(request.url);
    if (!wanted.has(pathname + search)) await cache.delete(request);
  }
}

async function answer(event, path) {
  const cache = await caches.open(CACHE);
  const kept = await cache.match(key(path));
  if (kept) return kept;
  const response = await fetch(event.request);
  event.waitUntil(keep(cache, path, response.clone()).catch(() => {}));
  return response;
}

addEventListener("install", (event) => event.waitUntil(download()));
addEventListener("activate", (event) => event.waitUntil(forgetOthers()));
addEventListener("message", ({ data }) => data === "use" && skipWaiting());
addEventListener("fetch", (event) => {
  const { origin, pathname } = new URL(event.request.url);
  if (event.request.method !== "GET" || origin !== location.origin || !pathname.startsWith(HOME)) return;
  const path = pathname.slice(HOME.length) || "index.html";
  // Everything else is the server's business.
  if (Object.hasOwn(FILES, path)) event.respondWith(answer(event, path));
});
