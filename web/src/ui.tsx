import { copyText } from "./clipboard";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Limits, Risk, Token } from "./api";
import { fNum, fShare, has, short } from "./format";
import { type Key, type T, useT } from "./text";

/* ---------- Icons: filled shapes on a 16 grid, or strokes with class "ln" ---------- */
const PATH = {
  flag: "M3 1h1.6v14H3zM5.8 2H14l-2.4 3.7L14 9.4H5.8z",
  spark: "M8 1l1.7 5.3L15 8l-5.3 1.7L8 15l-1.7-5.3L1 8l5.3-1.7z",
  record: "M1.5 14.5h13M3.5 12V8M8 12V2.5M12.5 12V5.5",
  star: "M8 1.6l1.95 4.1 4.45.6-3.25 3.1.8 4.45L8 11.7l-3.95 2.15.8-4.45L1.6 6.3l4.45-.6z",
  search: "M7 12A5 5 0 1 0 7 2a5 5 0 0 0 0 10zM10.8 10.8 14.5 14.5",
  bolt: "M9.5 1 3 9h4l-1 6 6.5-8H8.5z",
  out: "M6 3.5H3v9.5h9.5V10M9 2.5h4.5V7M13.2 2.8 7.5 8.5",
  copy: "M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3",
  filter: "M2 4.5h12M4.5 8h7M7 11.5h2",
  back: "M10 2.5 4.5 8l5.5 5.5",
  close: "M4 4l8 8M12 4l-8 8",
  bars: "M2.5 13.5V9M8 13.5v-11M13.5 13.5V6",
  globe: "M8 14.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM1.5 8h13M8 1.5c4 4 4 9 0 13M8 1.5c-4 4-4 9 0 13",
  x: "M3 2.5l10 11M12.5 2.5l-9 11",
  plane: "M14 2.5 1.5 7.5l4 1.8L14 2.5zM5.5 9.3V14l2.6-3M14 2.5l-2 10.5-3.9-2.4",
  drop: "M8 1.8c2.6 3.2 4.4 5.4 4.4 7.9a4.4 4.4 0 0 1-8.8 0C3.6 7.2 5.4 5 8 1.8z",
  alert: "M8 2 14.5 13.5h-13zM8 6.5v3M8 11.5v.1",
  check: "M3 8.5l3.3 3.3L13 4.8",
  swap: "M5 13V3M2 6l3-3 3 3M11 3v10M8 10l3 3 3-3",
  up: "M8 13.5v-11M3.5 7 8 2.5 12.5 7",
  clock: "M8 14.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM8 4.5V8l2.5 1.5",
} as const;
const FILLED = new Set<string>(["flag", "spark", "bolt"]);
export const Icon = ({ name, className = "" }: { name: keyof typeof PATH; className?: string }) => (
  <svg className={"ic " + (FILLED.has(name) ? "" : "ln ") + className} viewBox="0 0 16 16" aria-hidden="true"><path d={PATH[name]} /></svg>
);
export const Mark = () => (
  <svg className="mark" viewBox="0 0 24 24" aria-hidden="true"><rect className="m-tile" width="24" height="24" rx="6" /><path className="m-x" d="M7 6l10 12M17 6L7 18" /><path className="m-cut" d="M3 12h18" /></svg>
);

/** A plain-words explanation on hover, keyboard focus or tap. Any element can also carry data-tip itself. */
export const Tip = ({ text, children, focusable, className = "" }: { text: string; children: ReactNode; focusable?: boolean; className?: string }) => <span className={"tip " + className} data-tip={text} tabIndex={focusable ? 0 : undefined}>{children}</span>;

/** Draws the one tooltip of the page, for every element with data-tip. */
export function TipLayer() {
  const [tip, setTip] = useState<{ text: string; left: number; top?: number; bottom?: number } | null>(null);
  useEffect(() => {
    let from: Element | null = null;
    const hide = () => { from?.removeAttribute("aria-describedby"); from = null; setTip(null); };
    const show = (target: EventTarget | null) => {
      const el = target instanceof Element ? target.closest("[data-tip]") : null, text = el?.getAttribute("data-tip");
      if (el === from) return;
      hide();
      if (!el || !text) return;
      from = el; el.setAttribute("aria-describedby", "tipbox");
      const r = el.getBoundingClientRect(), left = Math.max(8, Math.min(innerWidth - 278, r.left + r.width / 2 - 135));
      setTip(r.bottom > innerHeight - 170 ? { text, left, bottom: innerHeight - r.top + 8 } : { text, left, top: r.bottom + 8 });
    };
    const over = (e: PointerEvent) => { if (e.pointerType === "mouse") show(e.target); };
    const focus = (e: FocusEvent) => { if ((e.target as Element).matches(":focus-visible")) show(e.target); };
    const click = (e: MouseEvent) => { const el = (e.target as Element).closest("[data-tip][tabindex]"); if (el) show(el); else hide(); };
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") hide(); };
    const list: [string, (e: never) => void][] = [["pointerover", over], ["focusin", focus], ["focusout", hide], ["click", click], ["keydown", key], ["scroll", hide]];
    for (const [n, f] of list) document.addEventListener(n, f as EventListener, n === "scroll");
    return () => { for (const [n, f] of list) document.removeEventListener(n, f as EventListener, n === "scroll"); };
  }, []);
  return tip && createPortal(<span role="tooltip" id="tipbox" className="tipbox" style={{ left: tip.left, top: tip.top, bottom: tip.bottom }}><span>{tip.text}</span></span>, document.body);
}

/** A value whose cell is tinted green or red for a moment when the number behind it goes up or down. Never on the first render. */
export function Tick({ n, v }: { n: number | null | undefined; v: string }) {
  const last = useRef(n), move = useRef({ dir: "", count: 0 });
  if (n !== last.current) {
    if (n != null && last.current != null) move.current = { dir: n > last.current ? " rise" : " fall", count: move.current.count + 1 };
    last.current = n;
  }
  return <span className="val">{v}{move.current.dir && <i key={move.current.count} className={"tint" + move.current.dir} aria-hidden="true" />}</span>;
}

export const calm = matchMedia("(prefers-reduced-motion: reduce)");
/** Closes of the last minutes with trades, coloured by direction. The newest point slides to its new value. */
export function Spark({ points }: { points: number[] }) {
  const line = useRef<SVGPolylineElement>(null), dot = useRef<SVGPathElement>(null), last = points.at(-1), from = useRef(last);
  useEffect(() => {
    if (last == null) return;
    const start = from.current ?? last, body = points.slice(0, -1);
    const draw = (end: number) => {
      from.current = end;
      const all = [...body, end], lo = Math.min(...all), span = Math.max(...all) - lo;
      const y = (p: number) => (span ? 21 - ((p - lo) / span) * 18 : 12).toFixed(1), some = all.length > 1;
      line.current?.setAttribute("points", some ? all.map((p, i) => `${((i / (all.length - 1)) * 100).toFixed(1)},${y(p)}`).join(" ") : "");
      // A zero-length stroke with round ends stays a circle although the drawing is stretched.
      dot.current?.setAttribute("d", some ? `M100 ${y(end)}h.01` : "");
    };
    if (start === last || calm.matches) return draw(last);
    let frame = 0;
    const began = performance.now(), step = (time: number) => {
      const k = Math.max(0, Math.min(1, (time - began) / 600));
      draw(k === 1 ? last : start + (last - start) * (1 - (1 - k) ** 3));
      if (k < 1) frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [points, last]);
  return <div role="cell" className="spark"><svg className={last == null || last === points[0] ? "" : last > points[0]! ? "up" : "down"} viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true"><polyline ref={line} /><path ref={dot} /></svg></div>;
}

/** Placeholder picture drawn from the address: a muted tile, one shape and the first character. */
function Tile({ address, symbol }: { address: string; symbol: string }) {
  const n = parseInt(address.slice(2, 10), 16) || 0, hue = n % 360, shape = (n >> 9) % 4, turn = ((n >> 12) % 4) * 90;
  const first = [...(symbol || address.slice(2))][0]?.toUpperCase();
  return (
    <svg className="ava" viewBox="0 0 28 28" aria-hidden="true">
      <rect width="28" height="28" fill={`hsl(${hue} 42% 29%)`} />
      <g fill={`hsl(${(hue + 35) % 360} 46% 40%)`} transform={`rotate(${turn} 14 14)`}>
        {shape === 0 && <circle cx="22" cy="22" r="15" />}
        {shape === 1 && <path d="M0 28 28 0v28z" />}
        {shape === 2 && <path d="M0 14h28v14H0z" />}
        {shape === 3 && <path d="M0 0h14v14H0zM14 14h14v14H14z" />}
      </g>
      <text x="14" y="19" textAnchor="middle">{first}</text>
    </svg>
  );
}
/** The token's logo, or the placeholder tile when there is none or it does not load. */
export function Avatar({ d }: { d: { address: string; symbol: string; logo?: string | null } }) {
  const [broken, setBroken] = useState<string>();
  if (!d.logo?.startsWith("/api/logo/") || d.logo === broken) return <Tile address={d.address} symbol={d.symbol} />;
  const src = d.logo;
  return <img className="ava" src={src} alt="" width={28} height={28} loading="lazy" decoding="async" onError={() => setBroken(src)} />;
}
/** The whole text, selected, for when the browser refuses to copy. */
function ManualCopy({ text, onDone }: { text: string; onDone: () => void }) {
  const t = useT();
  return (
    <label className="manual-copy">
      <span role="status">{t("copyFail")}</span>
      <input readOnly autoFocus value={text} onFocus={(e) => e.currentTarget.select()} onBlur={onDone} />
    </label>
  );
}
function useCopyFeedback() {
  const [done, setDone] = useState<boolean | null>(null);
  useEffect(() => { if (!done) return; const id = setTimeout(() => setDone(null), 1600); return () => clearTimeout(id); }, [done]);
  return [done, setDone] as const;
}

/** Keep the result local to the wallet screen, even if the clipboard responds after it closes. */
export function CopyPageLink() {
  const t = useT(), [done, setDone] = useCopyFeedback();
  if (done === false) return <ManualCopy text={location.href} onDone={() => setDone(null)} />;
  return (
    <button type="button" className="b-alt" onClick={() => copyText(location.href).then(setDone)}>
      <Icon name={done ? "check" : "copy"} />{t(done ? "copied" : "bCopyPage")}
    </button>
  );
}

/** An address as quiet text; click to copy, with the result shown in place. */
export function CopyAddress({ address, full }: { address: string; full?: boolean }) {
  const t = useT(), [done, setDone] = useCopyFeedback();
  if (done === false) return <ManualCopy text={address} onDone={() => setDone(null)} />;
  return (
    <button type="button" className={"ca" + (full ? " full" : "")} aria-label={t("copy", { a: address })} onClick={() => copyText(address).then(setDone)}>
      <span>{full ? address : short(address)}</span>{done == null ? <Icon name="copy" /> : <b role="status">{t("copied")}</b>}
    </button>
  );
}
const DISCORD = "M20.3 4.4A19.8 19.8 0 0 0 15.4 2.9l-.6 1.2a18.3 18.3 0 0 0-5.5 0L8.6 2.9a19.7 19.7 0 0 0-4.9 1.5C.6 9.1-.3 13.6.1 18.1a19.9 19.9 0 0 0 6 3l1.3-2a13 13 0 0 1-1.9-.9l.4-.3a14.2 14.2 0 0 0 12.1 0l.4.3a12.3 12.3 0 0 1-1.9.9l1.3 2a19.8 19.8 0 0 0 6-3c.5-5.2-.8-9.7-3.5-13.7zM8 15.3c-1.2 0-2.2-1.1-2.2-2.4s1-2.4 2.2-2.4 2.2 1.1 2.2 2.4-1 2.4-2.2 2.4zm8 0c-1.2 0-2.2-1.1-2.2-2.4s1-2.4 2.2-2.4 2.2 1.1 2.2 2.4-1 2.4-2.2 2.4z";
/** Xscan's own channels. Fill in a URL and the icon becomes a link. */
const CHANNELS = [["x", "X", "https://x.com/xscanlayer"], ["plane", "Telegram", ""], ["discord", "Discord", ""]] as const;
export function Channels() {
  const t = useT();
  return (
    <span className="channels">{CHANNELS.map(([icon, name, url]) => {
      const art = icon === "discord" ? <svg className="ic" viewBox="0 0 24 24" aria-hidden="true"><path d={DISCORD} /></svg> : <Icon name={icon} />;
      return (url as string)
        ? <a key={name} href={url} target="_blank" rel="noopener noreferrer" aria-label={name} data-tip={name}>{art}</a>
        : <span key={name} role="img" aria-label={name + ", " + t("soon")} data-tip={name + ": " + t("soon")}>{art}</span>;
    })}</span>
  );
}
/** Links the token's creator entered. */
export function Social({ d }: { d: Token }) {
  const t = useT();
  const links = ([["globe", d.website, "website"], ["x", d.twitter, "xName"], ["plane", d.telegram, "tgName"]] as const).filter(([, url]) => url && /^https?:\/\//i.test(url));
  return links.length > 0 && <span className="social">{links.map(([icon, url, name]) => <a key={icon} href={url!} target="_blank" rel="noopener noreferrer nofollow" aria-label={t(name)} data-tip={t(name) + ". " + t("unvetted")}><Icon name={icon} /></a>)}</span>;
}
export function Star({ on, symbol, onClick, label }: { on: boolean; symbol: string; onClick: () => void; label?: string }) {
  const t = useT();
  return <button type="button" className={"star" + (on ? " on" : "")} aria-pressed={on} aria-label={t(on ? "unstar" : "star", { s: symbol })} onClick={(e) => { e.stopPropagation(); onClick(); }}><Icon name="star" />{label}</button>;
}
const DEX: Record<string, string> = { "Uniswap V2": "v2", "Uniswap V3": "v3", "Uniswap V4": "v4", PotatoSwap: "po" };
/** "Uniswap V3" becomes "Uni V3" in the narrow badge. */
export const Dex = ({ name }: { name: string | null }) => (name ? <span className={"dex " + (DEX[name] ?? "")} data-tip={name}>{name.replace("Uniswap", "Uni").replace("PotatoSwap", "Potato")}</span> : null);

/** Four digits do not fit beside the bar; the exact count is in the title. */
const fCount = (n: number) => (n < 1000 ? String(n) : n < 9950 ? (n / 1000).toFixed(1) + "K" : Math.round(n / 1000) + "K");

/** Bar length for a wallet count. Square root, one scale for both sides, full at 300. */
const reach = (n: number) => Math.min(1, Math.sqrt(n / 300)) * 100 + "%";

/** Distinct buyer wallets grow to the left, seller wallets to the right. A side is hollow until it reaches the flag limit (the notch). */
export function Balance({ d, limits, big }: { d: Token; limits: Limits | undefined; big?: boolean }) {
  const t = useT(), { buyers, sellers } = d, partial = d.wallets_complete === false, size = big ? " big" : "";
  // Wallets of pools under $1,000 are not looked up, so an empty unfinished count there is missing data, not a zero.
  if (buyers == null || sellers == null || (partial && !buyers && !sellers && isDead(d))) return <div className={"bal nodata" + size}>{t("noData")}</div>;
  if (partial && !buyers && !sellers) return <div className={"bal nodata" + size}>{t("counting")}</div>;
  const side = (n: number, min: number | undefined, name: string) => (
    <div className={"half " + name + (min != null && n >= min ? " met" : "")}>
      {n > 0 && <i className="fill" style={{ width: reach(n) }} />}
      {min != null && <i className="notch" style={name === "l" ? { right: reach(min) } : { left: reach(min) }} />}
    </div>
  );
  const plus = partial ? "+" : "";
  return (
    <div className={"bal" + size + (partial ? " part" : "")} data-tip={(partial ? t("atLeast") : "") + t("balLabel", { b: buyers, s: sellers })}>
      <span className="b">{fCount(buyers) + plus}</span>
      <div className="track" aria-hidden="true">{side(buyers, limits?.min_buyers, "l")}{side(sellers, limits?.min_sellers, "rt")}</div>
      <span className="s">{fCount(sellers) + plus}</span>
    </div>
  );
}

/* ---------- Risk ---------- */
const CHECKS = ["honeypot", "cannot_buy", "cannot_sell_all", "buy_tax_pct", "sell_tax_pct", "mintable", "verified", "top10_pct", "dev_pct", "dev_rug_count"] as const;
const about = (r: Partial<Risk>) => (r.top10_approx ? "~" : "");
/** Words for a token that cannot really be traded. */
export const liqWord = (d: Token): Key => ((d.liquidity_usd ?? 0) < 0.5 ? "noLiq" : "lowLiq");
export const priceWord = (d: Token): Key => (d.swaps === 0 ? "initialPrice" : d.swaps ? "lastPrice" : "price");
export const isDead = (d: Token) => has(d.liquidity_usd) && d.liquidity_usd < 1000;

/** One set of limits for the row, the list and the filter. */
const TAX = 5, DEV = 5;
/** An estimated top 10 share is often too high, so it warns later than an exact one. */
const top10Limit = (r: Partial<Risk>) => (r.top10_approx ? 50 : 30);
export const riskLevel = (d: Token) => riskShort(d, (k) => k)[0];

/** The one thing to say about risk in a row: class, text, number of further warnings. */
function riskShort(d: Token, t: T): [string, string, number] {
  const r: Partial<Risk> = d.risk ?? {}, tax = Math.max(r.buy_tax_pct ?? 0, r.sell_tax_pct ?? 0), warn: string[] = [];
  if (r.honeypot) return ["hard", t("honeypot"), 0];
  if (r.cannot_sell_all) return ["hard", t("cantSell"), 0];
  if (r.cannot_buy) return ["hard", t("cantBuy"), 0];
  if (d.flag && isDead(d)) return ["hard", t("drained"), 0];
  if (tax > TAX) warn.push(t("tax", { n: fShare(tax) }));
  if (r.dev_rug_count) warn.push(t("rugs", { n: r.dev_rug_count }));
  if (has(r.dev_pct) && r.dev_pct > DEV) warn.push(t("dev", { n: fShare(r.dev_pct) }));
  if (has(r.top10_pct) && r.top10_pct > top10Limit(r)) warn.push(t("top", { n: about(r) + fShare(r.top10_pct) }));
  if (r.mintable) warn.push(t("mint"));
  if (r.verified === false) warn.push(t("unver"));
  if (r.rwa) warn.push(t("stock"));
  if (warn[0]) return ["warn", warn[0], warn.length - 1];
  const known = CHECKS.filter((k) => r[k] != null).length;
  if (!known) return ["nd", t("noData"), 0];
  // "No warnings" only when every check has an answer.
  return known === CHECKS.length ? ["none", t("noWarn"), 0] : ["part", t("checked", { n: known, m: CHECKS.length }), 0];
}
export function RiskCell({ d }: { d: Token }) {
  const t = useT(), [level, text, more] = riskShort(d, t);
  return <div role="cell" data-l={t("risk")} className={"risk " + level}><span>{text}</span>{more > 0 && <em>+{more}</em>}</div>;
}

export interface Check { id: string; level: "ok" | "warn" | "hard" | "na"; label: string; value: string; /** The same thing said as good news. */ good: string }
export function riskChecks(d: Token, t: T): Check[] {
  const r: Partial<Risk> = d.risk ?? {}, out: Check[] = [];
  const yes = (id: string, label: Key, v: boolean | null | undefined, bad: boolean, level: "warn" | "hard", good: Key) =>
    out.push({ id, level: v == null ? "na" : v === bad ? level : "ok", label: t(label), value: v == null ? t("noData") : t(v ? "yes" : "no"), good: t(good) });
  const num = (id: string, label: Key, v: number | null | undefined, limit: number, none: Key, f: (n: number) => string) =>
    out.push({ id, level: v == null ? "na" : v > limit ? "warn" : "ok", label: t(label), value: v == null ? t(none) : f(v), good: v == null ? "" : t(label) + " " + f(v) });
  const not = (v: boolean | null | undefined) => (v == null ? null : !v);
  if (isDead(d)) out.push({ id: "pool", level: "hard", label: t("kPool"), value: t("under1k"), good: "" });
  yes("honey", "kHoney", r.honeypot, true, "hard", "gHoney");
  yes("buy", "kBuy", not(r.cannot_buy), false, "hard", "kBuy");
  yes("sell", "kSell", not(r.cannot_sell_all), false, "hard", "kSell");
  num("bt", "kBt", r.buy_tax_pct, TAX, "noData", fShare);
  num("st", "kSt", r.sell_tax_pct, TAX, "noData", fShare);
  yes("mint", "kMint", r.mintable, true, "warn", "gMint");
  yes("ver", "kVer", r.verified, false, "warn", "kVer");
  num("top", "kTop", r.top10_pct, top10Limit(r), "na", (n) => about(r) + fShare(n));
  num("dev", "kDev", r.dev_pct, DEV, "na", fShare);
  num("rug", "kRug", r.dev_rug_count, 0, "na", fNum);
  if (r.rwa) out.push({ id: "rwa", level: "warn", label: t("kStock"), value: t("yes"), good: "" });
  return out;
}
