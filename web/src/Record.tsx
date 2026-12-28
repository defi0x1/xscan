import { type CSSProperties, memo } from "react";
import { now, type RecordItem, type TrackRecord, useClock } from "./api";
import { dayClock, fAge, fRate, fUsd, fX, has, trend } from "./format";
import { type RowProps, Row, TokenCell } from "./List";
import { type Key, useT } from "./text";

/** Position of a multiple on the log scale 0.05x to 20x; 1x is the middle. */
const pos = (x: number) => Math.max(0, Math.min(1, (Math.log10(Math.max(x, 1e-9)) + 1.3) / 2.6)) * 100;
export const RecordRow = memo(function RecordRow({ d, ...row }: { d: RecordItem } & RowProps) {
  const t = useT(), final = d.x_24h != null, end = final ? d.x_24h : d.now_x;
  const due = useClock(() => t("due", { t: fAge(d.at + 86400 - now(), t) }));
  let span: CSSProperties | undefined;
  if (has(end) && has(d.peak_x)) { const a = pos(end), b = pos(d.peak_x); span = { left: Math.min(a, b) + "%", width: Math.abs(a - b) + "%" }; }
  return (
    <Row d={d} {...row}>
      <TokenCell d={d} />
      <div role="cell" className="at">{dayClock(d.at)}</div>
      <div role="cell" className="mcf">{fUsd(d.mcap_usd)}</div>
      <div role="cell" className="pk" data-l={t("peakH")}>{fX(d.peak_x)}</div>
      <div role="cell" className="now">{final ? "" : fX(d.now_x)}</div>
      <div role="cell" className={"x24 " + (final ? trend(d.x_24h, 1) : "wait")}>{final ? fX(d.x_24h) : due}</div>
      <div role="cell" className="path" aria-label={t("pathLabel", { p: fX(d.peak_x), e: fX(end) })}>
        <div className="axis">
          {span && <i className="span" style={span} />}
          {has(d.peak_x) && <i className="peak" style={{ left: pos(d.peak_x) + "%" }} />}
          {has(end) && <i className={"end " + trend(end, 1)} style={{ left: pos(end) + "%" }} />}
        </div>
      </div>
    </Row>
  );
});

/** Upper bound of each bucket. The first one is the server's own rule for "lost over 90%": 0.1x and below. */
const BUCKETS: [string, (x: number) => boolean][] = [
  ["≤0.1x", (x) => x <= 0.1], ["0.1–0.5x", (x) => x > 0.1 && x < 0.5], ["0.5–1x", (x) => x >= 0.5 && x < 1],
  ["1–2x", (x) => x >= 1 && x < 2], ["2–5x", (x) => x >= 2 && x < 5], ["≥5x", (x) => x >= 5],
];
function Distribution({ r }: { r: TrackRecord }) {
  const t = useT(), results = r.items.flatMap((d) => d.x_24h ?? []);
  const counts = BUCKETS.map(([, test]) => results.filter(test).length), top = Math.max(1, ...counts);
  return (
    <figure className="dist">
      <figcaption><h2>{t("distH")}</h2><p>{t("distP")}</p></figcaption>
      <ul>{BUCKETS.map(([name], i) => (
        <li key={name} aria-label={t("distL", { n: counts[i]!, r: name })}><b>{counts[i]}</b><i className={i < 3 ? "down" : "up"} style={{ height: (counts[i]! / top) * 100 + "%" }} /><span>{name}</span></li>
      ))}</ul>
    </figure>
  );
}
export function Summary({ r }: { r: TrackRecord }) {
  const t = useT(), first = Math.min(...r.items.map((d) => d.at));
  const wait = useClock(() => fAge(first + 86400 - now(), t));
  const figures: [Key, string][] = [["r2x", fRate(r.reached_2x)], ["rPeak", fX(r.median_peak_x)], ["r24", fX(r.median_24h_x)], ["r90", fRate(r.lost_90)]];
  return (
    <section className="sum">
      <div>
        <dl>{figures.map(([k, v]) => <div key={k}><dt>{t(k)}{r.final_count > 0 && (k === "r2x" || k === "r90") && <span> {t("ofFinal", { n: r.final_count })}</span>}</dt><dd>{v}</dd></div>)}</dl>
        <p>{r.final_count ? t("recNote", { n: r.final_count, m: r.total }) : t("recWait", { m: r.total, t: wait })}</p>
      </div>
      {r.final_count > 0 && <Distribution r={r} />}
    </section>
  );
}
export function How({ rule }: { rule: Record<string, string | number> | undefined }) {
  const t = useT();
  const steps: [Key, Key][] = [["how1H", "how1P"], ["how2H", "how2P"], ["how3H", "how3P"]];
  return <ol className="how">{steps.map(([h, p]) => <li key={h}><h3>{t(h)}</h3><p>{t(p, rule)}</p></li>)}</ol>;
}

