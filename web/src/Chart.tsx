import { CandlestickSeries, createChart, HistogramSeries, type IChartApi, type ISeriesApi, type Time, type UTCTimestamp } from "lightweight-charts";
import { useEffect, useRef } from "react";
import { type Candle, type Flag, now } from "./api";
import { clock, dayClock, fPrice } from "./format";
import { useT } from "./text";
import { Icon } from "./ui";

const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
interface Parts { chart: IChartApi; candles: ISeriesApi<"Candlestick">; volume: ISeriesApi<"Histogram"> }

/** Give it a new key per token and candle size: it then starts at the newest candles. */
export default function Chart({ bars, flag, marked, range }: { /** Visible seconds up to now; 0 shows everything. */ range: number; bars: Candle[]; flag: Flag | null; /** Start of the candle that holds the flag, if there is one. */ marked: number | undefined }) {
  const box = useRef<HTMLDivElement>(null), parts = useRef<Parts>(null), t = useT(), priceName = t("flagPrice"), mark = useRef<HTMLDivElement>(null);
  const flagPrice = flag?.price_usd;
  useEffect(() => {
    const up = css("--up"), down = css("--down"), grey = css("--low"), edge = css("--edge");
    const chart = createChart(box.current!, {
      autoSize: true,
      // The built-in logo adds a <style> tag that the CSP blocks. The text link next to the chart is the attribution.
      layout: { background: { color: css("--panel") }, textColor: css("--mid"), fontFamily: getComputedStyle(document.body).fontFamily, fontSize: 11, attributionLogo: false },
      grid: { vertLines: { visible: false }, horzLines: { color: css("--line") } },
      crosshair: { vertLine: { color: grey, labelBackgroundColor: edge }, horzLine: { color: grey, labelBackgroundColor: edge } },
      rightPriceScale: { borderVisible: false, scaleMargins: { top: 0.16, bottom: 0.24 } },
      timeScale: { borderVisible: false, timeVisible: true, secondsVisible: false, maxBarSpacing: 120, tickMarkFormatter: (s: Time) => clock(s as number) },
      localization: { timeFormatter: (s: Time) => dayClock(s as number) },
      handleScroll: { vertTouchDrag: false },
    });
    const candles = chart.addSeries(CandlestickSeries, { upColor: up, downColor: down, wickUpColor: up, wickDownColor: down, borderVisible: false, priceLineVisible: false });
    const volume = chart.addSeries(HistogramSeries, { priceScaleId: "vol", priceFormat: { type: "volume" }, lastValueVisible: false, priceLineVisible: false });
    chart.priceScale("vol").applyOptions({ scaleMargins: { top: 0.84, bottom: 0 } });
    parts.current = { chart, candles, volume };
    return () => { parts.current = null; chart.remove(); };
  }, []);
  useEffect(() => {
    const p = parts.current, last = bars.at(-1);
    if (!p || !last) return;
    const up = css("--up") + "66", down = css("--down") + "66";
    const step = 10 ** Math.max(-18, Math.min(-2, Math.floor(Math.log10(last.close || 1)) - 3));
    p.candles.applyOptions({ priceFormat: { type: "custom", formatter: (p: number) => (p < step ? "" : fPrice(p)), minMove: step } });
    p.candles.setData(bars.map((b) => ({ ...b, time: b.time as UTCTimestamp })));
    p.volume.setData(bars.map((b) => ({ time: b.time as UTCTimestamp, value: b.volume, color: b.close >= b.open ? up : down })));
  }, [bars]);
  // Keep the chosen period in view until the user drags or zooms. A period without enough candles shows them all: never blank space.
  const moved = useRef(false);
  useEffect(() => { moved.current = false; }, [range]);
  useEffect(() => {
    const p = parts.current;
    if (!p || !bars.length || moved.current) return;
    const scale = p.chart.timeScale(), first = range ? bars.findIndex((b) => b.time >= now() - range) : 0;
    if (first > 0 && bars.length - first > 1) scale.setVisibleLogicalRange({ from: first - 0.5, to: bars.length }); else scale.fitContent();
  }, [bars, range]);
  useEffect(() => {
    const el = box.current!, stop = () => { moved.current = true; };
    el.addEventListener("wheel", stop, { passive: true }); el.addEventListener("pointerdown", stop);
    return () => { el.removeEventListener("wheel", stop); el.removeEventListener("pointerdown", stop); };
  }, []);
  useEffect(() => {
    const p = parts.current;
    if (!p || flagPrice == null) return;
    const line = p.candles.createPriceLine({ price: flagPrice, color: css("--flag"), lineWidth: 1, lineStyle: 2, axisLabelVisible: true, axisLabelColor: css("--flag"), axisLabelTextColor: css("--ink"), title: priceName });
    return () => { if (parts.current) p.candles.removePriceLine(line); };
  }, [flagPrice, priceName]);
  // The flag is a thin line over the whole height with its name at the top, clear of the candles.
  useEffect(() => {
    const p = parts.current, el = mark.current;
    if (!p || !el || marked == null) return;
    const scale = p.chart.timeScale();
    const place = () => {
      const x = scale.timeToCoordinate(marked as UTCTimestamp), width = scale.width();
      el.hidden = x == null || x < 0 || x > width;
      if (x != null) { el.style.left = x + "px"; el.style.bottom = scale.height() + "px"; el.classList.toggle("flip", x > width - 90); }
    };
    // The chart lays out after the data is set.
    const frame = requestAnimationFrame(place);
    scale.subscribeVisibleLogicalRangeChange(place); scale.subscribeSizeChange(place);
    return () => { cancelAnimationFrame(frame); if (parts.current) { scale.unsubscribeVisibleLogicalRangeChange(place); scale.unsubscribeSizeChange(place); } };
  }, [bars, marked]);
  return <><div className="d-canvas" ref={box} />{marked != null && <div className="d-mark" ref={mark} hidden><span><Icon name="flag" className="flag" />{t("flagMark")}</span></div>}</>;
}
