// Passes /api on to the Rust server, so the browser only ever talks to one origin. The rest is static.
// These are the same for everyone and asked for every few seconds by every open page: one request to the server
// per Cloudflare location is enough.
const SHARED = new Set(["/api/tokens", "/api/record"]);
const SHARED_SECS = 4;

export async function onRequest({ request, env, waitUntil }) {
  if (!env.BACKEND_URL) return Response.json({ error: "backend is not connected yet" }, { status: 503 });
  if (!["GET", "HEAD", "POST"].includes(request.method)) return new Response(null, { status: 405 });
  const url = new URL(request.url);
  const key = request.method === "GET" && SHARED.has(url.pathname) ? new Request(url.origin + url.pathname) : null;
  const hit = key && (await caches.default.match(key));
  if (hit) return browser(hit);
  let answer;
  try {
    // The body is streamed, which /api/events needs.
    answer = await fetch(new URL(url.pathname + url.search, env.BACKEND_URL), {
      method: request.method,
      headers: { accept: request.headers.get("accept") ?? "*/*" },
    });
  } catch {
    return Response.json({ error: "backend is not reachable" }, { status: 502 });
  }
  if (!key || !answer.ok) return answer;
  const kept = new Response(answer.clone().body, answer);
  kept.headers.set("cache-control", `public, s-maxage=${SHARED_SECS}`);
  waitUntil(caches.default.put(key, kept));
  return browser(answer);
}

/** The browser itself must always ask again. */
function browser(response) {
  const r = new Response(response.body, response);
  r.headers.set("cache-control", "no-cache");
  return r;
}
