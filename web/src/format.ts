import type { T } from "./text";

export type Num = number | null | undefined;
export const DASH = "–";
const SUBS = "₀₁₂₃₄₅₆₇₈₉";
export const has = (n: Num): n is number => typeof n === "number" && Number.isFinite(n);

/** 0.000002714 becomes 0.0₅2714: the small digit counts the zeros after the point. */
export function fPrice(p: number): string {
  if (p <= 0) return "0";
  if (p >= 1000) return p.toLocaleString("en-US", { maximumFractionDigits: 0 });
  if (p >= 1) return p.toFixed(p >= 100 ? 2 : 3);
  let zeros = -Math.floor(Math.log10(p)) - 1;
  let digits = Math.round(p * 10 ** (zeros + 4));
  if (digits >= 10000) { digits = 1000; zeros--; }
  if (zeros < 0) return "1.000";
  return zeros < 3 ? "0." + "0".repeat(zeros) + digits : "0.0" + [...String(zeros)].map((c) => SUBS[+c]).join("") + digits;
}
export const usdPrice = (p: Num) => (has(p) ? "$" + fPrice(p) : DASH);

export function fUsd(n: Num): string {
  if (!has(n)) return DASH;
  for (const [size, unit] of [[1e9, "B"], [1e6, "M"], [1e3, "K"]] as const) {
    if (n >= size * 0.9995) { const v = n / size; return "$" + (v < 9.995 ? v.toFixed(2) : v < 99.95 ? v.toFixed(1) : Math.round(v)) + unit; }
  }
  return n > 0 && n < 0.01 ? "<$0.01" : "$" + (n > 0 && n < 1 ? n.toFixed(2) : Math.round(n));
}
export const fNum = (n: Num) => (has(n) ? n.toLocaleString("en-US") : DASH);
export function fPct(n: Num): string {
  if (!has(n)) return DASH;
  const a = Math.abs(n), s = a >= 1e6 ? ">999K" : a >= 1000 ? (a / 1000).toFixed(a >= 1e4 ? 0 : 1) + "K" : a.toFixed(a >= 100 ? 0 : 1);
  return (Number(s) === 0 ? "" : n > 0 ? "+" : "−") + s + "%";
}
export const fShare = (n: number) => (n >= 10 || Number.isInteger(n) ? Math.round(n) : n.toFixed(1)) + "%";
export const fRate = (n: Num) => (has(n) ? Math.round(n * 100) + "%" : DASH);
export const fX = (n: Num) => (!has(n) ? DASH : n <= 0 ? "0x" : n < 0.01 ? "<0.01x" : (n < 10 ? n.toFixed(2) : n < 100 ? n.toFixed(1) : fNum(Math.round(n))) + "x");
export function fAge(secs: number, t: T): string {
  const s = Math.max(0, Math.floor(secs));
  return s < 60 ? t("s", { n: s }) : s < 3600 ? t("m", { n: Math.floor(s / 60) }) : s < 172800 ? t("h", { n: Math.floor(s / 3600) }) : t("d", { n: Math.floor(s / 86400) });
}
/** Two units, for a tooltip: "1h 12m". */
export function fLong(secs: number, t: T): string {
  const s = Math.max(0, Math.floor(secs));
  return s < 3600 ? fAge(s, t) : t("h", { n: Math.floor(s / 3600) }) + " " + t("m", { n: Math.floor((s % 3600) / 60) });
}
export const short = (a: string) => (a.length > 12 ? a.slice(0, 6) + "…" + a.slice(-4) : a);
const two = (n: number) => String(n).padStart(2, "0");
export function clock(secs: number, seconds = false): string {
  const d = new Date(secs * 1000);
  return two(d.getHours()) + ":" + two(d.getMinutes()) + (seconds ? ":" + two(d.getSeconds()) : "");
}
export function dayClock(secs: number): string {
  const d = new Date(secs * 1000);
  return two(d.getMonth() + 1) + "-" + two(d.getDate()) + " " + clock(secs);
}
/** Class for a value that is up or down against `mid`. */
export const trend = (n: Num, mid = 0) => (!has(n) || n.toFixed(2) === mid.toFixed(2) ? "" : n > mid ? "up" : "down");
