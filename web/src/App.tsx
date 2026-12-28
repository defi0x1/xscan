import { Search } from "./Search";
import { type MouseEvent, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type Data, type Limits, MOCK, now, type Token, useClock, useData, useRecord, useWatched } from "./api";
import { BoostContext, BoostsPage, useBoosts } from "./Boost";
import { Detail } from "./Detail";
import { isRanked, Trending } from "./Trending";
import { fAge, fNum, fPct, fUsd, has, short, trend } from "./format";
import { arrange, Empty, FeedRow, Head, NEW, REAL, RECORD, Skeleton, type Sort } from "./List";
import { How, RecordRow, Summary } from "./Record";
import { entry, PATHS, plainClick, readRoute, type Tab, useMedia, useRoute, useSaved } from "./route";
import { type Key, type Lang, LangContext, translate, useT } from "./text";
import { Avatar, Channels, Icon, isDead, Mark, riskLevel, Tick, Tip, TipLayer } from "./ui";

const NAV: [Tab, Key, "flag" | "spark" | "record" | "star" | "bolt"][] = [["real", "tabReal", "flag"], ["new", "tabNew", "spark"], ["record", "tabRecord", "record"], ["boosts", "tabBoosts", "bolt"], ["watch", "tabWatch", "star"]];
const FIRST: Record<Tab, Sort> = { real: ["flaggedAgo", -1], new: ["age", -1], record: ["flagAt", -1], watch: ["age", -1], boosts: ["age", -1] };

/* ---------- Filters ---------- */
interface Filters { liq: number; buyers: number; age: number; risky: boolean; unchecked: boolean }
const NONE: Filters = { liq: 0, buyers: 0, age: 0, risky: false, unchecked: false };
/** Most new tokens have an almost empty pool: they stay one click away. Flagged tokens are never hidden by default, dead ones included. */
const START: Record<"real" | "new", Filters> = { real: NONE, new: { ...NONE, liq: 1000 } };
const isFilters = (v: unknown): v is typeof START => {
  const ok = (f: unknown) => !!f && typeof f === "object" && ["liq", "buyers", "age"].every((k) => has((f as Record<string, number>)[k])) && typeof (f as Filters).risky === "boolean" && typeof (f as Filters).unchecked === "boolean";
  return !!v && typeof v === "object" && ok((v as typeof START).real) && ok((v as typeof START).new);
};
const passes = (d: Token, f: Filters) => (!f.liq || (d.liquidity_usd ?? 0) >= f.liq) && (!f.buyers || (d.buyers ?? 0) >= f.buyers) && (!f.age || (d.first_liq_at != null && now() - d.first_liq_at <= f.age * 3600)) && !(f.risky && ["hard", "warn"].includes(riskLevel(d))) && !(f.unchecked && riskLevel(d) === "nd");

function Chip({ label, value, options, onChange }: { label: string; value: number; options: [number, string][]; onChange: (v: number) => void }) {
  const t = useT();
  return (
    <span className={"chip" + (value ? " on" : "")}>
      <label>{label}<select value={value} onChange={(e) => onChange(+e.target.value)}><option value={0}>{t("any")}</option>{options.map(([v, s]) => <option key={v} value={v}>{s}</option>)}</select></label>
      {value > 0 && <button type="button" aria-label={t("remove", { f: label })} onClick={() => onChange(0)}><Icon name="close" /></button>}
    </span>
  );
}

/* ---------- Shell parts ---------- */
/** A few seconds behind is normal, so the number only shows from 15 s on; it is always in the tooltip. */
function LiveStatus({ data }: { data: Data }) {
  const t = useT(), { live, error } = data;
  const behind = () => (live.lag == null ? null : Math.max(0, Math.round(live.lag + (performance.now() - live.at) / 1000)));
  const state = useClock(() => { const s = behind(); return live.down || error ? "down" : s == null ? "wait" : s > 30 ? "late" : "live"; });
  const lag = useClock(() => { const s = behind(); return s != null && s >= 15 ? fAge(s, t) : ""; });
  const tip = useClock(() => { const s = behind(); return (s == null ? "" : t("behind", { n: s }) + " ") + t("tLive"); });
  return (
    <Tip text={tip} focusable className="lt"><span className="live" data-s={state}>
      <i key={state === "live" ? live.beat : state} className={state === "live" && live.beat ? "beat" : ""} aria-hidden="true" />
      <b>{t(state === "down" ? "down" : state === "wait" ? "connecting" : state === "late" ? "lateW" : "liveS")}</b>{lag && state !== "down" && <small>{lag}</small>}
    </span></Tip>
  );
}
const XLayer = () => <svg className="xl-m" viewBox="0 0 12 12" aria-hidden="true"><path d="M0 0h4v4H0zM8 0h4v4H8zM4 4h4v4H4zM0 8h4v4H0zM8 8h4v4H8z" /></svg>;
function LangSwitch({ lang, onChange }: { lang: Lang; onChange: (l: Lang) => void }) {
  return <div className="lang" role="group" aria-label="Language / 语言">{([["en", "EN"], ["zh", "中文"]] as const).map(([k, name]) => <button type="button" key={k} lang={k} aria-pressed={k === lang} onClick={() => onChange(k)}>{name}</button>)}</div>;
}
/** Small bars; the tallest value fills the height. */
const Bars = ({ values, tip }: { values: number[]; tip: string }) => {
  const top = Math.max(...values, 1e-9);
  return <span className="bars" data-tip={tip} aria-hidden="true">{values.map((v, i) => <i key={i} style={{ height: Math.max(v ? 8 : 3, (v / top) * 100) + "%" }} />)}</span>;
};
function Stats({ tokens, limits }: { tokens: Token[] | undefined; limits: Limits | undefined }) {
  const t = useT(), rule = ruleOf(limits), all = tokens ?? [];
  const sum = (f: (d: Token) => number | null | undefined) => all.reduce((s, d) => s + (f(d) ?? 0), 0);
  const volumes = all.map((d) => d.volume_usd ?? 0).sort((a, b) => b - a).slice(0, 12);
  // Launches per 2 hours, oldest first.
  const launches = Array.from({ length: 12 }, (_, i) => all.filter((d) => d.first_liq_at != null && Math.min(11, Math.floor((now() - d.first_liq_at) / 7200)) === 11 - i).length);
  const trades = sum((d) => d.swaps), buys = all.every((d) => has(d.buys) || !d.swaps) ? Math.min(trades, sum((d) => d.buys)) : null;
  const latest = all.filter((d) => d.flag).sort((a, b) => b.flag!.at - a.flag!.at)[0];
  const tile = (name: string, icon: "bars" | "swap" | "spark" | "flag", label: Key, tip: Key, value: string, sub?: ReactNode, chart?: ReactNode) => (
    <div className={name}>
      <span className="sq"><Icon name={icon} /></span>
      <div><Tip text={t(tip, rule)} focusable>{t(label)}{name === "s-vol" && <span className="xl">{t("sOnlyNew")}</span>}</Tip><p>{tokens ? <><b>{value}</b>{sub && <small>{sub}</small>}</> : <i className="ph" />}</p></div>
      {tokens && chart}
    </div>
  );
  return (
    <div className="stats">
      {tile("s-vol", "bars", "sVol", "tVol", fUsd(sum((d) => d.volume_usd)), undefined, <Bars values={volumes} tip={t("tVolBars")} />)}
      {tile("s-tr", "swap", "sTrades", "tTrades", fNum(trades), undefined, buys != null && trades > 0 && (
        <span className="split"><span><b className="up">{fNum(buys)}<em> {t("buysW")}</em></b><b className="down">{fNum(trades - buys)}<em> {t("sellsW")}</em></b></span><i><u style={{ width: (buys / trades) * 100 + "%" }} /></i></span>
      ))}
      {tile("s-new", "spark", "sNew", "tNew", fNum(all.length), t("sNewSub", { n: all.filter((d) => (d.liquidity_usd ?? 0) >= 1000).length }), <Bars values={launches} tip={t("tNewBars")} />)}
      {tile("s-flag", "flag", "sFlag", "tFlagged", fNum(all.filter((d) => d.flag).length), latest ? t("sLast", { s: latest.symbol || short(latest.address) }) : t("sFlagSub"))}
    </div>
  );
}

/** New flags and large moves, straight from the feed: nothing here is stored or replayed. */
function Activity({ tokens, onOpen, children }: { tokens: Token[] | undefined; onOpen: (a: string) => void; children?: ReactNode }) {
  const t = useT();
  const minute = useClock(() => String(Math.floor(now() / 60)));
  const items = useMemo(() => {
    const flags = tokens?.filter((d) => d.flag && now() - d.flag.at < 3600).sort((a, b) => b.flag!.at - a.flag!.at) ?? [];
    const moves = tokens?.filter((d) => (d.liquidity_usd ?? 0) >= 1000 && Math.abs(d.change_5m ?? 0) >= 20).sort((a, b) => Math.abs(b.change_5m!) - Math.abs(a.change_5m!)) ?? [];
    return [...moves.slice(0, 8).map((d) => ({ d, flag: false })), ...flags.slice(0, 4).map((d) => ({ d, flag: true }))];
  }, [tokens, minute]);
  return (
    <div className="act">
      {children}
      <Tip text={t("actTip")} focusable className="dot">{t("act")}</Tip>
      {tokens && (!items[0] || items[0].flag) && <span className="none">{t("actNone")}</span>}
      {items.length > 0 && <ul>{items.map(({ d, flag }) => (
        <li key={(flag ? "f" : "m") + d.address}><button type="button" onClick={() => onOpen(d.address)}>
          <Avatar d={d} />{flag && <Icon name="flag" className="flag" />}<b>{d.symbol || short(d.address)}</b>
          {flag ? <span>{t("actFlag", { t: fAge(now() - d.flag!.at, t) })}</span> : <span className={trend(d.change_5m)}>{fPct(d.change_5m)} {t("ch5")}</span>}
        </button></li>
      ))}</ul>}
    </div>
  );
}
const ruleOf = (l: Limits | undefined) => l && { liq: fUsd(l.min_liq).replace(/\.0+(?=[KM]$)/, ""), b: l.min_buyers, s: l.min_sellers, h: l.max_age_h };

/** Not flagged, but it still can be: expired, blocked and drained tokens cannot. */
const canPass = (d: Token, l: Limits) => !d.flag && d.status === "watching" && (d.liquidity_usd ?? 0) >= 1000 && d.first_liq_at != null && now() - d.first_liq_at <= l.max_age_h * 3600;
/** Nearest to every limit first. */
function byProgress(tokens: Token[], l: Limits): Token[] {
  const part = (v: number | null, min: number) => Math.min(1, (v ?? 0) / min);
  const score = (d: Token) => part(d.liquidity_usd, l.min_liq) + part(d.buyers, l.min_buyers) + part(d.sellers, l.min_sellers);
  return [...tokens].sort((a, b) => score(b) - score(a));
}

export function App() {
  const [lang, setLang] = useSaved<Lang>("lang", /^zh/i.test(navigator.language) ? "zh" : "en", (v): v is Lang => v === "en" || v === "zh");
  const [stars, setStars] = useSaved<string[]>("watchlist", [], (v): v is string[] => Array.isArray(v) && v.every((a) => typeof a === "string" && /^0x[0-9a-f]{40}$/.test(a)));
  const [filters, setFilters] = useSaved("filters", START, isFilters);
  const [sorts, setSorts] = useState(FIRST);
  const [hover, setHover] = useState(false);
  const [away, setAway] = useState(false); // scrolled into the list
  const sheet = useRef<HTMLDialogElement>(null);
  const t = translate[lang], phone = useMedia("(max-width: 859px)"), wide = useMedia("(min-width: 1200px)");
  const [{ tab, open }, go] = useRoute();
  const data = useData(), { feed } = data, { record, failed: recordFailed } = useRecord(tab === "record");
  const [boosts, reloadBoosts] = useBoosts();
  const watch = useWatched(stars, feed), watched = watch.rows;
  const scroll = useRef<HTMLDivElement>(null);
  const sort = sorts[tab], limits = feed?.limits, rule = ruleOf(limits);

  useEffect(() => { document.documentElement.lang = lang === "zh" ? "zh-CN" : "en"; }, [lang]);
  useEffect(() => { scroll.current?.scrollTo(0, 0); }, [tab, sort]);
  const onStar = useCallback((a: string) => setStars((s) => (s.includes(a) ? s.filter((x) => x !== a) : [a, ...s])), [setStars]);
  // Moving between tokens replaces the history entry, so one Back always returns to the list.
  const onOpen = useCallback((a: string) => {
    const r = readRoute();
    go("/t/" + a, { tab: r.tab, inApp: r.open ? !!entry().inApp : true }, !!r.open);
  }, [go]);
  const onClose = useCallback(() => { if (entry().inApp) history.back(); else go(PATHS[readRoute().tab], {}, true); }, [go]);
  // Without the feature its address is just the home page.
  useEffect(() => { if (tab === "boosts" && !open && boosts === null) go(PATHS.real, {}, true); }, [tab, open, boosts, go]);
  const wasOpen = useRef<string | null>(null);
  useEffect(() => {
    if (!open && wasOpen.current) document.querySelector<HTMLElement>(`.c-token a[href^="/t/${wasOpen.current}"]`)?.focus({ preventScroll: true });
    wasOpen.current = open;
    if (!open) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape" && !document.querySelector("dialog[open]")) onClose(); };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, [open, onClose]);

  const setSort = (k: Key, dir?: 1 | -1) => setSorts((s) => ({ ...s, [tab]: [k, dir ?? (s[tab][0] === k ? -s[tab][1] : -1)] as Sort }));
  const all = feed?.tokens;
  const openRow = open ? all?.find((d) => d.address === open) ?? watched.find((d) => d.address === open) : undefined;
  const title = open ? openRow?.symbol ?? record?.items.find((d) => d.address === open)?.symbol : undefined;
  useEffect(() => { document.title = title ? title + " | Xscan" : "Xscan"; }, [title]);

  /* What the list shows */
  const feedTab = tab === "real" || tab === "new" ? tab : null;
  const active = feedTab ? filters[feedTab] : NONE;
  const flagged = useMemo(() => all?.filter((d) => d.flag), [all]);
  // With few flagged tokens the page also shows who is nearest to the limits.
  const nearRows = tab === "real" && all && limits && (flagged?.length ?? 0) < 12 ? all.filter((d) => canPass(d, limits) && passes(d, active)) : null;
  const near = !!nearRows && !flagged?.length;
  const source = tab === "watch" ? feed && watched : tab === "new" ? all : flagged;
  const view = tab === "real" ? "real" : "new";
  const cols = view === "real" ? REAL : NEW;
  const found = source?.filter((d) => passes(d, active));
  // A price change means nothing when nobody can trade: such tokens are not gainers.
  const gain = sort[1] === -1 && ["ch5", "ch1", "ch6", "ch24"].includes(sort[0]) ? sort[0] : null;
  const listed = gain ? found?.filter((d) => (d.liquidity_usd ?? 0) >= 1000) : found;
  const wanted = listed && arrange(listed, cols, view === "new" && sort[0] === "flaggedAgo" ? ["age", sort[1]] : sort);
  const items = record?.items;

  // While the pointer is on the list or the list is scrolled, rows keep their place and new ones wait: a row must not move under a click.
  const key = [tab, view, sort, JSON.stringify(active)].join(), last = useRef({ key: "", order: [] as string[] });
  let rows = wanted, waiting = 0;
  if ((hover || away || open) && wanted && last.current.key === key) {
    const by = new Map(listed?.map((d) => [d.address, d])), order = last.current.order;
    rows = order.flatMap((a) => by.get(a) ?? []);
    waiting = wanted.filter((d) => !order.includes(d.address)).length;
  }
  useEffect(() => { if (rows) last.current = { key, order: rows.map((d) => d.address) }; });

  const nearKey = JSON.stringify(active), nearLast = useRef({ key: "", order: [] as string[] });
  let nearShown = nearRows && limits ? byProgress(nearRows, limits).slice(0, 10) : null;
  if (nearRows && (hover || away || open) && nearLast.current.key === nearKey && nearLast.current.order.length) {
    const by = new Map(nearRows.map((d) => [d.address, d]));
    nearShown = nearLast.current.order.flatMap((a) => by.get(a) ?? []);
  }
  useEffect(() => { nearLast.current = { key: nearKey, order: nearShown?.map((d) => d.address) ?? [] }; });

  const setFilter = (f: Partial<Filters>) => feedTab && setFilters((s) => ({ ...s, [feedTab]: { ...s[feedTab], ...f } }));
  const hidden = feedTab && source && found ? source.length - found.length : 0;
  const quick = (k: Key, label: ReactNode, icon: "clock" | "bars" | "up", on = sort[0] === k && sort[1] === -1) => <button type="button" className={"quick q-" + k + (on ? " on" : "")} aria-pressed={on} onClick={() => setSort(k, -1)}><Icon name={icon} />{label}</button>;
  const link = (path: string) => ({ href: path + (MOCK ? location.search : ""), onClick: (e: MouseEvent) => { if (plainClick(e)) { e.preventDefault(); go(path); } } });

  const chips = <>
    <Chip label={t("fLiq")} value={active.liq} onChange={(liq) => setFilter({ liq })} options={[1000, 5000, 10000, 50000].map((v) => [v, "≥ $" + v / 1000 + "K"])} />
    <Chip label={t("fAge")} value={active.age} onChange={(age) => setFilter({ age })} options={[1, 3, 6, 12].map((v) => [v, "≤ " + t("h", { n: v })])} />
    <Chip label={t("fBuyers")} value={active.buyers} onChange={(buyers) => setFilter({ buyers })} options={[10, 40, 100, 300].map((v) => [v, "≥ " + v])} />
    {([["risky", "fRisky", "tRisky"], ["unchecked", "fUnchecked", "tUnchecked"]] as const).map(([k, name, tip]) => (
      <Tip key={k} text={t(tip)}><button type="button" className={"chip tog " + k + (active[k] ? " on" : "")} aria-pressed={active[k]} onClick={() => setFilter({ [k]: !active[k] })}>{t(name)}{active[k] && <Icon name="close" />}</button></Tip>
    ))}
  </>;
  const applied = Object.values(active).filter(Boolean).length;
  const sortName: Partial<Record<Key, Key>> = { age: "qNew", flaggedAgo: "qFlag", vol: "qVol" };
  const button = (label: Key, act: () => void) => <button type="button" className="btn" onClick={act}>{t(label)}</button>;
  let empty: ReactNode = null;
  if (tab === "record" ? !items : !rows) empty = (tab === "record" ? recordFailed : data.error) ? <Empty title={t("errH")}><p>{t("errP")}</p></Empty> : <Skeleton />;
  else if (tab === "record" ? !items?.length : !rows?.length) {
    if (tab === "record") empty = <How rule={rule} />;
    else if (tab === "watch") empty = watch.failed.length ? null : stars.length ? <Skeleton /> : <Empty title={t("noWatchH")}><p>{t("noWatchP")}</p>{button("seeAll", () => go(PATHS.new))}</Empty>;
    else if (hidden) empty = <Empty title={t("noFilterH")}><p>{t("filterP", { n: hidden })}</p>{button("showAll", () => setFilter(NONE))}</Empty>;
    else if (tab === "new") empty = <Empty title={t("noNewH")}><p>{t("noNewP")}</p></Empty>;
  }
  const seen = data.seen;
  const common = (a: string, i: number) => ({ n: i + 1, starred: stars.includes(a), onOpen, onStar });
  const langButton = <LangSwitch lang={lang} onChange={setLang} />;
  const okb = <span className="okb"><span>OKB</span> <b>{feed && has(feed.okb_usd) ? <Tick n={feed.okb_usd} v={"$" + feed.okb_usd.toFixed(2)} /> : feed ? t("noData") : "–"}</b></span>;
  const searchBox = <Search tokens={all} watched={watched} onOpen={onOpen} />;
  const nav = (
    <nav className={"nav" + (boosts ? " five" : "")} aria-label={t("views")}>
      {NAV.filter(([k]) => k !== "boosts" || boosts).map(([k, name, icon]) => (
        <a key={k} {...link(PATHS[k])} aria-current={k === tab ? "page" : undefined} data-tip={!wide && !phone ? t(name) : undefined}>
          <Icon name={icon} className={"h-" + k} /><span>{t(name)}</span>{k !== "record" && k !== "boosts" && feed && <b>{k === "real" ? flagged?.length : k === "new" ? all?.length : stars.length || ""}</b>}
        </a>
      ))}
    </nav>
  );
  const covered = !!open && phone, alive = all?.filter((d) => !isDead(d)) ?? [], followed = alive.length, busy = alive.filter((d) => d.wallets_complete === false).length;

  return (
    <LangContext value={lang}><BoostContext value={boosts ?? null}>
      {!phone && (
        <aside className="side">
          <a className="brand" {...link("/")} aria-label="Xscan"><Mark />{wide && <span>Xscan</span>}</a>
          {wide && searchBox}
          {nav}
          {wide && <>
            <section className="wl" aria-label={t("tabWatch")}>
              {stars.length ? <ul>{watched.map((d) => <li key={d.address}><button type="button" onClick={() => onOpen(d.address)}><Avatar d={d} /><span>{d.symbol || short(d.address)}</span><b className={d.change_1h ? trend(d.change_1h) : "flat"}>{fPct(d.change_1h)}</b></button></li>)}</ul> : <p>{t("watchHint")}</p>}
            </section>
            <footer>
              <div className="net">
                <div><XLayer /><span>X Layer</span><LiveStatus data={data} /></div>
                {okb}
                {busy > 3 && <Tip text={t("walletsBusy", { n: busy })} focusable className="busy"><i><u style={{ width: (1 - busy / Math.max(busy, followed)) * 100 + "%" }} /></i></Tip>}
              </div>
              <div className="foot">{langButton}<Channels />{MOCK && <span className="sample">{t("sample")}</span>}</div>
            </footer>
          </>}
        </aside>
      )}
      <div className="col">
        {!wide && (
          <header className="bar" inert={covered}>
            {phone && <a className="brand" {...link("/")} aria-label="Xscan"><Mark /></a>}
            {searchBox}
            {!phone && <><LiveStatus data={data} />{okb}</>}
            {MOCK && !phone && <span className="sample">{t("sample")}</span>}
            {langButton}
          </header>
        )}
        <div className="stage">
          <main className={"scroll" + (open ? " under" : "")} ref={scroll} inert={!!open} onScroll={(e) => setAway(e.currentTarget.scrollTop > 120)}>
            {phone && (tab === "record" || tab === "boosts") && <div className="ph-live"><LiveStatus data={data} />{okb}{MOCK && <span className="sample">{t("sample")}</span>}</div>}
            <h1 className="sr">{t(NAV.find(([k]) => k === tab)![1])}</h1>
            {tab === "boosts" ? boosts ? <BoostsPage onOpen={onOpen} reload={reloadBoosts} /> : <Skeleton /> : <>
            {tab !== "record" ? <Stats tokens={all} limits={limits} /> : !!record?.total && <Summary r={record} />}
            {tab !== "record" && (all && isRanked(all) ? feedTab && <Trending tokens={all} onOpen={onOpen} covered={!!open} /> : <Activity tokens={all} onOpen={onOpen}>{phone && okb}</Activity>)}
            {tab !== "record" && phone && (
              <div className="tools">
                {!near && <label className="quick pick"><span className="sr">{t("sortL")}</span><select value={sort[0]} onChange={(e) => setSort(e.target.value as Key, -1)}>
                  {cols.filter((c) => c[2]).map(([k]) => <option key={k} value={k}>{["ch5", "ch1", "ch6", "ch24"].includes(k) ? t("qGain") + " " + t(k) : t(sortName[k] ?? k)}</option>)}
                </select></label>}
                {feedTab && <button type="button" className={"quick flt" + (applied ? " set" : "")} onClick={() => { sheet.current?.showModal(); sheet.current?.querySelector("h2")?.focus(); }}><Icon name="filter" />{t("filtersB")}{applied > 0 && <b>{applied}</b>}</button>}
                <LiveStatus data={data} />{isRanked(all) && !MOCK && okb}{MOCK && <span className="sample">{t("sample")}</span>}
              </div>
            )}
            {tab !== "record" && !phone && (
              <div className="tools">
                {tab === "real" ? quick("flaggedAgo", t("qFlag"), "clock") : quick("age", t("qNew"), "clock", (sort[0] === "age" || sort[0] === "flaggedAgo") && sort[1] === -1)}
                {quick("vol", t("qVol"), "bars")}
                <span className={"quick seg" + (gain ? " on" : "")}>
                  <button type="button" aria-pressed={!!gain} onClick={() => setSort(gain ?? "ch1", -1)}><Icon name="up" />{t("qGain")}</button>
                  {(["ch5", "ch1", "ch6", "ch24"] as const).map((k) => <button type="button" key={k} aria-pressed={gain === k} onClick={() => setSort(k, -1)}>{t(k).toUpperCase()}</button>)}
                </span>
                {feedTab && <>
                  <i className="sep" />
                  {chips}
                </>}
                {rows && <span className="count">{waiting ? t("waiting", { n: waiting }) : t("shown", { n: rows.length, m: source?.length ?? 0 })}</span>}
              </div>
            )}
            {away && waiting > 0 && <div className="newpill"><button type="button" onClick={() => { setHover(false); scroll.current?.scrollTo(0, 0); }}><Icon name="up" />{t("newN", { n: waiting })}</button></div>}
            <div className="list" onPointerEnter={(e) => e.pointerType === "mouse" && setHover(true)} onPointerLeave={() => setHover(false)}>
              {tab === "record" ? !!items?.length && (
                <div role="table" className="table" data-view="record" aria-label={t("tabRecord")}>
                  <Head cols={RECORD} sort={sort} onSort={setSort} limits={rule} />
                  <div role="rowgroup">{arrange(items, RECORD, sort).map((d, i) => <RecordRow key={d.address} d={d} {...common(d.address, i)} />)}</div>
                </div>
              ) : !!rows?.length && (
                <div role="table" className="table" data-view={view} data-move={["ch5", "ch6", "ch24"].includes(sort[0]) ? sort[0] : "ch1"} aria-label={t(NAV.find(([k]) => k === tab)![1])}>
                  <Head cols={cols} sort={sort} onSort={setSort} limits={rule} />
                  <div role="rowgroup">{rows.map((d, i) => <FeedRow key={d.address} d={d} view={view} limits={limits} fresh={!!d.flag && !!seen && !seen.has(d.address) && now() - d.flag.at < 600} {...common(d.address, i)} />)}</div>
                </div>
              )}
              {empty}
              {nearShown && (near || nearShown.length > 0) && <>
                <section className={"near" + (near ? " first" : "")}><h2>{t(near ? "closeH" : "nearH")}</h2><p>{t(near ? "closeP" : "nearP", rule)}</p>{!nearShown.length && near && button("seeAll", () => go(PATHS.new))}</section>
                {nearShown.length > 0 && (
                  <div role="table" className="table" data-view="new" data-move="ch1" aria-label={t("nearH")}>
                    <Head cols={NEW} sort={["token", -1]} onSort={(k) => { setSorts((s) => ({ ...s, new: [k, -1] })); go(PATHS.new); }} limits={rule} />
                    <div role="rowgroup">{nearShown.map((d, i) => <FeedRow key={d.address} d={d} view="new" limits={limits} fresh={false} {...common(d.address, i)} />)}</div>
                  </div>
                )}
              </>}
              {tab === "watch" && watch.failed.length > 0 && (
                <section className="fail">
                  <h2>{t("failH")}</h2>
                  <ul>{watch.failed.map(([a, why]) => <li key={a}><button type="button" className="addr" onClick={() => onOpen(a)}>{short(a)}</button><span>{t(why === "missing" ? "failMissing" : "failError")}</span><button type="button" onClick={() => onStar(a)}>{t("drop")}</button></li>)}</ul>
                  <button type="button" className="btn" onClick={watch.retry}>{t("retry")}</button>
                </section>
              )}
              {hidden > 0 && !!rows?.length && <p className="more">{t("hidden", { n: hidden })} <button type="button" onClick={() => setFilter(NONE)}>{t("showAll")}</button></p>}
            </div>
            </>}
            {!wide && <Channels />}
          </main>
          {open && <div className="detail" key={open}><Detail address={open} row={openRow} limits={limits} rule={rule} version={data.version} starred={stars.includes(open)} onStar={onStar} onClose={onClose} onGo={go} onBoosted={reloadBoosts} /></div>}
        </div>
        {phone && (
          <dialog className="sheet" ref={sheet} aria-label={t("filtersH")} onClick={(e) => { if (e.target === e.currentTarget) e.currentTarget.close(); }}>
            <div><h2 tabIndex={-1}>{t("filtersH")}</h2>{chips}<button type="button" className="btn" onClick={() => sheet.current?.close()}>{t("showN", { n: (near ? nearShown?.length : listed?.length) ?? 0 })}</button></div>
          </dialog>
        )}
        {phone && <div className="tabbar" inert={covered}>{nav}</div>}
      </div>
      <TipLayer />
    </BoostContext></LangContext>
  );
}
