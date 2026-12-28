import { lazy, Suspense, useContext, useEffect, useRef, useState } from "react";
import { type Candle, type Limits, now, type Token, type TokenDetail, useClock, usePolled } from "./api";
import { clock, dayClock, fAge, fNum, fPct, fUsd, fX, has, type Num, short, trend, usdPrice } from "./format";
import { type Key, LangContext, useT } from "./text";
import { Avatar, Balance, CopyAddress, Dex, Icon, RiskList, Social, Star, Tick, Tip } from "./ui";

const Chart = lazy(() => import("./Chart"));
const FRAMES = [[60, "1m", "1分"], [300, "5m", "5分"], [900, "15m", "15分"]] as const;
const LINKS = [["GMGN", "https://gmgn.ai/xlayer/token/"], ["OKX", "https://web3.okx.com/token/x-layer/"], [null, "https://web3.okx.com/explorer/xlayer/token/"]] as const;

/** What a token that is not flagged still needs. */
function Progress({ d, limits }: { d: Token; limits: Limits }) {
  const t = useT(), age = useClock(() => (d.first_liq_at ? fAge(now() - d.first_liq_at, t) : t("noData")));
  const young = d.first_liq_at != null && now() - d.first_liq_at <= limits.max_age_h * 3600;
  const counting = d.wallets_complete === false;
  const row = (k: Key, v: Num, min: number, f: (n: number) => string, open: boolean) => {
    const none = v == null || (open && !v), met = !none && v >= min;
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

interface Props { address: string; /** The same token in the feed, and when that feed was requested. */ row: Token | undefined; rowAt: number; limits: Limits | undefined; rule: Record<string, string | number> | undefined; version: number; starred: boolean; onStar: (a: string) => void; onClose: () => void }

/** Rendered with the address as key, so its state never leaks from one token to the next. */
export function Detail({ address, row, rowAt, limits, rule, version, starred, onStar, onClose }: Props) {
  const t = useT(), zh = useContext(LangContext) === "zh";
  const [tf, setTf] = useState<number>(60);
  const [again, setAgain] = useState(0);
  const turn = version + "." + again;
  const token = usePolled<TokenDetail>("/tokens/" + address, turn), candles = usePolled<Candle[]>(`/tokens/${address}/candles?tf=${tf}`, turn);
  const back = useRef<HTMLButtonElement>(null);
  useEffect(() => { back.current?.focus({ preventScroll: true }); }, []);

  const full = token.value, stale = (full && token.error) || (candles.value && candles.error);
  // Whichever was asked for last has the current numbers.
  const d: Token | undefined = !full || (row && rowAt > token.at) ? row ?? full : full, f = d?.flag;
  const retry = <button type="button" className="again" onClick={() => setAgain((n) => n + 1)}>{t("retry")}</button>;
  const age = useClock(() => (d?.first_liq_at ? t("old", { t: fAge(now() - d.first_liq_at, t) }) : ""));
  const flagged = useClock(() => (f ? t("flaggedT", { t: fAge(now() - f.at, t) }) : ""));
  const due = useClock(() => (f ? t("due", { t: fAge(f.at + 86400 - now(), t) }) : ""));
  const top = (
    <div className="d-top">
      <button type="button" className="d-back" ref={back} onClick={onClose} aria-label={t("backTo")}><Icon name="back" /></button>
      {d && <Avatar d={d} />}
      <div className="d-id">
        <h1>{d?.symbol || short(address)}{d?.quote_symbol && <span className="quote">/{d.quote_symbol}</span>}</h1>
        {d && <p>{d.name !== d.symbol && <span className="name">{d.name}</span>}<Dex name={d.dex} /><span>{age}</span><span className="d-ca">{t("contract")} <CopyAddress address={address} /></span></p>}
      </div>
      {d && <Star on={starred} symbol={d.symbol || short(address)} onClick={() => onStar(address)} label={t(starred ? "watching" : "watch")} />}
    </div>
  );
  if (!d) return <>{top}<div className="empty">{token.error === "missing" ? <><h2>{t("notFoundH")}</h2>{t("notFoundP")}</> : token.error ? <><h2>{t("errH")}</h2><p>{t("errP")}</p>{retry}</> : t("loadingT")}</div></>;

  const list = candles.value, note = !list ? (candles.error ? t("chartFail") : t("loadingT")) : !list.length ? t("noChart") : null;
  const marked = f ? list?.find((b) => b.time <= f.at && f.at < b.time + tf)?.time : undefined;
  const label = (k: Key, tip: Key) => <Tip text={t(tip, rule)} focusable className="dot">{t(k)}</Tip>;
  const sells = has(d.buys) && has(d.swaps) ? Math.max(0, d.swaps - d.buys) : null;
  return (
    <>
      {top}
      {stale && <p className="stale" role="status">{t("stale")} {retry}</p>}
      <div className="d-body">
        <div className="d-left">
          <div className="d-chartbox">
            <div className="d-tf" role="group" aria-label={t("candles")}>
              {FRAMES.map(([v, en, cn]) => <button type="button" key={v} aria-pressed={v === tf} onClick={() => setTf(v)}>{zh ? cn : en}</button>)}
              <a href="https://www.tradingview.com/" target="_blank" rel="noopener" data-tip="TradingView Lightweight Charts™ Copyright © 2026 TradingView, Inc.">{t("chartBy")}</a>
            </div>
            <div className="d-chart">
              {note && <p>{note}{!list && candles.error && <> {retry}</>}</p>}
              {f && !!list?.length && marked == null && <span className="d-off"><Icon name="flag" className="flag" />{t("flagOff", { t: dayClock(f.at) })}</span>}
              {!!list?.length && <Suspense fallback={<p>{t("loadingT")}</p>}><Chart key={tf} bars={list} flag={f ?? null} marked={marked} /></Suspense>}
            </div>
          </div>
          <section className="d-trades">
            <h2>{t("trades")}</h2>
            {!full ? <p className="cap">{token.error ? <>{t("tradesFail")} {retry}</> : t("loadingT")}</p> : !full.trades.length ? <p className="cap">{t("noTrades")}</p> : <>
              <div className="tr th"><span>{t("time")}</span><span>{t("type")}</span><span>{t("amount")}</span><span>{t("price")}</span><span>{t("wallet")}</span></div>
              {full.trades.map((x, i) => (
                <div className="tr" key={x.tx + (full.trades.length - i)}>
                  <span>{clock(x.at, true)}</span><span className={x.is_buy ? "up" : "down"}>{t(x.is_buy ? "buy" : "sell")}</span><span className={x.is_buy ? "up" : "down"}>{fUsd(x.usd)}</span><span>{usdPrice(x.price_usd)}</span><span>{x.wallet ? short(x.wallet) : t(d.wallets_complete === false ? "count" : "noData")}</span>
                </div>
              ))}
            </>}
          </section>
        </div>
        <div className="d-right">
          <div className="d-price">
            <strong><Tick n={d.price_usd} v={usdPrice(d.price_usd)} /></strong>
            <div>{([["ch5", d.change_5m], ["ch1", d.change_1h], ["ch6", d.change_6h]] as const).map(([k, v]) => <span key={k}><small>{t(k)}</small><b className={v ? trend(v) : "flat"}>{fPct(v)}</b></span>)}</div>
          </div>
          <div className="d-go" aria-label={t("links")} role="group">{LINKS.map(([name, url]) => <a key={url} href={url + address} target="_blank" rel="noopener noreferrer">{name ?? t("explorer")}</a>)}</div>
          <div className="d-con"><span>{t("contract")}</span><Social d={d} /><CopyAddress address={address} full /></div>
          {f ? (
            <section className="d-flag">
              <h2><Icon name="flag" className="flag" />{label("flaggedAgo", "tFlagged")}</h2>
              <p>{flagged}{zh ? "，" : " "}{t("atMc", { m: fUsd(f.mcap_usd) })}</p>
              <dl>
                {f.x_24h == null && <div><dt>{t("now")}</dt><dd className={trend(f.now_x, 1)}>{fX(f.now_x)}</dd></div>}
                <div><dt>{t("peakH")}</dt><dd className={trend(f.peak_x, 1)}>{fX(f.peak_x)}</dd></div>
                <div><dt>{t("after24")}</dt>{f.x_24h == null ? <dd className="due">{due}</dd> : <dd className={trend(f.x_24h, 1)}>{fX(f.x_24h)}</dd>}</div>
              </dl>
            </section>
          ) : limits && (
            <section className="d-prog"><h2>{label("limits", "tFlagged")}</h2>{d.status !== "watching" && <p>{t(d.status === "blocked" ? "stBlocked" : "stExpired")}</p>}<Progress d={d} limits={limits} /></section>
          )}
          <section className="d-stats">
            <dl>
              <div><dt>{t("mc")}</dt><dd><Tick n={d.mcap_usd} v={fUsd(d.mcap_usd)} /></dd></div>
              <div><dt>{label("liq", "tLiq")}</dt><dd>{fUsd(d.liquidity_usd)}</dd></div>
              <div><dt>{t("vol24")}</dt><dd>{fUsd(d.volume_usd)}</dd></div>
              <div><dt>{t("trades24")}</dt><dd>{fNum(d.swaps)}</dd>{sells != null && <small>{t("buysSells", { b: fNum(d.buys), s: fNum(sells) })}</small>}</div>
            </dl>
          </section>
          <section className="d-wal">
            <h2>{t("wallets")}</h2>
            <Balance d={d} limits={limits} big />
            {!!(d.buyers || d.sellers) && <div className="cap"><span>{label("buyers", "tBuyers")}</span>{d.wallets_complete === false && <span>{t("partial")}</span>}<span>{label("sellers", "tSellers")}</span></div>}
          </section>
          <section className="d-risk"><h2>{label("risk", "tRisk")}</h2><RiskList d={d} /><p className="cap">{t("riskNote")}</p></section>
          {full && full.pools.length > 0 && <section className="d-pools"><h2>{t("pools")}</h2><ul className="pools">{full.pools.map((p) => <li key={p.id}><span>{p.dex}{p.quote_symbol && (zh ? "，" : ", ") + t("main", { q: p.quote_symbol })}</span><span>{short(p.id)}</span></li>)}</ul></section>}
        </div>
      </div>
    </>
  );
}
