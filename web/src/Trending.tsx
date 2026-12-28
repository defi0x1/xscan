import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Token } from "./api";
import { BoostContext, Bolt, useGold } from "./Boost";
import { fPct, short, trend } from "./format";
import { useT } from "./text";
import { Avatar, calm, Icon, Tip } from "./ui";
import "./trending.css";

/** False on a server that does not rank tokens yet. */
export const isRanked = (tokens: Token[] | undefined) => !!tokens?.some((d) => d.trending_rank !== undefined);

function Entry({ d, onOpen }: { d: Token; onOpen: (a: string) => void }) {
  const t = useT(), gold = useGold(d.boosts);
  return (
    <li data-a={d.address}><button type="button" onClick={() => onOpen(d.address)}>
      <span className="t-r">#{d.trending_rank}</span><Avatar d={d} /><b className={gold}>{d.symbol || short(d.address)}</b>{d.flag && <Icon name="flag" className="flag" />}
      <span className={"t-c " + (trend(d.change_1h) || "flat")} aria-label={t("ch1") + " " + fPct(d.change_1h)}>{fPct(d.change_1h)}</span><Bolt n={d.boosts} />
    </button></li>
  );
}

export function Trending({ tokens, onOpen, covered }: { tokens: Token[]; /** A token page lies over the list: changes wait until the user is back to see them. */ covered: boolean; onOpen: (a: string) => void; }) {
  const t = useT(), boosts = useContext(BoostContext), box = useRef<HTMLUListElement>(null);
  const ranked = tokens.filter((d) => d.trending_rank != null).sort((a, b) => a.trending_rank! - b.trending_rank!);
  // An entry must not slide away under the pointer: the places wait until it leaves.
  const [over, setOver] = useState(false), hold = (over || covered) && tokens.length > 0, last = useRef<string[]>([]);
  const by = new Map(ranked.map((d) => [d.address, d]));
  const shown = hold && last.current.length ? last.current.flatMap((a) => by.get(a) ?? []) : ranked;
  useEffect(() => { last.current = shown.map((d) => d.address); });

  // Entries glide from their old place to the new one.
  const places = useRef(new Map<string, number>()), order = shown.map((d) => d.address).join();
  useLayoutEffect(() => {
    const next = new Map<string, number>();
    for (const li of box.current?.children ?? []) {
      const el = li as HTMLElement, a = el.dataset.a!, x = el.offsetLeft, old = places.current.get(a);
      next.set(a, x);
      if (calm.matches || !places.current.size) continue;
      if (old == null) el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 400 });
      else if (Math.abs(old - x) > 1) el.animate([{ transform: `translateX(${old - x}px)` }, { transform: "none" }], { duration: 650, easing: "cubic-bezier(.2,.8,.2,1)" });
    }
    places.current = next;
  }, [order]);

  const [ends, setEnds] = useState({ left: false, right: false });
  const look = () => { const el = box.current; if (el) { const left = el.scrollLeft > 4, right = el.scrollLeft + el.clientWidth < el.scrollWidth - 4; setEnds((e) => (e.left === left && e.right === right ? e : { left, right })); } };
  useEffect(() => { look(); addEventListener("resize", look); return () => removeEventListener("resize", look); }, [order]);
  const move = (side: number) => box.current?.scrollBy({ left: side * box.current.clientWidth * 0.7, behavior: calm.matches ? "auto" : "smooth" });
  const arrow = (side: -1 | 1, on: boolean) => on && <button type="button" className={"t-a " + (side < 0 ? "lt-a" : "rt-a")} onClick={() => move(side)} aria-label={t(side < 0 ? "trPrev" : "trNext")}><Icon name="back" /></button>;
  return (
    <section className="trending" aria-label={t("trH")}>
      <Tip text={t("trTip") + (boosts ? " " + t("trTipB") : "")} focusable className="t-h"><Icon name="up" />{t("trH")}</Tip>
      {shown.length ? (
        <div className="t-w">
          {arrow(-1, ends.left)}
          <ul ref={box} onScroll={look} onPointerEnter={(e) => e.pointerType === "mouse" && setOver(true)} onPointerLeave={() => setOver(false)}>{shown.map((d) => <Entry key={d.address} d={d} onOpen={onOpen} />)}</ul>
          {arrow(1, ends.right)}
        </div>
      ) : <span className="t-none">{t("actNone")}</span>}
    </section>
  );
}
