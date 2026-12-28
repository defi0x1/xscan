import { useEffect, useRef, useState, useSyncExternalStore } from "react";

/* The contract is the API section of SPEC.md. null always means "no data". */
type N = number | null;
type B = boolean | null;
export interface Risk {
  honeypot: B; cannot_buy: B; cannot_sell_all: B; mintable: B; verified: B;
  buy_tax_pct: N; sell_tax_pct: N; top10_pct: N; dev_pct: N; dev_rug_count: N; rwa: B;
  /** true: top10_pct is an estimate. */
  top10_approx?: B;
}
/** now_x is null once x_24h is set: the 24 h result is then the answer. */
export interface Flag { at: number; price_usd: number; mcap_usd: N; peak_x: N; now_x: N; x_24h: N }
export interface Token {
  /** spark: closes of up to 30 minutes that had trades, oldest first. */
  address: string; symbol: string; name: string; dex: string | null; first_liq_at: N; status: string;
  price_usd: N; mcap_usd: N; liquidity_usd: N; volume_usd: N; swaps: N; /** Buy trades; sells = swaps - buys. */ buys?: N; buyers: N; sellers: N; wallets_complete: B;
  /** Time of the numbers. */ stats_at?: N; /** Loaded because someone opened its address: not one of the new-token finds. Has no wallet counts. */ imported?: boolean | null;
  /** Xscan no longer follows this token. */ archived?: boolean | null;
  /** Active paid boosts, and when they run out. */ boosts?: N; boost_ends_at?: N;
  /** Place in the Trending bar, null when not in it. This and the two numbers behind it only come with the feed. */ trending_rank?: N; volume_1h?: N; wallets_1h?: N;
  /** Same-origin PNG path. */ logo?: string | null;
  /** Set by the token's creator, unchecked. */ website?: string | null; twitter?: string | null; telegram?: string | null;
  change_5m: N; change_1h: N; change_6h?: N; /** Every change falls back to the change since the first trade when the token is younger. */ change_24h?: N; quote_symbol?: string | null; spark: number[]; risk: Risk | null; flag: Flag | null;
}
export interface Trade { at: number; is_buy: boolean; usd: number; price_usd: number; wallet: string | null; tx: string }
export interface TokenDetail extends Token { pools: { id: string; dex: string; quote_symbol: string | null }[]; trades: Trade[] }
export interface Candle { time: number; open: number; high: number; low: number; close: number; volume: number }
export interface Limits { min_liq: number; min_buyers: number; min_sellers: number; max_age_h: number }
export interface Feed { now: N; block: N; lag_secs: N; okb_usd: N; limits: Limits; tokens: Token[] }
export interface RecordItem { logo?: string | null; address: string; symbol: string; name: string; at: number; mcap_usd: N; peak_x: N; now_x: N; x_24h: N }
export interface TrackRecord { total: number; final_count: number; reached_2x: N; median_peak_x: N; median_24h_x: N; lost_90: N; items: RecordItem[] }

export interface ImportStatus { state: "queued" | "importing" | "ready" | "not_found" | "unsupported" | "busy"; progress: N }
export interface Api {
  /** Starts loading the history of a token Xscan does not follow, or reads how far that is. */
  import(address: string, start: boolean, signal: AbortSignal): Promise<ImportStatus>;
  get(path: string, signal: AbortSignal): Promise<unknown>;
  /** Calls onTick after each server tick and onDown when the stream breaks or recovers. Returns a stop function. */
  listen(onTick: (d: { lag_secs: N }) => void, onDown: (down: boolean) => void): () => void;
}
export class NotFound extends Error {}

const server: Api = {
  async get(path, signal) {
    const r = await fetch("/api" + path, { signal });
    if (r.status === 404) throw new NotFound();
    if (!r.ok) throw new Error("HTTP " + r.status);
    return r.json();
  },
  async import(address, start, signal) {
    const r = await fetch("/api/import/" + address, { method: start ? "POST" : "GET", signal }), body = await r.json().catch(() => null);
    // The state counts, whatever HTTP status it came with.
    if (typeof body?.state === "string") return body;
    throw r.status === 404 ? new NotFound() : new Error("HTTP " + r.status);
  },
  listen(onTick, onDown) {
    let source: EventSource, retry = 0;
    const open = () => {
      source = new EventSource("/api/events");
      source.onopen = () => onDown(false);
      source.addEventListener("tick", (e) => { onDown(false); onTick(JSON.parse(e.data)); });
      source.onerror = () => {
        onDown(true);
        // The browser reconnects by itself, except after an HTTP error.
        if (source.readyState === EventSource.CLOSED) retry = window.setTimeout(open, 5000);
      };
    };
    open();
    return () => { clearTimeout(retry); source.close(); };
  },
};

export const MOCK = new URLSearchParams(location.search).get("mock") === "1";
let loaded: Promise<Api> | undefined;
const api = () => (loaded ??= MOCK ? import("./mock").then((m) => m.mock) : Promise.resolve(server));
/** Every request ends within 12 s, or earlier when `stop` aborts. */
export const get = <R,>(path: string, stop?: AbortSignal) => limited((a, signal) => a.get(path, signal) as Promise<R>, stop);
async function limited<R>(run: (a: Api, signal: AbortSignal) => Promise<R>, stop?: AbortSignal): Promise<R> {
  const c = new AbortController(), end = () => c.abort(), timer = setTimeout(end, 12000);
  stop?.addEventListener("abort", end);
  if (stop?.aborted) end();
  try { return await run(await api(), c.signal); } finally { clearTimeout(timer); stop?.removeEventListener("abort", end); }
}

export interface Polled<R> { value?: R; /** performance.now() when the request for `value` started. */ at: number; error?: "missing" | "error" }
/** Loads `path`, and again whenever `version` changes. One request at a time, so an old reply can never replace a newer one; a new path aborts the old request. */
export function usePolled<R>(path: string | null, version: unknown): Polled<R> {
  const [got, setGot] = useState<Polled<R> & { path: string | null }>({ path, at: 0 });
  const run = useRef<{ stop: AbortController; busy: boolean }>(null);
  useEffect(() => { const r = { stop: new AbortController(), busy: false }; run.current = r; return () => r.stop.abort(); }, [path]);
  useEffect(() => {
    const r = run.current!, at = performance.now();
    if (path == null || r.busy) return;
    r.busy = true;
    get<R>(path, r.stop.signal).then(
      (value) => { if (!r.stop.signal.aborted) setGot({ path, value, at }); },
      (e) => { if (!r.stop.signal.aborted) setGot((g) => ({ ...(g.path === path ? g : { path, at: 0 }), error: e instanceof NotFound ? "missing" : "error" })); },
    ).finally(() => { r.busy = false; });
  }, [path, version]);
  return got.path === path ? got : { at: 0 };
}

/* ---------- Clock ---------- */
let skew = 0; // server time minus local time
export const now = () => Date.now() / 1000 + skew;
const onSecond = (f: () => void) => { const id = setInterval(f, 1000); return () => clearInterval(id); };
/** Text made from the current time. Re-renders only when the text itself changes. */
export const useClock = (text: () => string) => useSyncExternalStore(onSecond, text);

/** Keep the object of an unchanged row, so that memoised rows skip the render. */
function keep<I extends { address: string }>(old: I[] | undefined, next: I[]): I[] {
  const before = new Map(old?.map((d) => [d.address, d]));
  return next.map((d) => { const o = before.get(d.address); return o && JSON.stringify(o) === JSON.stringify(d) ? o : d; });
}

/** beat counts the ticks that really arrived. */
export interface Live { lag: number | null; at: number; down: boolean; beat: number }
export interface Data { feed?: Feed; /** performance.now() when the request for `feed` started. */ feedAt: number; /** Tokens already flagged when the page opened. */ seen?: Set<string>; error: boolean; live: Live; version: number }

/** The track record, loaded by itself every 10 s while it is shown: its errors and delays never touch the feed. */
export function useRecord(on: boolean): { record?: TrackRecord; failed: boolean } {
  const [turn, setTurn] = useState(0);
  useEffect(() => { if (!on) return; const id = setInterval(() => { if (!document.hidden) setTurn((n) => n + 1); }, 10000); return () => clearInterval(id); }, [on]);
  const got = usePolled<TrackRecord>(on ? "/record" : null, turn), last = useRef<{ raw: TrackRecord; shown: TrackRecord }>(null);
  if (got.value && got.value !== last.current?.raw) last.current = { raw: got.value, shown: { ...got.value, items: keep(last.current?.shown.items, got.value.items) } };
  return { record: last.current?.shown, failed: !!got.error };
}

/** Loads the feed after ticks: at most once per 5 s, never in a hidden tab. */
export function useData(): Data {
  const [data, setData] = useState<Data>({ feedAt: 0, error: false, live: { lag: null, at: 0, down: false, beat: 0 }, version: 0 });
  const refresh = useRef(() => {});
  useEffect(() => {
    let stopped = false, busy = false, last = -Infinity, timer = 0, stop = () => {};
    const load = async () => {
      timer = 0;
      if (document.hidden || busy) return;
      busy = true; last = performance.now();
      const feedAt = last;
      try {
        const feed = await get<Feed>("/tokens");
        if (stopped) return;
        if (feed.now) skew = feed.now - Date.now() / 1000;
        setData((d) => ({
          error: false, feedAt, version: d.version + 1, live: { ...d.live, lag: feed.lag_secs, at: performance.now() },
          seen: d.seen ?? new Set(feed.tokens.filter((x) => x.flag).map((x) => x.address)),
          feed: { ...feed, tokens: keep(d.feed?.tokens, feed.tokens) },
        }));
      } catch {
        if (!stopped) setData((d) => ({ ...d, error: true }));
      } finally {
        busy = false;
      }
    };
    refresh.current = () => { if (!timer && !stopped) timer = window.setTimeout(load, Math.max(0, last + 5000 - performance.now())); };
    load();
    api().then((a) => {
      if (stopped) return;
      stop = a.listen(
        (tick) => { setData((d) => ({ ...d, live: { lag: tick.lag_secs, at: performance.now(), down: false, beat: d.live.beat + 1 } })); refresh.current(); },
        (down) => setData((d) => (d.live.down === down ? d : { ...d, live: { ...d.live, down } })),
      );
    });
    // Keeps the numbers coming, and recovers from an error, when no event arrives.
    const poll = setInterval(() => { if (performance.now() - last > 9000) refresh.current(); }, 5000);
    const visible = () => { if (!document.hidden) refresh.current(); };
    document.addEventListener("visibilitychange", visible);
    return () => { stopped = true; stop(); clearTimeout(timer); clearInterval(poll); document.removeEventListener("visibilitychange", visible); };
  }, []);
  return data;
}

export interface Watched { rows: Token[]; /** Starred tokens without data, and why. */ failed: [string, "missing" | "error"][]; pending: boolean; retry: () => void }
/** The starred tokens. Tokens older than 24 h are no longer in the feed: they are loaded in small batches, once a minute. */
export function useWatched(addresses: string[], feed: Feed | undefined): Watched {
  const [extra, setExtra] = useState<Record<string, Token | "missing" | "error">>({});
  const [again, setAgain] = useState(0);
  const known = new Map(feed?.tokens.map((d) => [d.address, d]));
  const missing = feed ? addresses.filter((a) => !known.has(a)).join() : "";
  useEffect(() => {
    if (!missing) return;
    let on = true, busy = false;
    const load = async () => {
      if (document.hidden || busy) return;
      busy = true;
      const list = missing.split(",");
      for (let i = 0; on && i < list.length; i += 6) {
        const got = await Promise.all(list.slice(i, i + 6).map((a) => get<Token>("/tokens/" + a).then((d) => [a, d] as const, (e) => [a, e instanceof NotFound ? "missing" : "error"] as const)));
        // A failed refresh keeps the values that were already there.
        if (on) setExtra((old) => ({ ...old, ...Object.fromEntries(got.filter(([a, d]) => d !== "error" || typeof old[a] !== "object")) }));
      }
      busy = false;
    };
    load();
    const id = setInterval(load, 60000);
    return () => { on = false; clearInterval(id); };
  }, [missing, again]);
  const rows: Token[] = [], failed: Watched["failed"] = [];
  let pending = !feed;
  for (const a of addresses) {
    const d = known.get(a) ?? extra[a];
    if (!d) pending = true; else if (typeof d === "string") failed.push([a, d]); else rows.push(d);
  }
  return { rows, failed, pending, retry: () => setAgain((n) => n + 1) };
}

export interface Import { /** "none": this server cannot import. "error": it does not answer. */ state?: ImportStatus["state"] | "none" | "error"; progress: number | null; /** Goes up while history arrives, to load the token again. */ step: number; retry: () => void }
/** Asks for the history of `address` once `needed`, then follows it every second until it is done. */
export function useImport(address: string, needed: boolean): Import {
  const [got, setGot] = useState<Pick<Import, "state" | "progress" | "step">>({ progress: null, step: 0 });
  const [again, setAgain] = useState(0), started = useRef(false);
  // The token stops being unknown while its history is still arriving, so this stays on once it began.
  if (needed) started.current = true;
  const on = started.current;
  useEffect(() => {
    if (!on) return;
    const stop = new AbortController();
    let timer = 0, start = true, misses = 0, polls = 0;
    const poll = async () => {
      if (document.hidden) { timer = window.setTimeout(poll, 1000); return; }
      let next: Import["state"], progress: number | null = null;
      try {
        ({ state: next, progress } = await limited((a, signal) => a.import(address, start, signal), stop.signal));
        start = false; misses = 0; polls++;
      } catch (e) {
        next = e instanceof NotFound ? "none" : ++misses < 5 ? undefined : "error";
      }
      if (stop.signal.aborted) return;
      setGot((g) => ({ state: next ?? g.state, progress: progress == null ? g.progress : Math.max(g.progress ?? 0, Math.min(1, progress)), step: next === "ready" || (next === "importing" && polls % 2 === 0) ? g.step + 1 : g.step }));
      if (next === undefined || next === "queued" || next === "importing") timer = window.setTimeout(poll, 1000);
    };
    poll();
    return () => { stop.abort(); clearTimeout(timer); };
  }, [address, on, again]);
  return { ...got, retry: () => { setGot((g) => ({ ...g, state: undefined, progress: null })); setAgain((n) => n + 1); } };
}
