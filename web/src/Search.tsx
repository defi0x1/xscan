import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { type Token, usePolled } from "./api";
import { Bolt } from "./Boost";
import { fPct, fUsd, short, trend, usdPrice } from "./format";
import { useSaved } from "./route";
import { useT } from "./text";
import { Avatar, Icon } from "./ui";
import "./search.css";

type Recent = Pick<Token, "address" | "symbol">;
const address = /^0x[0-9a-f]{40}$/;
const valid = (v: unknown): v is Recent[] => Array.isArray(v) && v.length <= 5 &&
  v.every(x => x && typeof x.address === "string" && address.test(x.address) && typeof x.symbol === "string");

function rank(d: Token, q: string) {
  const s = d.symbol.toLowerCase(), n = d.name.toLowerCase();
  if (d.address === q) return 0;
  if (s === q || n === q) return 1;
  if (s.startsWith(q)) return 2;
  if (n.startsWith(q)) return 3;
  if (s.includes(q) || n.includes(q) || (q.length >= 4 && d.address.includes(q))) return 4;
  return 5;
}

export function Search({ tokens, watched, onOpen }: { tokens?: Token[]; watched: Token[]; onOpen: (a: string) => void }) {
  const t = useT(), dialog = useRef<HTMLDialogElement>(null), input = useRef<HTMLInputElement>(null);
  const [recent, save] = useSaved<Recent[]>("recent", [], valid);
  const [value, setValue] = useState(""), [selected, select] = useState("");
  const [visible, setVisible] = useState(false);
  const q = value.trim().toLowerCase();
  const known = new Map((visible ? [...watched, ...(tokens ?? [])] : []).map(d => [d.address, d]));
  const lookup = visible && address.test(q) && !known.has(q);
  const remote = usePolled<Token>(lookup ? "/tokens/" + q : null, 0);
  const rows = !visible ? [] : lookup ? (remote.value ? [remote.value] : []) : (q ? [...known.values()] : tokens ?? [])
    .filter(d => q ? rank(d, q) < 5 : (d.liquidity_usd ?? 0) >= 1000 && (d.volume_usd ?? 0) > 0)
    .sort((a,b) => (q ? rank(a,q) - rank(b,q) : 0) || (b.volume_usd ?? 0) - (a.volume_usd ?? 0) || a.address.localeCompare(b.address))
    .slice(0, q ? 50 : 8);
  // An address Xscan does not follow can still be opened: its page loads the history.
  const paste = lookup && !remote.value ? { address: q, symbol: "" } : null;
  const index = Math.max(0, rows.findIndex(d => d.address === selected));
  const show = () => { setVisible(true); dialog.current?.showModal(); input.current?.focus(); };
  const open = ({address, symbol}: Recent) => {
    save(old => [{address, symbol}, ...old.filter(x => x.address !== address)].slice(0,5));
    dialog.current?.close();
    onOpen(address);
  };
  useEffect(() => {
    const shortcut = (e: KeyboardEvent) => {
      if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey || e.isComposing || document.querySelector("dialog[open]") ||
          (e.target instanceof Element && e.target.closest("input,select,textarea,[contenteditable]"))) return;
      e.preventDefault();
      show();
    };
    const back = () => dialog.current?.close();
    window.addEventListener("keydown", shortcut);
    window.addEventListener("popstate", back);
    return () => { window.removeEventListener("keydown", shortcut); window.removeEventListener("popstate", back); };
  }, []);
  useEffect(() => { dialog.current?.querySelector(".xs-results")?.scrollTo(0,0); }, [q, visible]);
  return <>
    <button className="search" type="button" aria-haspopup="dialog" aria-keyshortcuts="/" onClick={show}>
      <Icon name="search" /><span>{t("search")}</span><kbd>/</kbd>
    </button>
    {createPortal(<dialog ref={dialog} className="xs-search" aria-label={t("search")}
      onClose={() => { setVisible(false); setValue(""); select(""); }}
      onKeyDown={e => { if (e.key === "Escape" && !e.nativeEvent.isComposing) { e.preventDefault(); e.stopPropagation(); e.currentTarget.close(); } }}
      onClick={e => { if (e.target === e.currentTarget) e.currentTarget.close(); }}>
      <div className="xs-box">
        <div className="xs-query">
          <Icon name="search" />
          <input ref={input} type="text" role="combobox" aria-label={t("searchL")} aria-expanded="true"
            aria-controls="xs-list" aria-autocomplete="list" aria-activedescendant={rows[index] || paste ? "xs-hit-"+index : undefined}
            autoComplete="off" autoCapitalize="off" spellCheck={false} maxLength={96}
            placeholder={t("searchL")} value={value} onChange={e => { setValue(e.target.value); select(""); }}
            onKeyDown={e => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Enter" && paste) { e.preventDefault(); open(paste); }
              if (!rows.length) return;
              if (e.key === "Enter") { e.preventDefault(); open(rows[index]!); }
              if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
              e.preventDefault();
              const next = (index + (e.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length;
              select(rows[next]!.address);
              document.getElementById("xs-hit-"+next)?.scrollIntoView({block:"nearest"});
            }} />
          {value && <button aria-label={t("xsClear")} onClick={() => { setValue(""); select(""); input.current?.focus(); }}><Icon name="close" /></button>}
          <button className="xs-exit" aria-label={t("xsClose")} onClick={() => dialog.current?.close()}><kbd>Esc</kbd><Icon name="close" /></button>
        </div>
        {!q && recent.length > 0 && <section className="xs-last">
          <div><strong>{t("xsRecent")}</strong><button onClick={() => save([])}>{t("xsClear")}</button></div>
          <div>{recent.map(x => <button key={x.address} title={x.address} onClick={() => open(x)}>
            <Avatar d={known.get(x.address) ?? x} /><span>{x.symbol || short(x.address)}</span>
          </button>)}</div>
        </section>}
        <div className="xs-heading"><strong>{q ? t("xsResults") : t("qVol")}</strong><span>X Layer</span></div>
        <div className="xs-results" id="xs-list" role="listbox" aria-label={t("search")}>
          {rows.map((d,i) => <div key={d.address} id={"xs-hit-"+i} role="option" aria-selected={index===i}
            className="xs-hit" onClick={() => open(d)} onMouseMove={() => select(d.address)}>
            <Avatar d={d} />
            <div className="xs-name">
              <div><b>{d.symbol || short(d.address)}</b>{d.quote_symbol && <small>/{d.quote_symbol}</small>}{d.flag && <Icon name="flag" className="flag" />}<Bolt n={d.boosts} /></div>
              <span title={d.address}>{short(d.address)} · {d.name || d.dex}</span>
            </div>
            <div className="xs-vol"><b>{fUsd(d.volume_usd)}</b><span>{t("vol")}</span></div>
            <div><b>{fUsd(d.liquidity_usd)}</b><span>{t("liqS")}</span></div>
            <div><b>{!d.swaps ? "–" : usdPrice(d.price_usd)}</b><span>{d.archived ? t("archived") : <>5m <em className={trend(d.change_5m)}>{fPct(d.change_5m)}</em></>}</span></div>
          </div>)}
          {paste && <div id="xs-hit-0" role="option" aria-selected="true" className="xs-hit xs-paste" onClick={() => open(paste)}>
            <Avatar d={paste} /><div className="xs-name"><div><b>{t("xsOpenA", { a: short(q) })}</b></div><span>{t("xsOpenP")}</span></div>
          </div>}
        </div>
        {!rows.length && !paste && <div className="xs-empty" role="status">
          {!tokens ? t("loadingT") :
            q ? <><b>{t("noMatchH",{q:value.trim()})}</b><p>{t("noMatchP")}</p></> : t("noData")}
        </div>}
        <div className="xs-foot"><kbd>↑</kbd><kbd>↓</kbd>{t("xsNavigate")}<kbd>↵</kbd>{t("xsOpen")}<span>{t("xsScope")}</span></div>
      </div>
    </dialog>, document.body)}
  </>;
}
