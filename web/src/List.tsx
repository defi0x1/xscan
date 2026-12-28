import { memo, type MouseEvent, type ReactNode } from "react";
import { Bolt, useGold } from "./Boost";
import { type Limits, now, type RecordItem, type Token, useClock } from "./api";
import { dayClock, fAge, fLong, fNum, fPct, fUsd, fX, has, type Num, short, trend, usdPrice } from "./format";
import { plainClick, QUERY } from "./route";
import { type Key, useT } from "./text";
import { Avatar, Balance, Dex, Icon, isDead, liqWord, priceWord, RiskCell, Spark, Star, Tick, Tip } from "./ui";

/* ---------- Columns ---------- */
/** key (also the header text), cell class, sort value */
export type Col<I> = [Key, string, ((d: I) => Num)?];
const TOKEN: Col<Token> = ["token", "c-token"], RISK: Col<Token> = ["risk", "risk"], SPARK: Col<Token> = ["trend", "spark"];
const PRICE: Col<Token>[] = [["price", "price", (d) => d.price_usd]];
const AGE: Col<Token>[] = [["age", "age", (d) => d.first_liq_at]];
const MOVES: Col<Token>[] = [["ch5", "ch5", (d) => d.change_5m], ["ch1", "ch1", (d) => d.change_1h], ["ch6", "ch6", (d) => d.change_6h], ["ch24", "ch24", (d) => d.change_24h]];
const SIZE: Col<Token>[] = [["mc", "mc", (d) => d.mcap_usd], ["liq", "liq", (d) => d.liquidity_usd], ["vol", "vol", (d) => d.volume_usd]];
const WALLETS: Col<Token>[] = [["buyers", "c-bal", (d) => d.buyers], ["sellers", "c-bal", (d) => d.sellers]];
export const NEW: Col<Token>[] = [TOKEN, ...PRICE, ...AGE, ...MOVES, SPARK, ...SIZE, ["txns", "txns", (d) => d.swaps], ...WALLETS, RISK];
export const REAL: Col<Token>[] = [TOKEN, ...PRICE, ["flaggedAgo", "since", (d) => d.flag?.at], ...AGE, ...MOVES, SPARK, ...SIZE, ...WALLETS, RISK, ["nowPeak", "res", (d) => d.flag?.x_24h ?? d.flag?.now_x]];
export const RECORD: Col<RecordItem>[] = [
  ["token", "c-token"], ["flagAt", "at", (d) => d.at], ["mcAt", "mcf", (d) => d.mcap_usd], ["peakH", "pk", (d) => d.peak_x], ["now", "now", (d) => d.now_x], ["x24", "x24", (d) => d.x_24h], ["path", "path"],
];
export type Sort = [Key, 1 | -1];

export const matches = (d: { address: string; symbol: string; name: string }, q: string) =>
  d.symbol.toLowerCase().includes(q) || d.name.toLowerCase().includes(q) || (q.length > 3 && d.address.includes(q));
/** Sorted copy. Missing values always go last. */
export function arrange<I>(items: I[], cols: Col<I>[], [key, dir]: Sort): I[] {
  const value = cols.find((c) => c[0] === key)?.[2] ?? (() => null);
  return [...items].sort((a, b) => { const x = value(a), y = value(b); return x == null ? (y == null ? 0 : 1) : y == null ? -1 : (x - y) * dir; });
}

const TIPS: Partial<Record<Key, Key>> = { buyers: "tBuyers", sellers: "tSellers", liq: "tLiq", risk: "tRisk", nowPeak: "tSince", flaggedAgo: "tFlagged" };
export function Head<I>({ cols, sort, onSort, limits }: { cols: Col<I>[]; sort: Sort; onSort: (k: Key) => void; limits: Record<string, string | number> | undefined }) {
  const t = useT();
  // A newer time is a smaller age, so the arrow of an age column points the other way.
  const direction = (k: Key) => (sort[0] !== k ? undefined : (k === "age" || k === "flaggedAgo" ? -sort[1] : sort[1]) > 0 ? "ascending" : "descending");
  const cell = ([k, name, value]: Col<I>, inner = false) => {
    const label = value ? <button type="button" onClick={() => onSort(k)}>{t(k)}</button> : <span>{t(k)}</span>, tip = TIPS[k];
    return <div key={k} role="columnheader" className={inner ? "in" : name} aria-sort={direction(k)}>{tip ? <Tip text={t(tip, limits)} focusable={!value} className="dot">{label}</Tip> : label}</div>;
  };
  const at = cols.findIndex((c) => c[0] === "buyers");
  return (
    <div role="rowgroup" className="hg"><div role="row" className="hr">
      <div className="idx" role="columnheader">#</div>
      {cols.map((c, i) => (at >= 0 && i === at ? <div key="bal" className="c-bal">{cell(c, true)}{cell(cols[i + 1]!, true)}</div> : at >= 0 && i === at + 1 ? null : cell(c)))}
    </div></div>
  );
}

/* ---------- Rows ---------- */
export interface RowProps { n: number; starred: boolean; onOpen: (a: string) => void; onStar: (a: string) => void }
export function Row({ d, className = "", n, starred, onOpen, onStar, children }: { d: { address: string; symbol: string }; className?: string; children: ReactNode } & RowProps) {
  const click = (e: MouseEvent) => { if (plainClick(e) && !String(getSelection())) { e.preventDefault(); onOpen(d.address); } };
  return (
    <div role="row" className={"r " + className} onClick={click}>
      <div role="cell" className="idx"><span>{n}</span><Star on={starred} symbol={d.symbol || short(d.address)} onClick={() => onStar(d.address)} /></div>
      {children}
    </div>
  );
}
export function TokenCell({ d, quote, dex, flagged, fresh, archived, asked }: { d: { address: string; symbol: string; name: string; logo?: string | null; boosts?: number | null }; quote?: string | null; dex?: string | null; flagged?: boolean; fresh?: boolean; archived?: string; asked?: boolean }) {
  const t = useT(), gold = useGold(d.boosts);
  return (
    <div role="cell" className="c-token">
      <Avatar d={d} />
      {flagged && <Icon name="flag" className="flag" />}
      <a className={gold} href={"/t/" + d.address + QUERY} data-tip={d.name !== d.symbol ? d.name : undefined}>{d.symbol || short(d.address)}</a>
      <Bolt n={d.boosts} />
      {quote && <span className="quote">/{quote}</span>}
      {d.name !== d.symbol && <span className="name">{d.name}</span>}
      {asked && <span className="old" data-tip={t("askedP")}>{t("askedS")}</span>}
      {archived && <span className="old" data-tip={archived}>{t("archivedW")}</span>}
      {fresh && <span className="fresh">{t("fresh")}</span>}
      <Dex name={dex ?? null} />
    </div>
  );
}
const Move = ({ v, name, label, dead, hide, tip }: { v: Num; name: string; label: string; dead: boolean; hide: boolean; tip: string | undefined }) => <div role="cell" className={name + " " + (!dead && v && Math.abs(v) >= 0.05 ? trend(v) : "flat")} data-l={label} data-tip={tip}>{fPct(hide ? null : v)}</div>;

export const FeedRow = memo(function FeedRow({ d, view, limits, fresh, ...row }: { d: Token; view: "real" | "new"; limits: Limits | undefined; /** Flagged since the page was opened. */ fresh: boolean } & RowProps) {
  const t = useT(), f = d.flag, real = view === "real";
  const age = useClock(() => (d.first_liq_at ? fAge(now() - d.first_liq_at, t) : "–"));
  // Bright while new, grey later.
  const fresher = useClock(() => { const h = d.first_liq_at ? (now() - d.first_liq_at) / 3600 : 99; return h < 1 ? "a1" : h < 3 ? "a2" : h < 6 ? "a3" : "a4"; });
  const since = useClock(() => (f ? fAge(now() - f.at, t) : "–"));
  const result = f?.x_24h ?? f?.now_x, dead = isDead(d), still = dead || !!d.archived;
  const life = d.first_liq_at ? now() - d.first_liq_at : Infinity;
  const move = (span: number) => ({ dead: still, hide: !!d.archived, tip: !still && life < span ? t("sinceLaunch", { t: fLong(life, t) }) : undefined });
  return (
    <Row d={d} className={(f ? "flagged" : "") + (still ? " thin" : "")} {...row}>
      <TokenCell d={d} quote={d.quote_symbol} dex={d.dex} flagged={!!f} fresh={fresh} asked={!!d.imported} archived={d.archived ? (d.stats_at ? t("archivedAt", { t: dayClock(d.stats_at) }) : t("archived")) : undefined} />
      <div role="cell" className="price"><Tick n={d.price_usd} v={usdPrice(d.price_usd)} />{still && has(d.price_usd) && d.swaps != null && <small>{t(priceWord(d))}</small>}</div>
      {real && <div role="cell" className="since">{since}</div>}
      <div role="cell" className={"age " + fresher}>{age}</div>
      <Move v={d.change_5m} name="ch5" label={t("ch5")} {...move(300)} />
      <Move v={d.change_1h} name="ch1" label={t("ch1")} {...move(3600)} />
      <Move v={d.change_6h} name="ch6" label={t("ch6")} {...move(21600)} />
      <Move v={d.change_24h} name="ch24" label={t("ch24")} {...move(86400)} />
      <Spark points={d.spark} />
      <div role="cell" className="mc" data-l={t("mc")}><Tick n={d.mcap_usd} v={fUsd(d.mcap_usd)} /></div>
      {dead ? <div role="cell" className="liq" data-tip={t("poolHolds", { v: fUsd(d.liquidity_usd) })}>{t(liqWord(d))}</div> : <div role="cell" className="liq" data-l={t("liqS")}>{fUsd(d.liquidity_usd)}</div>}
      <div role="cell" className="vol" data-l={t("vol")}>{fUsd(d.volume_usd)}</div>
      {!real && <div role="cell" className="txns" data-tip={has(d.buys) && has(d.swaps) ? t("buysSells", { b: fNum(d.buys), s: fNum(Math.max(0, d.swaps - d.buys)) }) : undefined}>{fNum(d.swaps)}</div>}
      <div role="cell" className="c-bal"><Balance d={d} limits={limits} /></div>
      <RiskCell d={d} />
      {real && <div role="cell" className="res">{f && <><span className="lb">{t(f.x_24h == null ? "now" : "after24")}</span><b className={trend(result, 1)}>{fX(result)}</b><i>/</i><span className="lb">{t("peakH")}</span><small>{fX(f.peak_x)}</small></>}</div>}
    </Row>
  );
});

export function Skeleton() {
  return <div className="skel" aria-hidden="true">{Array.from({ length: 14 }, (_, i) => <div key={i}><i /><i /><i /><i /><i /></div>)}</div>;
}
export const Empty = ({ title, children }: { title: string; children?: ReactNode }) => <div className="empty"><h2>{title}</h2>{children}</div>;
