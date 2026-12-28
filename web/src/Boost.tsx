import { boostLimits } from "./boostLimits";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { get, NotFound, now, type Token, useClock } from "./api";
import { dayClock, fAge, fLong, fNum, fUsd, has, short } from "./format";
import { type Key, LangContext, useT } from "./text";
import { copyText } from "./clipboard";
import { Avatar, CopyAddress, Icon, isDead, ManualCopy } from "./ui";
import { outcome, type Paid } from "./boostPaid";
import { balanceOf, connect, currentAccount, findWallets, isAddress, moveToChain, okbFor, okbText, onChain, type Problem, sendBoost, succeeded, type Wallet, WalletError } from "./wallet";
import "./boost.css";

/* Boost is a paid placement. Nothing of it renders until the server says that it is on. */
export interface Pack { boosts: number; usd: number; hours: number }
export interface BoostInfo {
  enabled: true; contract: string; treasury: string; chain_id: number; okb_usd: number | null; usd_per_boost: number; packs: Pack[]; golden_from: number;
  total_usd: number; total_okb: number; count: number;
  recent: { token: string; symbol: string | null; logo?: string | null; payer: string; usd: number; boosts: number; at: number; ends_at: number; tx: string }[];
}
const EXPLORER = "https://web3.okx.com/explorer/xlayer/";
/** null: switched off, or this server does not know the feature. */
async function loadBoosts(): Promise<BoostInfo | null> {
  const b = await get<BoostInfo | { enabled: false }>("/boosts");
  return b?.enabled === true && isAddress(b.contract) && isAddress(b.treasury) && b.packs?.length ? b : null;
}
/** undefined while the first answer is on its way. */
export function useBoosts(): [BoostInfo | null | undefined, () => void] {
  const [info, setInfo] = useState<BoostInfo | null>();
  const load = useCallback(() => {
    loadBoosts().then(
      (b) => setInfo((old) => (old && b && JSON.stringify(old) === JSON.stringify(b) ? old : b)),
      // A failed refresh keeps what was there; a missing endpoint means off.
      (e) => setInfo((old) => (e instanceof NotFound ? null : old ?? null)),
    );
  }, []);
  useEffect(() => { load(); const id = setInterval(() => { if (!document.hidden) load(); }, 30000); return () => clearInterval(id); }, [load]);
  return [info, load];
}
export const BoostContext = createContext<BoostInfo | null>(null);

export function Bolt({ n }: { n: number | null | undefined }) {
  const t = useT(), info = useContext(BoostContext);
  return info && n ? <span className="bolt" data-tip={t("bTipN", { n: fNum(n) })}><Icon name="bolt" />{fNum(n)}</span> : null;
}
/** Class for the symbol of a token with enough boosts. */
export function useGold(n: number | null | undefined): string {
  const info = useContext(BoostContext);
  return info && has(n) && n > 0 && n >= info.golden_from ? "golden" : "";
}

/** Why a token cannot be boosted, or null. The server applies the same rules to what is shown. */
function refusal(d: Token): Key | null {
  if (d.archived) return "bNoArch";
  if (d.risk?.honeypot) return "bNoHoney";
  if (d.status === "blocked" || d.risk?.cannot_buy || d.risk?.cannot_sell_all) return "bNoRisk";
  if (d.liquidity_usd == null) return "bNoData";
  if (isDead(d)) return d.flag ? "bNoDrain" : "bNoLiq";
  // The Trending bar only takes tokens of the last 24 hours, so there is nothing to sell.
  if (d.imported || (d.first_liq_at ?? 0) + 86400 <= now()) return "bOld";
  return null;
}

/* ---------- Token page ---------- */
/** High on the token page: what is running, how long, its place, and who paid. */
export function BoostPanel({ d, rank, onBoost }: { d: Token; rank: number | null | undefined; onBoost: () => void }) {
  const t = useT(), info = useContext(BoostContext), n = d.boosts ?? 0, ends = d.boost_ends_at;
  const left = useClock(() => (ends ? fLong(ends - now(), t) : ""));
  const mine = info?.recent.filter((x) => x.token === d.address && x.ends_at > now()) ?? [], longest = mine.find((x) => x.ends_at === ends);
  const part = useClock(() => (longest && ends ? String(Math.round(Math.max(0, Math.min(1, (ends - now()) / (longest.ends_at - longest.at))) * 100)) : ""));
  if (!info) return null;
  const place = rank != null && <span className="b-rank">{t("bRank", { n: rank })}</span>;
  if (!n) return (
    <section className="b-panel">
      <span className="b-sq"><Icon name="bolt" /></span><div><h2>{t("bNone")}</h2><p>{rank != null ? t("bNoneR", { n: rank }) : t("bNoneP")}</p></div>
      <button type="button" onClick={onBoost}>{t("boost")}</button>
    </section>
  );
  return (
    <section className="b-panel on">
      <header><strong><Icon name="bolt" />{fNum(n)}</strong><div><h2>{t(n === 1 ? "bAct1" : "bAct")}</h2>{place}</div><button type="button" onClick={onBoost}>{t("bMore")}</button></header>
      {left && <div className="b-time"><p>{t("bLeft", { t: left })}</p>{part && <i aria-hidden="true"><u style={{ width: part + "%" }} /></i>}</div>}
      {mine.length > 0 && <ul>{mine.slice(0, 3).map((x) => <Payer key={x.tx} x={x} />)}</ul>}
    </section>
  );
}
function Payer({ x }: { x: BoostInfo["recent"][number] }) {
  const t = useT(), ago = useClock(() => t("bAgo", { t: fAge(Math.max(0, now() - x.at), t) }));
  return <li><span>{short(x.payer)}</span><b><Icon name="bolt" />{fNum(x.boosts)}</b><span>{fUsd(x.usd)}</span><a href={EXPLORER + "tx/" + x.tx} target="_blank" rel="noopener noreferrer" aria-label={t("bTx")}>{ago}<Icon name="out" /></a></li>;
}

/* ---------- Payment ---------- */
interface Quote { wei: bigint; pack: Pack; contract: string; chain: number; account: string; wallet: Wallet }
type Trouble = Problem | "price" | "off" | "load";
type Step =
  | { at: "pack" } | { at: "wallets" } | { at: "connecting"; wallet: Wallet }
  | { at: "review"; quote: Quote; changed?: boolean } | { at: "checking" | "confirm"; quote: Quote }
  | { at: "sent"; quote: Quote; hash: string } | { at: "live" | "hidden"; quote: Quote; hash: string; boosts: number }
  | { at: "error"; why: Trouble; detail?: string; hash?: string; quote?: Quote };
const TROUBLE: Record<Trouble, [Key, Key]> = {
  rejected: ["bErrRejH", "bErrRejP"], funds: ["bErrFundH", "bErrFundP"], chain: ["bErrChainH", "bErrChainP"], waiting: ["bErrWaitH", "bErrWaitP"], failed: ["bErrFailH", "bErrFailP"],
  other: ["bErrOtherH", "bErrOtherP"], price: ["bErrPriceH", "bErrPriceP"], off: ["bErrOffH", "bErrOffP"], load: ["errH", "bErrLoadP"],
};
const Out = ({ href, children }: { href: string; children: ReactNode }) => <a className="b-out" href={href} target="_blank" rel="noopener noreferrer">{children}<Icon name="out" /></a>;
const quoteFor = (b: BoostInfo, pack: Pack, account: string, wallet: Wallet): Quote => ({ wei: okbFor(pack.usd, b.okb_usd!), pack, contract: b.contract.toLowerCase(), chain: b.chain_id, account, wallet });

/** `open` counts the clicks on the Boost button. A payment that is under way stays visible when the dialog is opened again. */
export function BoostDialog({ d, open, page, onLive }: { onLive: () => void; /** With the numbers of the feed, when it is in there. */ d: Token; open: number; page: { href: string; onClick: (e: React.MouseEvent) => void } }) {
  const t = useT(), zh = useContext(LangContext) === "zh", info = useContext(BoostContext);
  const box = useRef<HTMLDialogElement>(null), run = useRef(0);
  const [step, setStep] = useState<Step>({ at: "pack" }), [size, setSize] = useState<number>();
  const [wallets, setWallets] = useState<Wallet[]>(), [slow, setSlow] = useState(false), [copied, setCopied] = useState<boolean | null>(null);
  const symbol = d.symbol || short(d.address), pack = info?.packs.find((p) => p.boosts === size) ?? info?.packs[0];

  useEffect(() => {
    if (!open || !box.current || box.current.open) return;
    if (!["checking", "confirm", "sent"].includes(step.at)) { run.current++; setStep({ at: "pack" }); }
    box.current.showModal();
  }, [open]);
  useEffect(() => (step.at === "wallets" ? findWallets(setWallets) : undefined), [step.at]);
  // Every new screen starts at its top, with the focus on its heading.
  useEffect(() => { if (box.current?.open) { box.current.scrollTo(0, 0); box.current.querySelector<HTMLElement>("h2")?.focus({ preventScroll: true }); } }, [step.at, open]);

  const fail = (e: unknown, quote?: Quote) => setStep(e instanceof WalletError ? { at: "error", why: e.problem, detail: e.message, quote } : { at: "error", why: "load", quote });
  const choose = async (wallet: Wallet) => {
    const mine = ++run.current;
    setStep({ at: "connecting", wallet });
    try {
      const b = await loadBoosts();
      if (mine !== run.current) return;
      if (!b) return setStep({ at: "error", why: "off" });
      if (!has(b.okb_usd) || b.okb_usd <= 0) return setStep({ at: "error", why: "price" });
      const account = await connect(wallet.provider);
      if (mine !== run.current) return;
      await moveToChain(wallet.provider, b.chain_id);
      if (mine === run.current) setStep({ at: "review", quote: quoteFor(b, b.packs.find((p) => p.boosts === pack!.boosts) ?? b.packs[0]!, account, wallet) });
    } catch (e) { if (mine === run.current) fail(e); }
  };
  const pay = async (quote: Quote) => {
    const { wallet: { provider }, account } = quote, mine = ++run.current;
    setStep({ at: "checking", quote });
    try {
      // Everything the user has just read is checked again, right before the wallet opens.
      const [b, token, current] = await Promise.all([loadBoosts(), get<Token>("/tokens/" + d.address), currentAccount(provider)]);
      if (!b) return setStep({ at: "error", why: "off" });
      if (!has(b.okb_usd) || b.okb_usd <= 0) return setStep({ at: "error", why: "price", quote });
      if (refusal(token)) return setStep({ at: "pack" });
      if (!current) return setStep({ at: "wallets" });
      const newer = b.packs.find((p) => p.boosts === quote.pack.boosts), next = newer && quoteFor(b, newer, current, quote.wallet);
      if (!next) return setStep({ at: "pack" });
      // The server accepts a small price move. Anything else needs a new look and a new click.
      if (current !== account || next.contract !== quote.contract || next.chain !== quote.chain || newer.usd !== quote.pack.usd || newer.hours !== quote.pack.hours || quote.wei * 100n < next.wei * 99n) return setStep({ at: "review", quote: next, changed: true });
      if (!(await onChain(provider, quote.chain))) return setStep({ at: "error", why: "chain", quote });
      if ((await balanceOf(provider, account)) <= quote.wei) return setStep({ at: "error", why: "funds", quote });
      if (mine !== run.current) return;
      setStep({ at: "confirm", quote });
      const hash = await sendBoost(provider, { account, contract: quote.contract, token: d.address, wei: quote.wei, chain: quote.chain });
      setSlow(false);
      setStep({ at: "sent", quote, hash });
    } catch (e) { fail(e, quote); }
  };
  useEffect(() => {
    if (step.at !== "sent") return;
    const { quote, hash } = step, began = Date.now();
    let on = true, timer = 0;
    const look = async () => {
      const [ok, paid, token] = await Promise.all([succeeded(quote.wallet.provider, hash), get<Paid[]>("/boosts/" + hash).catch(() => null), get<Token>("/tokens/" + d.address).catch(() => null)]);
      if (!on) return;
      if (ok === false) return setStep({ at: "error", why: "failed", hash, quote });
      const end = outcome(paid, d.address, token && (token.boosts ?? 0));
      if (end) { onLive(); return setStep({ ...end, quote, hash }); }
      if (Date.now() - began > 60000) setSlow(true);
      timer = window.setTimeout(look, 2500);
    };
    look();
    return () => { on = false; clearTimeout(timer); };
  }, [step, d.address]);

  if (!info || !pack) return null;
  const { few, soon } = boostLimits(d.wallets_1h, (d.first_liq_at ?? 0) + 86400 - now(), pack.hours);
  const why = refusal(d), close = () => box.current?.close(), priced = has(info.okb_usd) && info.okb_usd > 0;
  const okb = (p: Pack) => (priced ? okbText(okbFor(p.usd, info.okb_usd!)) + " OKB" : "–");
  const terms = <div className="b-terms"><p>{t("bRefund")}</p><p>{t("bFees")} <Out href={EXPLORER + "address/" + info.treasury}>{t("bWallet")}</Out></p></div>;
  const spin = (h: string, p: string, extra?: ReactNode) => <div className="b-state" role="status"><i className="b-spin" /><h2 tabIndex={-1}>{h}</h2><p>{p}</p>{extra}</div>;
  let body: ReactNode, back: (() => void) | undefined;

  if (step.at === "pack") body = why ? (
    <div className="b-state"><span className="b-no"><Icon name="alert" /></span><h2 tabIndex={-1}>{t("bNoH", { s: symbol })}</h2><p>{t(why)}</p><p>{t("bNoRule")}</p></div>
  ) : <>
    <h2 tabIndex={-1} className="b-h"><Avatar d={d} />{t("bTitle", { s: symbol })}</h2>
    <fieldset className="b-packs"><legend className="sr">{t("bPick")}</legend>{info.packs.map((p) => (
      <label key={p.boosts} className={p === pack ? "on" : ""}><input type="radio" name="pack" checked={p === pack} onChange={() => setSize(p.boosts)} />
        <span className="b-x"><Icon name="bolt" />{fNum(p.boosts)}</span><b>${fNum(p.usd)}</b><span>{okb(p)}</span><small>{t("bHours", { n: p.hours })}</small>
        {p.boosts >= info.golden_from && <em>{t("bGolden")}</em>}
      </label>
    ))}</fieldset>
    <div className="b-what">
      <div><h3>{t("bGetH")}</h3><ul className="yes">{(["bGet1", "bGet2", "bGet3"] as const).map((k) => <li key={k}><Icon name="check" />{t(k, { n: fNum(info.golden_from) })}</li>)}</ul></div>
      <div><h3>{t("bNotH")}</h3><ul>{(["bNot1", "bNot2", "bNot3"] as const).map((k) => <li key={k}><Icon name="close" />{t(k)}</li>)}</ul></div>
    </div>
    {few != null && <p className="b-note">{t("bFew", { n: few })}</p>}
    {soon != null && <p className="b-note">{t("bSoon", { t: fLong(soon, t) })}</p>}
    {terms}
    {!priced && <p className="b-note">{t("bErrPriceP")}</p>}
    <button type="button" className="btn b-go" disabled={!priced} onClick={() => setStep({ at: "wallets" })}>{t("bNext", { n: fNum(pack.boosts), o: okb(pack) })}</button>
    <a className="b-more" href={page.href} onClick={(e) => { close(); page.onClick(e); }}>{t("bHow")}</a>
  </>;
  else if (step.at === "wallets") {
    back = () => setStep({ at: "pack" });
    body = <>
      <h2 tabIndex={-1}>{t(wallets?.length === 0 ? "bNoWalH" : "bWalH")}</h2>
      {!wallets ? <p>{t("loadingT")}</p> : wallets.length ? <>
        <p>{t("bWalP")}</p>
        <ul className="b-wal">{wallets.map((w) => <li key={w.id}><button type="button" onClick={() => choose(w)}>{w.icon ? <img src={w.icon} alt="" width={28} height={28} /> : <span className="b-sq"><Icon name="globe" /></span>}{w.name || t("bWalAny")}</button></li>)}</ul>
      </> : <>
        <p>{t("bNoWalPhone")}</p>
        {copied === false ? <ManualCopy text={location.href} onDone={() => setCopied(null)} />
          : <button type="button" className="b-alt" onClick={() => copyText(location.href).then(setCopied)}><Icon name={copied ? "check" : "copy"} />{t(copied ? "copied" : "bCopyPage")}</button>}
        <p>{t("bNoWalDesk")}</p>
        <div className="b-links"><Out href="https://web3.okx.com/download">OKX Wallet</Out><Out href="https://metamask.io/download/">MetaMask</Out></div>
      </>}
    </>;
  } else if (step.at === "connecting") {
    back = () => { run.current++; setStep({ at: "wallets" }); };
    body = spin(t("bConnH"), t("bConnP", { w: step.wallet.name || t("bWalAny") }));
  } else if (step.at === "review") {
    const q = step.quote;
    back = () => setStep({ at: "wallets" });
    body = <>
      <h2 tabIndex={-1}>{t("bRevH")}</h2>
      {step.changed && <p className="b-note" role="status">{t("bChanged")}</p>}
      <div className="b-pay"><strong>{okbText(q.wei)} OKB</strong><span>${fNum(q.pack.usd)}{zh ? "，" : ", "}{t("bBuys", { n: fNum(q.pack.boosts), h: q.pack.hours })}</span></div>
      <dl className="b-rev">
        <div><dt>{t("token")}</dt><dd><b>{symbol}</b><CopyAddress address={d.address} full /></dd></div>
        <div><dt>{t("bContract")}</dt><dd><Out href={EXPLORER + "address/" + q.contract}>{q.contract}</Out></dd></div>
        <div><dt>{t("bFrom")}</dt><dd>{short(q.account)}{zh ? "，" : ", "}X Layer</dd></div>
      </dl>
      <p className="b-fine">{t("bGas")} {t("bRefund")}</p>
      <button type="button" className="btn b-go" onClick={() => pay(q)}>{t("bPay", { o: okbText(q.wei) })}</button>
    </>;
  } else if (step.at === "checking") body = spin(t("bCheckH"), t("bCheckP"));
  else if (step.at === "confirm") body = spin(t("bConfH"), t("bConfP", { o: okbText(step.quote.wei), s: symbol }), <p className="b-addr">{step.quote.contract}</p>);
  else if (step.at === "sent") body = spin(t("bSentH"), t(slow ? "bSlow" : "bSentP"), <Out href={EXPLORER + "tx/" + step.hash}>{t("bTx")}</Out>);
  else if (step.at === "live" || step.at === "hidden") body = (
    <div className="b-state" role="status"><span className={step.at === "live" ? "b-ok" : "b-no"}><Icon name={step.at === "live" ? "bolt" : "alert"} /></span><h2 tabIndex={-1}>{t(step.at === "live" ? "bLiveH" : "bHidH")}</h2><p>{step.at === "live" ? t("bLiveP", { n: fNum(step.boosts), s: symbol, h: step.quote.pack.hours }) : t("bHidP", { s: symbol })}</p>
      <Out href={EXPLORER + "tx/" + step.hash}>{t("bTx")}</Out><button type="button" className="btn b-go" onClick={close}>{t("bDone")}</button></div>
  );
  else if (step.at === "error") {
    const [h, p] = TROUBLE[step.why], { quote, why: problem } = step;
    // After a failure on chain, or without a quote, start from the wallets again: the price has moved on.
    const again = () => (problem === "off" ? close() : quote && ["rejected", "funds", "waiting"].includes(problem) ? setStep({ at: "review", quote }) : setStep({ at: problem === "price" ? "pack" : "wallets" }));
    body = (
      <div className="b-state" role="alert"><span className="b-no"><Icon name="alert" /></span><h2 tabIndex={-1}>{t(h)}</h2><p>{t(p, { o: quote ? okbText(quote.wei) : "" })}</p>{step.detail && <p className="b-addr">{step.detail}</p>}
        {step.hash && <Out href={EXPLORER + "tx/" + step.hash}>{t("bTx")}</Out>}
        <button type="button" className="btn b-go" onClick={again}>{t(problem === "off" ? "bDone" : "retry")}</button></div>
    );
  }
  return (
    <dialog ref={box} className="b-dialog" aria-label={t("bTitle", { s: symbol })} onClick={(e) => { if (e.target === e.currentTarget) close(); }}>
      <div>
        <header className={back ? "" : "solo"}>{back ? <button type="button" onClick={back} aria-label={t("bBack")}><Icon name="back" /></button> : <span />}<button type="button" onClick={close} aria-label={t("bClose")}><Icon name="close" /></button></header>
        {body}
      </div>
    </dialog>
  );
}

/* ---------- Page ---------- */
export function BoostsPage({ onOpen, reload }: { onOpen: (a: string) => void; reload: () => void }) {
  const t = useT(), info = useContext(BoostContext);
  useEffect(() => { reload(); const id = setInterval(() => { if (!document.hidden) reload(); }, 10000); return () => clearInterval(id); }, [reload]);
  const least = useMemo(() => (info ? Math.min(...info.packs.map((p) => p.boosts)) : 0), [info]);
  if (!info) return null;
  return (
    <div className="b-page">
      <section className="b-top">
        <div><small>{t("bTotal")}</small><strong>{fUsd(info.total_usd)}</strong><span>{okbNumber(info.total_okb)} OKB, {t(info.count === 1 ? "bCount1" : "bCount", { n: fNum(info.count) })}</span></div>
        <div><h2>{t("bPWallet")}</h2><p>{t("bFees")}</p><CopyAddress address={info.treasury} full /><Out href={EXPLORER + "address/" + info.treasury}>{t("bOnEx")}</Out></div>
      </section>
      <section className="b-how">
        <h2>{t("bHow")}</h2>
        <ol>{([["bS1H", "bS1P"], ["bS2H", "bS2P"], ["bS3H", "bS3P"]] as const).map(([h, p]) => <li key={h}><h3>{t(h)}</h3><p>{t(p, { n: fNum(least), g: fNum(info.golden_from) })}</p></li>)}</ol>
        <p>{t("bTip")} {t("bRefund")}</p>
        <Out href={EXPLORER + "address/" + info.contract}>{t("bContract")}</Out>
      </section>
      <section className="b-rec">
        <h2>{t("bRecent")}</h2>
        {!info.recent.length ? <p>{t("bNoRecent")}</p> : <ul>{info.recent.map((x) => (
          <li key={x.tx + x.token}>
            <button type="button" onClick={() => onOpen(x.token)}><Avatar d={{ address: x.token, symbol: x.symbol ?? "", logo: x.logo }} /><b>{x.symbol || short(x.token)}</b></button>
            <span className="b-x"><Icon name="bolt" />{fNum(x.boosts)}</span><span className="b-usd">{fUsd(x.usd)}</span><span className="b-by">{t("bBy", { a: short(x.payer) })}</span><time>{dayClock(x.at)}</time>
            <Out href={EXPLORER + "tx/" + x.tx}><span className="sr">{t("bTx")}</span></Out>
          </li>
        ))}</ul>}
      </section>
    </div>
  );
}
const okbNumber = (n: number) => (has(n) ? n.toLocaleString("en-US", { maximumFractionDigits: 4 }) : "–");
