// @ts-nocheck
/* Generated sample data for ?mock=1, with &state=empty | late | down | error for the other states.
   Not type-checked on purpose: it only stands in for the server, and Api below is what the app sees. */
import { type Api, NotFound } from "./api";

const PARAMS = new URLSearchParams(location.search);
export const mock: Api = (() => {
  let seed = 7; const rnd = () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 4294967296; }, pick = (a) => a[Math.floor(rnd() * a.length)], hex = (n) => Array.from({ length: n }, () => Math.floor(rnd() * 16).toString(16)).join('');
  const state = PARAMS.get('state'), sec = () => Math.floor(Date.now() / 1000), LIM = { min_liq: 10000, min_buyers: 40, min_sellers: 10, max_age_h: 6 };
  const NAMES = [['PANFISH', 'Pan Fish'], ['夜宵', '夜宵摊'], ['NAPKIN', 'Napkin Math'], ['摸鱼', '摸鱼大队'], ['CRUMB', 'Last Crumb'], ['GRAVEL', 'Gravel Dog'], ['锦鲤王', '锦鲤王'], ['MOTH', 'Moth to Lamp'], ['SOCKS', 'Wet Socks Club'], ['躺平', '躺平研究所'], ['BRINE', 'Brine Time'], ['KETTLE', 'Angry Kettle'], ['小卖部', '村口小卖部'], ['TURNIP', 'Turnip Exchange'], ['WOBBLE', 'Wobble'], ['LATE', 'Fashionably Late'], ['辣条', '辣条自由'], ['PIGEON', 'Pigeon Post'], ['DUNK', 'Dunk Tank'], ['OXLAMP', 'Ox Lamp'], ['大橘', '大橘为重'], ['SPOONS', 'Too Many Spoons'], ['FERRY', 'Night Ferry'], ['MARBLE', 'Marble Run'], ['<b>HTML</b>', '<img src=x onerror=alert(1)>'], ['早八', '早八人'], ['CLOD', 'Clod'], ['TOLLBOOTH', 'The Extremely Long Tollbooth Coin'], ['QUILT', 'Quilt'], ['发财树', '办公室发财树'], ['NOODL', 'Noodl'], ['SHED', 'Shed Fund'], ['BARGE', 'Barge'], ['土豆', '土豆王国'], ['HICCUP', 'Hiccup'], ['PLINTH', 'Plinth'], ['熬夜', '熬夜冠军'], ['GOURD', 'Gourd Season'], ['VELCRO', 'Velcro'], ['LANTERN', 'Paper Lantern']];
  const DEX = ['Uniswap V3', 'Uniswap V4', 'PotatoSwap', 'Uniswap V2'];
  let used = 0; const tokens = [];
  const wallet = () => '0x' + hex(40);
  function risk(o) { const okx = rnd() < 0.35; return { honeypot: false, cannot_buy: false, cannot_sell_all: false, mintable: false, verified: true, buy_tax_pct: 0, sell_tax_pct: 0, top10_pct: okx ? 12 + rnd() * 30 : null, dev_pct: okx ? rnd() * 6 : null, dev_rug_count: okx ? 0 : null, rwa: okx ? false : null, ...o }; }
  /** kind: real, noise, dead, trap (honeypot), counting, blank (nothing known yet) */
  function make(ageMin, kind, r) {
    const [symbol, name] = NAMES[used++ % NAMES.length], real = kind === 'real' || kind === 'dead', at = sec() - Math.round(ageMin * 60), supply = 1e9, m0 = real ? 14000 + rnd() * 26000 : 3000 + rnd() * 9000;
    const k = { address: wallet(), symbol, name, dex: pick(DEX), first_liq_at: at, status: 'watching', kind, supply, mins: [], trades: [], swaps: 0, buys: 0, quote: pick(['OKB', 'OKB', 'OKB', 'USDT0']), vol: 0, buyers: 0, sellers: 0, liq: real ? 11000 + rnd() * 30000 : 300 + rnd() * 5200, risk: r === undefined ? risk() : r, flag: null, speed: real ? 0.5 + rnd() : 0.04 + rnd() * 0.12, drift: real ? 0.012 * (rnd() - 0.32) : -0.002 };
    k.price = m0 / supply; tokens.unshift(k);
    const flagMin = Math.min(ageMin * 0.6, 18 + rnd() * 50), total = Math.ceil(ageMin);
    for (let i = 0; i < total; i++) {
      const time = Math.floor((at + i * 60) / 60) * 60, hot = Math.exp(-i / 160), n = real ? Math.round((2 + rnd() * 9) * k.speed * (0.25 + hot)) : rnd() < k.speed * (0.4 + hot) * 2 ? 1 + Math.floor(rnd() * 2) : 0;
      if (kind === 'dead' && i > total * 0.8) { if (k.liq > 1000) { k.liq = 40 + rnd() * 200; step(k, time, 3, -0.9); } continue; }
      step(k, time, n, real ? k.drift * hot + (i < 25 ? 0.025 : 0) : k.drift);
      if (real && !k.flag && i >= flagMin) { k.buyers = Math.max(k.buyers, 41); k.sellers = Math.max(k.sellers, 12); flag(k, time + 30); }
    }
    if (kind === 'counting') k.part = true; if (kind === 'trap') { k.sellers = 0; k.buyers = 26 + Math.floor(rnd() * 40); k.liq = 14200; k.status = 'blocked'; }
    if (!real && ageMin > 360 && k.status === 'watching') k.status = 'expired';
    return k;
  }
  function flag(k, at) { k.flag = { at, price_usd: k.price, mcap_usd: k.price * k.supply, peak: k.price }; k.status = 'flagged'; }
  function step(k, time, n, drift) {
    if (!n) return; let last = k.mins[k.mins.length - 1];
    if (!last || last.time !== time) k.mins.push((last = { time, open: k.price, high: k.price, low: k.price, close: k.price, volume: 0 }));
    for (let i = 0; i < n; i++) {
      const buy = k.kind === 'trap' || rnd() < 0.56 + drift * 3, usd = 6 + rnd() ** 3 * k.liq * 0.03;
      k.price *= Math.max(0.05, 1 + drift / n + (buy ? 1 : -1) * rnd() * (k.liq > 8000 ? 0.028 : 0.07) - (k.liq > 8000 ? 0.0016 : 0.004)); last.high = Math.max(last.high, k.price); last.low = Math.min(last.low, k.price); last.close = k.price; last.volume += usd;
      k.swaps++; if (buy) k.buys++; k.vol += usd; if (rnd() < (buy ? 0.62 : 0.55)) k[buy ? 'buyers' : 'sellers']++;
      k.trades.unshift({ at: Math.min(sec(), time + Math.floor(((i + rnd()) / n) * 59)), is_buy: buy, usd, price_usd: k.price, wallet: k.part && i === 0 ? null : wallet(), tx: '0x' + hex(64) });
    }
    k.trades.sort((a, b) => b.at - a.at); k.trades.length = Math.min(50, k.trades.length); if (k.flag) k.flag.peak = Math.max(k.flag.peak, k.price);
  }
  const nx = (k) => (k.liq < 1000 ? 0 : k.price / k.flag.price_usd);
  const change = (k, m) => { const s = sec() - m * 60, b = k.mins.filter((x) => x.time <= s).pop(); const from = b ? b.close : k.mins.length ? k.mins[0].open : null; return from ? (k.price / from - 1) * 100 : null; };
  function row(k) {
    const known = k.liq >= 1000 || k.flag, f = k.flag;
    return { address: k.address, symbol: k.symbol, name: k.name, dex: k.dex, first_liq_at: k.first_liq_at, status: k.status, price_usd: k.price, mcap_usd: k.price * k.supply, liquidity_usd: k.liq, volume_usd: k.vol, stats_at: sec(), archived: false, swaps: k.swaps, buys: k.buys, quote_symbol: k.quote, logo: null, website: parseInt(k.address[5], 16) % 3 ? 'https://example.com/' : null, twitter: parseInt(k.address[5], 16) % 2 ? 'https://x.com/' : null, telegram: parseInt(k.address[6], 16) % 2 ? 'https://t.me/' : null, buyers: known ? k.buyers : null, sellers: known ? k.sellers : null, wallets_complete: !k.part, change_5m: change(k, 5), change_1h: change(k, 60), change_6h: change(k, 360), change_24h: change(k, 1440), spark: k.mins.slice(-30).map((x) => x.close), risk: known ? k.risk : null, flag: f && { at: f.at, price_usd: f.price_usd, mcap_usd: f.mcap_usd, peak_x: f.peak / f.price_usd, now_x: nx(k), x_24h: null } };
  }
  const old = [];
  if (state !== 'empty') {
    const plan = [[1320, 'noise'], [1180, 'dead'], [1010, 'noise'], [900, 'real'], [815, 'noise', null], [700, 'noise'], [610, 'real', risk({ mintable: true, top10_pct: 58, dev_pct: 3.4, dev_rug_count: 0 })], [540, 'noise', risk({ sell_tax_pct: 12, buy_tax_pct: 3 })], [470, 'noise'], [400, 'dead', risk({ verified: false, dev_pct: 24, top10_pct: 71, dev_rug_count: 2 })], [330, 'real'], [290, 'noise'], [255, 'trap', risk({ honeypot: true, cannot_sell_all: true, sell_tax_pct: 100, verified: false })], [214, 'real', risk({ top10_pct: 21.4, dev_pct: 1.8, dev_rug_count: 0 })], [186, 'noise'], [160, 'noise', risk({ mintable: true, verified: false })], [141, 'real'], [118, 'noise'], [96, 'real', null], [81, 'noise'], [66, 'real'], [52, 'noise', null], [44, 'trap', risk({ honeypot: true, verified: null })], [37, 'real'], [29, 'noise'], [22, 'counting'], [16, 'noise'], [11, 'noise'], [7, 'counting', null], [4, 'noise', null], [1.4, 'blank', null]];
    for (const [a, k, r] of plan) make(a, k, r);
    for (let i = 0; i < 34; i++) { const [symbol, name] = NAMES[(i * 7 + 3) % NAMES.length], peak = Math.max(1, Math.exp((rnd() + rnd() - 0.62) * 1.9)), end = rnd() < 0.17 ? 0 : Math.min(peak, peak * rnd() ** 1.7); old.push({ address: wallet(), symbol, name, at: sec() - 86400 - Math.round((i + rnd()) * 9000), mcap_usd: 18000 + rnd() * 90000, peak_x: peak, now_x: null, x_24h: end }); }
  }
  /* Any unknown address can be imported. The last digits choose the outcome:
     …0404 not a token, …0415 unsupported pools, …0503 busy on the first try, …0001 stays in the queue for 4 s. */
  const imports = new Map();
  function importing(address, start) {
    if (address.endsWith('0404')) return { state: 'not_found', progress: null };
    if (address.endsWith('0415')) return { state: 'unsupported', progress: null };
    let i = imports.get(address);
    if (address.endsWith('0503') && !i) { imports.set(address, 'refused'); return { state: 'busy', progress: null }; }
    if (!i || i === 'refused') {
      if (!start) throw new NotFound();
      const k = make(1440, 'real'); tokens.shift(); Object.assign(k, { address, flag: null, status: 'expired', imported: true });
      imports.set(address, (i = { k, at: Date.now() + (address.endsWith('0001') ? 4000 : 800) }));
    }
    const p = (Date.now() - i.at) / 20000; i.part = Math.max(0, Math.min(1, p));
    return p < 0 ? { state: 'queued', progress: null } : p < 1 ? { state: 'importing', progress: p } : { state: 'ready', progress: 1 };
  }
  let ticks = 0;
  function tick() {
    ticks++;
    if (state !== 'empty' && ticks % 3 === 0) make(0.05, 'blank', null);
    const time = Math.floor(sec() / 60) * 60;
    for (const k of tokens) {
      if (k.liq < 1000 && k.kind === 'dead') continue;
      const age = (sec() - k.first_liq_at) / 60, hot = k.kind === 'real' || k.kind === 'counting';
      if (k.kind === 'blank' && age > 0.3 && !k.risk) k.risk = risk({ top10_pct: null, dev_pct: null, dev_rug_count: null });
      if (k.kind === 'counting' && k.buyers < 60) { k.liq = Math.max(k.liq, 10800); k.buyers += Math.round(rnd() * 3); k.sellers += rnd() < 0.5 ? 1 : 0; }
      if (k.kind === 'counting' && !k.flag && k.buyers >= 40 && k.sellers >= 10) { k.part = false; k.kind = 'real'; flag(k, sec()); }
      if (rnd() < (hot ? 0.55 : 0.12)) step(k, time, 1 + Math.floor(rnd() * 2), 0);
    }
  }
  const med = (a) => { a = [...a].sort((x, y) => x - y); return a.length ? (a[(a.length - 1) >> 1] + a[a.length >> 1]) / 2 : null; };
  const wait = (v) => new Promise((ok) => setTimeout(() => ok(v), 60)), lag = () => (state === 'late' ? 84 : 2 + (ticks % 2));
  return {
    async get(path) {
      if (state === 'error') throw new Error('mock');
      const n = sec(), m = /^\/tokens\/(0x[0-9a-f]{40})(\/candles\?tf=(\d+))?$/.exec(path);
      if (path === '/tokens') return wait({ now: n, block: 48211730 + ticks * 5, lag_secs: lag(), okb_usd: 48.21, limits: LIM, tokens: tokens.map(row).sort((a, b) => b.first_liq_at - a.first_liq_at) });
      if (path === '/record') {
        const items = [...tokens.filter((k) => k.flag).map((k) => { const r = row(k); return { address: k.address, symbol: k.symbol, name: k.name, at: r.flag.at, mcap_usd: r.flag.mcap_usd, peak_x: r.flag.peak_x, now_x: r.flag.now_x, x_24h: null }; }), ...old].sort((a, b) => b.at - a.at), f = items.filter((x) => x.x_24h != null);
        return wait({ total: items.length, final_count: f.length, reached_2x: f.length ? f.filter((x) => x.peak_x >= 2).length / f.length : null, median_peak_x: med(f.map((x) => x.peak_x)), median_24h_x: med(f.map((x) => x.x_24h)), lost_90: f.length ? f.filter((x) => x.x_24h <= 0.1).length / f.length : null, items });
      }
      const i = m && imports.get(m[1]), k = m && (tokens.find((x) => x.address === m[1]) || (i && i.part > 0.08 && i.k)), o = m && old.find((x) => x.address === m[1]);
      if (o) return wait(m[2] ? [] : { address: o.address, symbol: o.symbol, name: o.name, dex: 'Uniswap V3', first_liq_at: o.at - 3000, status: 'flagged', price_usd: null, mcap_usd: null, liquidity_usd: null, volume_usd: null, swaps: null, archived: true, stats_at: o.at + 86400, buyers: null, sellers: null, wallets_complete: true, change_5m: null, change_1h: null, spark: [], risk: null, flag: { at: o.at, price_usd: o.mcap_usd / 1e9, mcap_usd: o.mcap_usd, peak_x: o.peak_x, now_x: null, x_24h: o.x_24h }, pools: [], trades: [] });
      if (!k) throw new NotFound();
      if (!m[2]) return wait({ ...row(k), ...(k.imported && { imported: true, buyers: null, sellers: null, wallets_complete: null }), pools: [{ id: '0x' + k.address.slice(4).padEnd(40, 'a'), dex: k.dex, quote_symbol: k.quote }], trades: k.trades.slice(0, 50) });
      const tf = +m[3], out = []; for (const x of k.mins) { if (k.imported && x.time < sec() - i.part * 86400) continue; const time = Math.floor(x.time / tf) * tf, l = out[out.length - 1]; if (l && l.time === time) { l.high = Math.max(l.high, x.high); l.low = Math.min(l.low, x.low); l.close = x.close; l.volume += x.volume; } else out.push({ ...x, time }); }
      return wait(out);
    },
    async import(address, start) { return wait(importing(address, start)); },
    listen(on, down) { if (state === 'down' || state === 'error') { down(true); return () => {}; } const id = setInterval(() => { tick(); if (state !== 'late') on({ block: 0, now: sec(), lag_secs: lag() }); }, 5000); return () => clearInterval(id); },
  };
})();
