import { type ReactNode, useState } from "react";
import { type Candle, type Limits, now, type Token, type Trade, useClock } from "./api";
import { dayClock, fAge, fLong, fNum, fPct, fShare, fUsd, fX, has, type Num, trend, usdPrice } from "./format";
import { type Key, useT } from "./text";
import { Balance, CopyAddress, Icon, isDead, liqWord, priceWord, riskChecks, Social, Tick, Tip } from "./ui";

type Rule = Record<string, string | number> | undefined;
const PERIODS = [["ch5", 300], ["ch1", 3600], ["ch6", 21600], ["ch24", 86400]] as const;
type Move = "ch5" | "ch1" | "ch6" | "ch24";
const changeOf = (d: Token, k: Move): Num => (k === "ch5" ? d.change_5m : k === "ch1" ? d.change_1h : k === "ch6" ? d.change_6h : d.change_24h);
const moveClass = (v: Num) => (v && Math.abs(v) >= 0.05 ? trend(v) : "flat");
const Arrow = ({ v }: { v: Num }) => (moveClass(v) === "flat" ? null : <i className={"arr " + (v! > 0 ? "" : "dn")} aria-hidden="true" />);

/** What the loaded trades and candles really say about the last `span` seconds. Anything they cannot cover stays undefined. */
function periodFacts(d: Token, span: number, trades: Trade[] | undefined, candles: Candle[] | undefined, tf: number) {
  const from = now() - span, oldest = trades?.at(-1);
  // The list holds the last 50 trades: it covers the period only when it reaches back far enough, or holds every trade there is.
  if (trades && (oldest ? oldest.at < from || (d.swaps != null && d.swaps <= trades.length) : d.swaps === 0)) {
    const own = trades.filter((x) => x.at >= from), buys = own.filter((x) => x.is_buy).length;
    return { count: own.length, buys, volume: own.reduce((s, x) => s + x.usd, 0), about: false };
  }
  // Candles start on their own grid, so the edge of the period is approximate. Coarse candles would be too far off.
  return candles?.length && tf * 5 <= span ? { volume: candles.filter((c) => c.time >= from - tf / 2).reduce((s, c) => s + c.volume, 0), about: true } : null;
}

function Area({ points, up }: { points: number[]; up: boolean }) {
  const lo = Math.min(...points), span = Math.max(...points) - lo || 1;
  const line = points.map((p, i) => `${((i / (points.length - 1)) * 100).toFixed(2)} ${(36 - ((p - lo) / span) * 32).toFixed(2)}`).join("L");
  return <svg className={"area " + (up ? "up" : "down")} viewBox="0 0 100 40" preserveAspectRatio="none" aria-hidden="true"><path className="fill" d={`M${line}L100 40L0 40Z`} /><path className="edge" d={"M" + line} /></svg>;
}

export function Hero({ d, trades, candles, tf }: { d: Token; trades: Trade[] | undefined; candles: Candle[] | undefined; tf: number }) {
  const t = useT(), quiet = isDead(d) || !!d.archived || d.price_usd == null, life = d.first_liq_at ? now() - d.first_liq_at : Infinity;
  const [chosen, setChosen] = useState<Move>();
  const key = chosen ?? (d.change_1h != null ? "ch1" : "ch5"), span = PERIODS.find(([k]) => k === key)![1], move = changeOf(d, key);
  const inside = candles?.filter((c) => c.time >= now() - span).map((c) => c.close) ?? [];
  const points = inside.length > 7 ? inside : d.spark, facts = quiet ? null : periodFacts(d, span, trades, candles, tf);
  return (
    <section className={"hero" + (quiet ? " still" : "")}>
      <div className="pair">
        <div><small>{t(quiet ? priceWord(d) : "price")}</small><strong><Tick n={d.price_usd} v={usdPrice(d.price_usd)} /></strong></div>
        <div className="cap-mc"><small>{t("mc")}</small><strong><Tick n={d.mcap_usd} v={fUsd(d.mcap_usd)} /></strong></div>
        {!quiet && has(move) && <span className={"move " + moveClass(move)}><Arrow v={move} />{fPct(move)}</span>}
      </div>
      {points.length > 1 && <Area points={points} up={has(move) && moveClass(move) !== "flat" ? move > 0 : points.at(-1)! >= points[0]!} />}
      {!quiet && <>
        {life < PERIODS[0]![1] ? <p className="fresh">{t("sinceLaunch", { t: fLong(life, t) })}</p> : <div className="per" role="group" aria-label={t("period")}>
          {PERIODS.map(([k, long]) => { const v = changeOf(d, k); return <button type="button" key={k} className={moveClass(v)} aria-pressed={k === key} data-tip={life < long ? t("sinceLaunch", { t: fLong(life, t) }) : undefined} onClick={() => setChosen(k)}><small>{t(k)}</small><b><Arrow v={v} />{fPct(v)}</b></button>; })}
        </div>}
        {facts && (
          <p className="facts">
            {facts.count === 0 ? t("noneIn", { p: t(key) }) : <>
              {facts.count != null && <><span>{t("nTrades", { n: fNum(facts.count) })}</span><i className="mini" aria-hidden="true"><u style={{ width: (facts.buys / facts.count) * 100 + "%" }} /></i><span><b className="up">{fNum(facts.buys)}</b> / <b className="down">{fNum(facts.count - facts.buys)}</b></span></>}
              <span className="v">{t("vol")} <b>{(facts.about ? "~" : "") + fUsd(facts.volume)}</b></span>
            </>}
          </p>
        )}
      </>}
    </section>
  );
}

/** Where the price went since the flag, on one log scale. */
export function Since({ d, rule }: { d: Token; rule: Rule }) {
  const t = useT(), f = d.flag!, final = f.x_24h != null, value = final ? f.x_24h : f.now_x;
  const ago = useClock(() => t("flaggedT", { t: fAge(now() - f.at, t) })), due = useClock(() => t("dueL", { t: fAge(f.at + 86400 - now(), t) }));
  const lo = Math.log(Math.max(0.02, Math.min(0.6, (value ?? 1) * 0.85))), hi = Math.log(Math.max(1.8, (f.peak_x ?? 1) * 1.12));
  const at = (x: number) => Math.max(0, Math.min(100, ((Math.log(Math.max(x, 0.001)) - lo) / (hi - lo)) * 100));
  const bar = (a: number, b: number) => ({ left: Math.min(at(a), at(b)) + "%", width: Math.abs(at(a) - at(b)) + "%" });
  return (
    <section className="since-b">
      <header><h2><Icon name="flag" className="flag" /><Tip text={t("tFlagged", rule)} focusable>{ago}</Tip></h2><span>{t("atMc", { m: fUsd(f.mcap_usd) })}</span></header>
      <div className="res-n">
        <div><small><i className={"k dot " + trend(value, 1)} />{t(final ? "after24" : "now")}</small><strong className={trend(value, 1)}>{fX(value)}</strong></div>
        <div><small><i className="k ring" />{t("peakH")}</small><strong>{fX(f.peak_x)}</strong></div>
      </div>
      <div className="trk" role="img" aria-label={t("pathLabel", { p: fX(f.peak_x), e: fX(value) })}>
        {has(f.peak_x) && f.peak_x > 1 && <i className="reach" style={bar(1, f.peak_x)} />}
        {has(value) && <i className={"run " + trend(value, 1)} style={bar(1, value)} />}
        <i className="one" style={{ left: at(1) + "%" }}><span>1x</span></i>
        {has(f.peak_x) && <i className="ring" style={{ left: at(f.peak_x) + "%" }} />}
        {has(value) && <i className={"dot " + trend(value, 1)} style={{ left: at(value) + "%" }} />}
      </div>
      <p className="end">{final ? t("finalL") : due}</p>
    </section>
  );
}

const DEPTH: [number, Key][] = [[5, "thin"], [20, "fair"], [Infinity, "deep"]];
/** partial: older trades are still arriving, so the sums are at least this much. */
export function Market({ d, partial }: { d: Token; partial: boolean }) {
  const t = useT(), dead = isDead(d), age = useClock(() => (d.first_liq_at ? fAge(now() - d.first_liq_at, t) : "–"));
  const sells = has(d.buys) && has(d.swaps) ? Math.max(0, d.swaps - d.buys) : null;
  const share = !dead && has(d.liquidity_usd) && has(d.mcap_usd) && d.mcap_usd > 0 ? (d.liquidity_usd / d.mcap_usd) * 100 : null;
  const cell = (icon: "drop" | "bars" | "swap" | "clock", hue: string, label: ReactNode, value: ReactNode, sub?: ReactNode) => <div className={hue}><span className="sq"><Icon name={icon} /></span><div><small>{label}</small><b>{value}</b>{sub && <em>{sub}</em>}</div></div>;
  return (
    <section className="mkt">
      <div className="cells">
        {cell("drop", "h-liq", <Tip text={t("tLiq")} focusable>{t("liq")}</Tip>, dead ? t(liqWord(d)) : fUsd(d.liquidity_usd), dead && fUsd(d.liquidity_usd))}
        {cell("bars", "h-vol", t("vol24"), fUsd(d.volume_usd) + (partial ? "+" : ""))}
        {cell("swap", "h-tr", t("trades24"), fNum(d.swaps) + (partial ? "+" : ""), sells != null && <><span className="up">{fNum(d.buys)}</span> / <span className="down">{fNum(sells)}</span></>)}
        {cell("clock", "h-age", t("age"), age)}
      </div>
      {share != null && (
        <div className="depth"><Tip text={t("tDepth")} focusable>{t("depth", { p: share < 0.1 ? "<0.1%" : fShare(share) })}</Tip><i aria-hidden="true"><u style={{ width: Math.min(100, share * 2.5) + "%" }} /></i><b>{t(DEPTH.find(([max]) => share < max)![1])}</b></div>
      )}
    </section>
  );
}

export function Wallets({ d, limits, rule }: { d: Token; limits: Limits | undefined; rule: Rule }) {
  const t = useT(), some = !!(d.buyers || d.sellers);
  return (
    <section className="wal">
      <h2>{t("wallets")}</h2>
      {some && <div className="who"><Tip text={t("tBuyers", rule)} focusable>{t("buyers")}</Tip><Tip text={t("tSellers", rule)} focusable>{t("sellers")}</Tip></div>}
      {d.imported && !some ? <p className="na-w">{t("walNot")}</p> : <Balance d={d} limits={limits} big />}
      {some && <p className="cap">{t(d.wallets_complete === false ? "partial" : "notch")}</p>}
    </section>
  );
}

/** Summary first, then what is wrong, then what is fine. Missing answers are counted, never hidden without a trace. */
export function RiskBlock({ d, rule }: { d: Token; rule: Rule }) {
  const t = useT(), all = riskChecks(d, t), of = (...levels: string[]) => all.filter((c) => levels.includes(c.level));
  const bad = [...of("hard"), ...of("warn")], ok = of("ok"), none = of("na");
  const parts = [ok.length && t("nPass", { n: ok.length }), bad.length && t(bad.length === 1 ? "oneWarn" : "nWarn", { n: bad.length }), none.length && t("nNone", { n: none.length })].filter(Boolean);
  return (
    <section className="rsk">
      <h2><Tip text={t("tRisk", rule)} focusable>{t("risk")}</Tip></h2>
      <p className="sumr">{ok.length + bad.length ? parts.join(t("comma")) : t("noChecks")}</p>
      <div className="segs" aria-hidden="true">{[...ok, ...of("warn"), ...of("hard"), ...none].map((c) => <i key={c.id} className={c.level} />)}</div>
      {bad.length > 0 && <ul className="bad">{bad.map((c) => <li key={c.id} className={c.level}><Icon name="alert" /><span>{c.label}</span><b>{c.value}</b></li>)}</ul>}
      {ok.length > 0 && <ul className="good">{ok.map((c) => <li key={c.id}><Icon name="check" />{c.good}</li>)}</ul>}
      {none.length > 0 && <details><summary>{t("showNone", { n: none.length })}</summary><ul>{none.map((c) => <li key={c.id}><span>{c.label}</span><span>{c.value}</span></li>)}</ul></details>}
      <p className="cap">{t("riskNote")}</p>
    </section>
  );
}

export function Contract({ d }: { d: Token }) {
  const t = useT();
  return <div className="d-con"><span>{t("contract")}</span><Social d={d} /><CopyAddress address={d.address} full /></div>;
}
export const Archived = ({ d }: { d: Token }) => { const t = useT(); return d.archived ? <p className="arch"><Icon name="clock" />{d.stats_at ? t("archivedAt", { t: dayClock(d.stats_at) }) : t("archived")}</p> : null; };
