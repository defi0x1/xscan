import { lazy, type ReactNode, Suspense, useContext, useEffect, useRef, useState } from "react";
import { type Candle, type Limits, now, type Token, type TokenDetail, useClock, useImport, usePolled } from "./api";
import { BoostContext, BoostDialog, BoostPanel, Bolt, useGold } from "./Boost";
import { PATHS, plainClick, QUERY } from "./route";
import { clock, dayClock, fAge, fNum, fUsd, type Num, short, usdPrice } from "./format";
import { type Key, LangContext, useT } from "./text";
import { Archived, Contract, Hero, Market, RiskBlock, Since, Wallets } from "./Info";
import { Avatar, CopyAddress, Dex, Icon, isDead, liqWord, Star, Tip } from "./ui";

const Chart = lazy(() => import("./Chart"));
const FRAMES = [[60, "1m", "1分"], [300, "5m", "5分"], [900, "15m", "15分"], [3600, "1h", "1时"], [14400, "4h", "4时"]] as const;
/** Visible period in seconds; 0 is everything since launch. */
const RANGES = [[3600, "1H"], [21600, "6H"], [86400, "24H"], [0, null]] as const;
/** Candle size for a period of this length. */
const frameFor = (span: number) => (span <= 7200 ? 60 : span <= 28800 ? 300 : span <= 100000 ? 900 : 3600);
const LINKS = [["GMGN", "https://gmgn.ai/xlayer/token/"], ["OKX", "https://web3.okx.com/token/x-layer/"], [null, "https://web3.okx.com/explorer/xlayer/token/"]] as const;

/** For a token Xscan has nothing to show for: say so, and point to where it may be found. */
function Elsewhere({ title, text, address, onRetry }: { title: string; text: string; address: string; onRetry?: () => void }) {
  const t = useT();
  return <div className="empty"><h2>{title}</h2><p>{text}</p>{onRetry && <button type="button" className="btn" onClick={onRetry}>{t("retry")}</button>}<CopyAddress address={address} full /><div className="else">{LINKS.map(([name, url]) => <a key={url} href={url + address} target="_blank" rel="noopener noreferrer">{name ?? t("explorer")}</a>)}</div></div>;
}

/** What a token that is not flagged still needs. */
function Progress({ d, limits }: { d: Token; limits: Limits }) {
  const t = useT(), age = useClock(() => (d.first_liq_at ? fAge(now() - d.first_liq_at, t) : t("noData")));
  const young = d.first_liq_at != null && now() - d.first_liq_at <= limits.max_age_h * 3600;
  const counting = d.wallets_complete === false && !isDead(d);
  const row = (k: Key, v: Num, min: number, f: (n: number) => string, open: boolean) => {
    const none = v == null || (d.wallets_complete === false && !v && k !== "liq"), met = !none && v >= min;
    return <li key={k} className={met ? "ok" : ""}><span>{t(k)}</span><i><u style={{ width: none ? 0 : Math.min(1, v / min) * 100 + "%" }} /></i><b>{none ? t(open ? "count" : "noData") : f(v) + (open ? "+" : "")}</b><em>{t("ofMin", { v: f(min) })}</em></li>;
  };
  return (
    <ul className="prog">
      {row("liq", d.liquidity_usd, limits.min_liq, (n) => fUsd(n).replace(/\.0+(?=[KM]$)/, ""), false)}
      {row("buyers", d.buyers, limits.min_buyers, fNum, counting)}
      {row("sellers", d.sellers, limits.min_sellers, fNum, counting)}
      <li className={young ? "ok" : ""}><span>{t("limAge")}</span><i /><b>{age}</b><em>{t("underMax", { v: t("h", { n: limits.max_age_h }) })}</em></li>
    </ul>
  );
}

const percent = (p: number | null) => (p == null ? "" : Math.floor(p * 100) + "%");
/** The detail page while the history of an unknown token arrives: same places, nothing invented. */
function Importing({ queued, progress, top }: { queued: boolean; progress: number | null; top: ReactNode }) {
  const t = useT();
  return (
    <div className="d-body loading">
      <div className="d-left">
        {top}
        <div className="d-chartbox"><div className="d-chart"><div className="why">
          <h2 role="status">{t(queued ? "impQueued" : "impH")}</h2>
          <p>{t("impP")}</p>
          <div className={"pbar" + (progress == null ? " wait" : "")} role="progressbar" aria-label={t("impH")} aria-valuemin={0} aria-valuemax={100} aria-valuenow={progress == null ? undefined : Math.floor(progress * 100)}><i style={progress == null ? undefined : { width: progress * 100 + "%" }} /></div>
          <b>{percent(progress)}</b>
        </div></div></div>
        <section className="d-trades" aria-hidden="true"><h2>{t("trades")}</h2><div className="bones">{Array.from({ length: 6 }, (_, i) => <i key={i} />)}</div></section>
      </div>
      <div className="d-right" aria-hidden="true">
        <section className="hero"><div className="bones two"><i /><i /></div><div className="bones"><i className="tall" /></div></section>
        <section className="mkt"><div className="bones two"><i /><i /><i /><i /></div></section>
        <section className="rsk"><div className="bones"><i /><i /><i /></div></section>
      </div>
    </div>
  );
}

/** A V4 pool has an id but no address of its own, so the block explorer has no page for it. */
function PoolLink({ id }: { id: string }) {
  const contract = id.length === 42, name = contract ? "OKX Explorer" : "GeckoTerminal", label = useT()("openIn", { n: name });
  return <a href={(contract ? "https://web3.okx.com/explorer/xlayer/address/" : "https://www.geckoterminal.com/x-layer/pools/") + id} target="_blank" rel="noopener noreferrer" aria-label={label} data-tip={label}><Icon name="out" /></a>;
}

interface Props { address: string; /** The same token in the feed. */ row: Token | undefined; limits: Limits | undefined; rule: Record<string, string | number> | undefined; version: number; starred: boolean; onStar: (a: string) => void; onClose: () => void; onGo: (path: string) => void; onBoosted: () => void }

/** Rendered with the address as key, so its state never leaks from one token to the next. */
export function Detail({ address, row, limits, rule, version, starred, onStar, onClose, onGo, onBoosted }: Props) {
  const t = useT(), zh = useContext(LangContext) === "zh";
  const [picked, setPicked] = useState<number>(), [range, setRange] = useState<number>(0);
  const [again, setAgain] = useState(0), [step, setStep] = useState(0), turn = version + "." + again + "." + step;
  const token = usePolled<TokenDetail>("/tokens/" + address, turn), given = token.value;
  // Unknown to Xscan, known without a single number, or no longer followed: ask for its history. Flagged tokens keep their final result.
  // A watchlist row can still carry the last price after tracking stopped.
  const needsHistory = given
    ? !given.flag && (!!given.archived || (given.price_usd == null && given.liquidity_usd == null && row?.price_usd == null))
    : token.error === "missing" && !row?.flag && row?.price_usd == null;
  const imp = useImport(address, needsHistory);
  useEffect(() => setStep(imp.step), [imp.step]);
  const asking = imp.state === "queued" || imp.state === "importing";
  // A period longer than the token's life is its whole life, so it gets the same candles. Fixed once known: the candles must not switch by themselves.
  const known = token.value ?? row, life = useRef<number>(null);
  if (asking || known?.imported) life.current = 86400; // the last 24 hours are what gets loaded
  else if (life.current == null && known) life.current = known.first_liq_at ? now() - known.first_liq_at : 86400;
  const span = life.current, tf = picked ?? frameFor(range ? Math.min(range, span ?? 86400) : span ?? 86400);
  const candles = usePolled<Candle[]>(span == null ? null : `/tokens/${address}/candles?tf=${tf}`, turn);
  const boost = useContext(BoostContext), [boosting, setBoosting] = useState(0), openBoost = () => setBoosting((n) => n + 1);
  const back = useRef<HTMLButtonElement>(null);
  useEffect(() => { back.current?.focus({ preventScroll: true }); }, []);

  const full = token.value, stale = (full && token.error) || (candles.value && candles.error);
  // By the time of the numbers, not of the request: the feed may come from a cache that is a few seconds old.
  const d: Token | undefined = !full || (row && (row.stats_at ?? 0) > (full.stats_at ?? 0)) ? row ?? full : full, f = d?.imported ? null : d?.flag, gold = useGold(d?.boosts);
  const retry = <button type="button" className="again" onClick={() => setAgain((n) => n + 1)}>{t("retry")}</button>;
  const age = useClock(() => (d?.first_liq_at ? t("old", { t: fAge(now() - d.first_liq_at, t) }) : ""));
  const lost = !d || (d.price_usd == null && d.liquidity_usd == null && !f);
  const top = (
    <div className="d-top">
      <button type="button" className="d-back" ref={back} onClick={onClose} aria-label={t("backTo")}><Icon name="back" /></button>
      {d && <Avatar d={d} />}
      <div className="d-id">
        <h1><span className={gold}>{d?.symbol || short(address)}</span>{d?.quote_symbol && <span className="quote">/{d.quote_symbol}</span>}<Bolt n={d?.boosts} /></h1>
        {d && <p>{d.name !== d.symbol && <span className="name">{d.name}</span>}<Dex name={d.dex} />{d.imported && <span className="old asked" tabIndex={0} data-tip={t("askedP")}>{t("asked")}</span>}{age && <span>{age}</span>}<span className="d-ca">{t("contract")} <CopyAddress address={address} /></span></p>}
      </div>
      {d && <Star on={starred} symbol={d.symbol || short(address)} onClick={() => onStar(address)} label={t(starred ? "watching" : "watch")} />}
      {d && boost && !lost && !asking && <button type="button" className="b-btn" onClick={openBoost}><Icon name="bolt" />{t("boost")}</button>}
    </div>
  );
  // The newest trades come first, so the chart can open long before all of the history is there.
  if (lost || asking) {
    const seen = !!full && (candles.value?.length ?? 0) > 1;
    if (asking && !seen || token.error === "missing" && !given && (!imp.state || imp.state === "ready") || given && lost && !imp.state) return <Importing queued={imp.state === "queued"} progress={imp.progress} top={top} />;
    if (!d) {
      if (imp.state === "not_found") return <>{top}<Elsewhere title={t("impNoH")} text={t("impNoP")} address={address} /></>;
      if (imp.state === "unsupported") return <>{top}<Elsewhere title={t("impUnH")} text={t("impUnP")} address={address} /></>;
      if (imp.state === "busy") return <>{top}<Elsewhere title={t("impBusyH")} text={t("impBusyP")} address={address} onRetry={imp.retry} /></>;
      if (imp.state === "error") return <>{top}<Elsewhere title={t("errH")} text={t("impErrP")} address={address} onRetry={imp.retry} /></>;
      if (token.error === "missing") return <>{top}<Elsewhere title={t("notFoundH")} text={t("notFoundP")} address={address} /></>;
    }
  }
  if (!d) return <>{top}<div className="empty">{token.error ? <><h2>{t("errH")}</h2><p>{t("errP")}</p>{retry}</> : t("loadingT")}</div></>;

  const list = candles.value, note = !list ? (candles.error ? t("chartFail") : t("loadingT")) : null, dead = isDead(d);
  const bare = !!full && !f && d.price_usd == null && d.liquidity_usd == null && !full.trades.length;
  if (bare) return <>{top}{imp.state === "unsupported" ? <Elsewhere title={t("impUnH")} text={t("impUnP")} address={address} /> : imp.state === "busy" ? <Elsewhere title={t("impBusyH")} text={t("impBusyP")} address={address} onRetry={imp.retry} /> : <Elsewhere title={t("bareH")} text={t("bareP")} address={address} />}</>;
  // Why there is nothing to draw, in words.
  const blank = d.price_usd == null && d.liquidity_usd == null ;
  const n = d.swaps ?? (full && full.trades.length < 50 && !f ? full.trades.length : null), few = n == null || n > 20 ? t("fewOld") : n === 0 ? t("few0") : n === 1 ? t("few1") : t("fewN", { n });
  const why = !list || list.length > 1 ? null : tf > 60 && !dead && n != null && n > 3 ? t("whyTf") : few + (blank || d.archived ? t("stop") : !dead ? t("whyWait") : liqWord(d) === "noLiq" ? t("whyDead") : t("whyLow", { v: fUsd(d.liquidity_usd) }));
  const marked = f ? list?.find((b) => b.time <= f.at && f.at < b.time + tf)?.time : undefined;
  const label = (k: Key, tip: Key) => <Tip text={t(tip, rule)} focusable className="dot">{t(k)}</Tip>;
  return (
    <>
      {stale && <p className="stale" role="status">{t("stale")} {retry}</p>}
      {given?.archived && !given.flag && !blank && (imp.state === "busy" || imp.state === "error") && (
        <p className="stale" role="status">{t(imp.state === "busy" ? "impBusyP" : "impErrP")} <button type="button" className="again" onClick={imp.retry}>{t("retry")}</button></p>
      )}
      <div className="d-body">
        <div className="d-left">
          {top}
          <div className="d-chartbox">
            <div className="d-tf" role="group" aria-label={t("candles")}>
              <span className="tfs">{FRAMES.map(([v, en, cn]) => <button type="button" key={v} aria-pressed={v === tf} onClick={() => setPicked(v)}>{zh ? cn : en}</button>)}</span>
              <span className="rng" role="group" aria-label={t("ranges")}>{RANGES.map(([v, name]) => <button type="button" key={v} aria-pressed={v === range} onClick={() => setRange(v)}>{name ?? t("rAll")}</button>)}</span>
            </div>
            {asking && <div className="pline" role="progressbar" aria-label={t("impH")} aria-valuenow={Math.floor((imp.progress ?? 0) * 100)}><i style={{ width: (imp.progress ?? 0) * 100 + "%" }} /></div>}
            <div className="d-chart">
              {asking && <span className="d-off more-h">{t("impMore", { p: percent(imp.progress) })}</span>}
              {note && <p>{note}{!list && candles.error && <> {retry}</>}</p>}
              {why && <div className="why"><h2>{t("noChart")}</h2><p>{why}</p></div>}
              {f && !why && !!list && marked == null && <span className="d-off"><Icon name="flag" className="flag" />{t("flagOff", { t: dayClock(f.at) })}</span>}
              <a className="tv" href="https://www.tradingview.com/" target="_blank" rel="noopener" data-tip="TradingView Lightweight Charts™ Copyright © 2026 TradingView, Inc.">{t("chartBy")}</a>
              {!!list && !why && <Suspense fallback={<p>{t("loadingT")}</p>}><Chart key={tf} bars={list} flag={f ?? null} marked={marked} range={range} /></Suspense>}
            </div>
          </div>
          <section className="d-trades">
            <h2>{t("trades")}</h2>
            {!full ? <p className="cap">{token.error ? <>{t("tradesFail")} {retry}</> : t("loadingT")}</p> : !full.trades.length ? <p className="cap">{t("noTrades")}</p> : <>
              <div className="tr th"><span>{t("time")}</span><span>{t("type")}</span><span>{t("amount")}</span><span>{t("price")}</span><span>{t("wallet")}</span></div>
              {full.trades.map((x, i) => (
                <div className="tr" key={x.tx + (full.trades.length - i)}>
                  <span>{clock(x.at, true)}</span><span className={x.is_buy ? "up" : "down"}>{t(x.is_buy ? "buy" : "sell")}</span><span className={x.is_buy ? "up" : "down"}>{fUsd(x.usd)}</span><span>{usdPrice(x.price_usd)}</span><span>{x.wallet ? short(x.wallet) : t(!d.imported && (d.wallets_complete === false || now() - x.at < 120) ? "count" : "noData")}</span>
                </div>
              ))}
            </>}
          </section>
        </div>
        <div className="d-right">
          <Hero key={address} d={d} trades={full?.trades} candles={list} tf={tf} />
          <BoostPanel d={d} rank={row?.trending_rank} onBoost={openBoost} />
          <Archived d={d} />
          {dead && !d.archived && <p className="dead"><b>{t(liqWord(d))}</b> {t("deadP", { v: fUsd(d.liquidity_usd) })} {d.swaps === 0 ? t("noTradesL") : d.swaps ? t("fromLast") : ""}</p>}
          {blank && !f && <p className="dead"><b>{t("noNumH")}</b> {imp.state === "busy" ? <>{t("impBusyP")} <button type="button" className="again" onClick={imp.retry}>{t("retry")}</button></> : imp.state === "unsupported" ? t("impUnP") : t("noNumP")}</p>}
          {f ? <Since d={d} rule={rule} /> : limits && !d.archived && !d.imported && !blank && (
            <section className="d-prog"><h2>{label("limits", "tFlagged")}</h2>{d.status !== "watching" && <p>{t(d.status === "blocked" ? "stBlocked" : "stExpired")}</p>}<Progress d={d} limits={limits} /></section>
          )}
          {!blank && <Market d={d} partial={asking} />}
          <Wallets d={d} limits={limits} rule={rule} />
          <RiskBlock d={d} rule={rule} />
          <Contract d={d} />
          {full && full.pools.length > 0 && <section className="d-pools"><h2>{t("pools")}</h2><ul className="pools">{full.pools.map((p) => <li key={p.id}><span>{p.dex}{p.quote_symbol && (zh ? "，" : ", ") + t("main", { q: p.quote_symbol })}</span><span className="p-id"><CopyAddress address={p.id} /><PoolLink id={p.id} /></span></li>)}</ul></section>}
          <div className={"d-go" + (dead || blank || d.archived ? " quiet" : "")} aria-label={t("links")} role="group">{LINKS.map(([name, url]) => <a key={url} href={url + address} target="_blank" rel="noopener noreferrer">{name ?? t("explorer")}</a>)}</div>
        </div>
      </div>
      {boost && <BoostDialog d={row ? { ...d, wallets_1h: row.wallets_1h } : d} open={boosting} onLive={() => { onBoosted(); setAgain((n) => n + 1); }} page={{ href: PATHS.boosts + QUERY, onClick: (e) => { if (plainClick(e)) { e.preventDefault(); onGo(PATHS.boosts); } } }} />}
    </>
  );
}
