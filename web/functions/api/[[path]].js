// Passes /api on to the Rust server, so the browser only ever talks to one origin. The rest is static.
export async function onRequest({ request, env }) {
  if (!env.BACKEND_URL) return Response.json({ error: "backend is not connected yet" }, { status: 503 });
  if (!["GET", "HEAD", "POST"].includes(request.method)) return new Response(null, { status: 405 });
  const url = new URL(request.url);
  try {
    // The body is streamed, which /api/events needs.
    return await fetch(new URL(url.pathname + url.search, env.BACKEND_URL), {
      method: request.method,
      headers: { accept: request.headers.get("accept") ?? "*/*" },
    });
  } catch {
    return Response.json({ error: "backend is not reachable" }, { status: 502 });
  }
}
