# Xscan: build contract

Live web app that lists new X Layer tokens with real trading and keeps a public record of how each one did.
This file is what code must follow.
Rust, one process, one SQLite file. Simple code; no speculative options. Shared files
(lib, types, constants, config, db, schema.sql, main, Cargo.toml) belong to the lead: ask, do not edit.

## Flow
collector -> (commits, then broadcasts Tick) -> filter writes `stats` and `flags` -> web API -> browser.
tracker reads ticks and updates `flags`. enrich::run fills tokens.risk in the background.
On `RecvError::Lagged` a consumer continues with the next tick; it must not rely on seeing every tick.
A transient RPC/HTTP error in a tick is logged and retried on a later tick, never ends the task.

## Chain facts (measured on mainnet 2026-12-28)
- 1 block = 1 s. eth_getLogs with only topics works; range max 100 blocks; read up to head - 2.
- JSON-RPC batch max 10 (15 is refused, -32014). Each batch item counts to the rate limit;
  over it an item, or the whole reply, carries -32016 "over rate limit", or HTTP 429. Cap at 50 calls/s total.
- Two endpoints: on error back off, then switch.
- Raw V3 Swap amounts: positive = into the pool. Raw V4 Swap amounts are the OPPOSITE: negative = paid in.
  events.rs normalises V4 by negating, so downstream: a swap is a BUY when the quote amount is > 0.
- V2 Swap: amount = in - out per side. Sync precedes Swap in the same tx.
- V4 pool id is topics[1]; native OKB is 0x0 and is always currency0.
- Emitters: creation events only from constants::trusted_creator; V4 events only from the PoolManager;
  Swap/Sync only when the pool is already in `pools`.

## Collector
Every 5 s: from cursor+1 to head-2, chunks of 100. Fresh DB starts at head-2-backfill_blocks.
Pool accepted only when exactly one side is a quote. New tokens: market::fetch_token_meta before the
transaction; no metadata = skip the pool. A chunk's rows and the cursor commit in ONE transaction.
Block time: at = ts(chunk end) - (chunk end - block).
first_liq_at/first_liq_tx, set once: V2 first Sync with both reserves > 0; V4 first positive ModifyLiquidity;
V3 first Swap. swaps.usd = |quote amount| in USD; swaps.price_usd from the pool state after the swap.
caught_up = the chunk end reached head-2. Delete swaps older than 24 h + 1 h hourly, except of tokens whose
flag is not final. Log a warning when more than 60 blocks behind outside backfill.

## Filter
For touched tokens first seen (first_liq_at) within 24 h, also while catching up for `stats`:
1. token_market -> stats price, mcap, liquidity, volume, swap count. No price = no stats row.
2. liquidity >= watch_liq (or already flagged): fill missing swaps.wallet in chain order, bounded per tick so other tokens
   and the collector are not starved. buyers/sellers = distinct wallets known so far; wallets_complete says if all are known.
3. status watching, caught_up, age <= max_age_h (older -> expired), liquidity >= min_liq, buyers >= min_buyers,
   sellers >= min_sellers -> enrich::check on top of the stored risk. blocks_flag -> 'blocked'. A source that
   fails (not: has no data) holds the token back for up to 10 checks. Else in one transaction: insert flags
   (peak_price = price_usd = current price) and set status 'flagged'. At most once per token, ever.
   Before that, once per token: if it already has a V2, PotatoSwap or V3 pool that `pools` does not know, holding at least
   $250 of quote, it is an old token with a new pool -> status 'expired', first_liq_at = 0, no stats row.
Sellers exclude dev (tx.from of first_liq_tx). A lookup failure means retry later, never a wrong count.

## Tracker (public numbers: exact definitions)
For each non-final flag, on each tick:
- minute close = price_usd of the last swap in the token's main pool in that UTC minute; no swap = no new close.
  Only complete minutes after `at`. peak_price = max(price_usd, closes).
- liquidity < $1,000: price counts as 0, no new peak.
- at `at` + 24 h: price_24h = last close at or before that moment (0 if liquidity < $1,000), final_at set.
  Never changes afterwards.
now_x is null once final: the price is no longer followed. Stats of a flagged token stay fresh until then.
reached 2x = peak >= 2x; lost 90 = 24 h value <= 0.1x; medians and rates only over final flags.

## API (JSON, snake_case, times are unix seconds, unknown = null)
GET /api/tokens -> { now, block, lag_secs, okb_usd, limits:{min_liq,min_buyers,min_sellers,max_age_h}, tokens:[Row] }
  All tokens with a stats row and first_liq_at within 24 h, newest first.
  Row { address, symbol, name, dex (label), first_liq_at, status, stats_at, archived (no longer followed; then no changes), logo (URL path or null), website, twitter, telegram,
        price_usd, mcap_usd, liquidity_usd, volume_usd,
        swaps, buys, buyers, sellers, wallets_complete, quote_symbol, change_5m, change_1h, change_6h, change_24h (percent; since the first trade when the token is younger),
        spark:[up to 30 numbers, minute closes, oldest first], risk: Risk|null,
        flag: { at, price_usd, mcap_usd, peak_x, now_x, x_24h (null until final) } | null }
GET /api/tokens/{address} -> Row + { pools:[{id,dex,quote_symbol}], trades:[{at,is_buy,usd,price_usd,wallet,tx}] (last 50) }; 404 if unknown
GET /api/tokens/{address}/candles?tf=60|300|900|3600|14400 -> [{ time, open, high, low, close, volume }] from the main pool, no gaps filled
GET /api/logo/{address} -> PNG up to 96 px, or 404
GET /api/record -> { total, final_count, reached_2x, median_peak_x, median_24h_x, lost_90 (rates null when final_count = 0),
        items:[{ address, logo, symbol, name, at, mcap_usd, peak_x, now_x, x_24h }] } newest first, all flags incl. dead ones
GET /api/events -> SSE, event "tick", data { block, now, lag_secs }, after each collector tick. The browser then refetches.
The React + TypeScript + Vite app in web/ builds to web/dist, which is embedded in the binary and served at /. Unknown non-API paths return index.html.

## Text
Token name/symbol are hostile input: the API returns them stripped of control, newline, bidi and zero-width
characters and capped at 32 chars; the browser only ever inserts them as text. Missing data says "no data", never "safe".
Top 10 holders, dev holding and dev rug count need the optional OKX key: without it top 10 comes from
GeckoTerminal when it answers (risk.top10_approx = true, shown with "~"), and the others are null and shown as "n/a".

## Known limits (accepted for the MVP)
swaps.liquidity_usd and is_main are recorded as each swap happens, so missed ticks and downtime do not change V2/V4 results. Left:
- V3 has no historical liquidity. For a token with a V3 pool, a gap (app down or lagging) is judged by the state after it,
  so the peak can come out too low or too high.
- A pool pulled after the 24 h mark but before a late finalisation is recorded as 0.
- Older V4-only pools are not detected, so such a token can look new.
