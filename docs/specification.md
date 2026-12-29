# Specification

Exact behaviour of the server: what is stored, how every number is computed and what the API returns. Code and this file
must agree.

## Flow
collector -> (commits, then broadcasts Tick) -> filter writes `stats` and `flags` -> web API -> browser.
tracker reads ticks and updates `flags`. enrich/risk.rs fills tokens.risk in the background.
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
- Emitters: creation events only from chain/constants.rs; V4 events only from the PoolManager;
  Swap/Sync only when the pool is already in `pools`.

## Database
PostgreSQL; the schema is in server/migrations and is applied at startup. Every write of more than one row takes the same
advisory lock, so writers run one after the other. Answers built from several queries read one snapshot.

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
   sellers >= min_sellers -> risk::check on top of the stored risk. blocks_flag -> 'blocked'. A source that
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

## Boosts (docs/boost.md, contracts/)
Only with BOOST_CONTRACT; without it the log query is as before, GET /api/boosts says { enabled: false } and no row has boosts.
- The collector also asks for `Boosted(token, payer, amount)` and accepts it only from that address. Every payment goes into `boosts` in the
  transaction of its chunk, also for unknown tokens. The token does not count as touched.
- usd = amount at the collector's OKB price when it reads the event. Accepted approximation: after downtime or in a backfill that is
  the current price, not the one of the block. `at` is the block time, so a boost read late ends when it should.
- boosts = floor(usd), but a payment up to 3% short of a pack (10, 50, 200) counts as that pack. Below the smallest pack 0. ends_at = at + 12 h below 50, + 24 h from 50, NULL for 0.
- Active = ends_at after now. Row.boosts is their sum, Row.boost_ends_at the latest end. Both are 0 / null while the token does not
  qualify: liquidity under $1,000 or unknown, status 'blocked', risk honeypot / cannot_buy / cannot_sell_all true, or archived.
- Nothing but the API reads `boosts`: no influence on stats, flags, tracker, record or the order of any list. Only trending_rank uses it.
- At start the server reads treasury() from the contract and stops when that fails.
- A fresh database knows only the payments within its backfill, so the totals start again.

## Trending bar
Computed with the feed, once per tick; works without boosts too. Over the last hour, all pools of a token:
volume_1h = sum of swaps.usd, wallets_1h = distinct known swaps.wallet.
score = ln(1 + volume_1h) * sqrt(wallets_1h) * (1 + min(boosts, 200) / 100)
Only tokens of the feed that qualify as above and have wallets_1h >= 5. The best 10 get trending_rank 1 to 10; the other boosted ones
follow from 11. The order of `tokens` stays newest first.

## Import (tokens asked for by address, ingest/import.rs)
One worker, one import at a time; at most 10 queued and 60 started an hour, else "busy"; 15 RPC calls/s inside the shared limit.
1. Pools: the factory lookups of the filter's age check, as of the cursor. Metadata as in the collector.
2. One transaction reads the cursor block c and inserts token and pools with status 'imported', first_liq_at = 0. The collector takes
   over after c. Pool state at c by eth_call, unless the collector has already stored a newer one.
3. The last 86,400 blocks up to c, newest first, in chunks of 100. OKB price per hour from the price pool, else the current one.
   At most 50,000 swaps; older ones are then left out. gap_from/gap_to are the blocks still missing: a failed import resumes there.
- Never flagged, never in /api/tokens or /api/record; no wallet lookups; risk, logo and links as for new tokens. Volume, swaps and buys: last 24 h.
- viewed_at is set by GET /api/tokens/{address}, at most once a minute. An hour after the last view it becomes NULL: stats stop and the
  collector drops the token's V2 and V3 swaps. V4 pools stay followed, as their liquidity is a sum of events. The next GET imports the gap.
- Tokens no longer followed (older than a day, not flagged) and those with status 'expired' and first_liq_at = 0 are imported too.
  A token that may still be new is not: it must stay a candidate for the feed.

## API (JSON, snake_case, times are unix seconds, unknown = null)
GET /api/tokens -> { now, block, lag_secs, okb_usd, limits:{min_liq,min_buyers,min_sellers,max_age_h}, tokens:[Row] }
  All tokens with a stats row and first_liq_at within 24 h, newest first.
  Row { address, symbol, name, dex (label), first_liq_at (null when imported), status, imported (bool), stats_at, archived (no longer followed; then no changes), logo (URL path or null), website, twitter, telegram,
        price_usd, mcap_usd, liquidity_usd, volume_usd,
        swaps, buys, buyers, sellers, wallets_complete (these three null when imported), quote_symbol, change_5m, change_1h, change_6h, change_24h (percent; since the first trade when the token is younger;
          imported: null until the loaded history covers the period, 24 h from the oldest stored trade once the import is complete),
        spark:[up to 30 numbers, minute closes, oldest first], risk: Risk|null,
        flag: { at, price_usd, mcap_usd, peak_x, now_x, x_24h (null until final) } | null,
        boosts (0 = none), boost_ends_at, volume_1h, wallets_1h, trending_rank (1 to n, or null; these three only in the feed, null for a single token) }
GET /api/tokens/{address} -> Row + { pools:[{id,dex,quote_symbol}], trades:[{at,is_buy,usd,price_usd,wallet,tx}] (last 50) }; 404 if unknown
POST /api/import/{address} -> { state, progress (0..1 or null) }: starts an import or returns its state. GET only reads.
  state: queued | importing | ready (also for any token with numbers here) | not_found (no contract, or no usable ERC-20 metadata) |
  unsupported (no V2, PotatoSwap or V3 pool against a known quote, or itself a quote) | busy (limit reached or import failed: try later).
  Every reply has a state: 400 not_found for a malformed address, 404 busy for a GET nobody has started an import for.
GET /api/tokens/{address}/candles?tf=60|300|900|3600|14400 -> [{ time, open, high, low, close, volume }] from the main pool, no gaps filled
GET /api/logo/{address} -> PNG up to 96 px, or 404
GET /api/record -> { total, final_count, reached_2x, median_peak_x, median_24h_x, lost_90 (rates null when final_count = 0),
        items:[{ address, logo, symbol, name, at, mcap_usd, peak_x, now_x, x_24h }] } newest first, all flags incl. dead ones
GET /api/boosts -> { enabled: false } without BOOST_CONTRACT, else { enabled: true, contract, treasury, chain_id, okb_usd, usd_per_boost,
        packs:[{ boosts, usd, hours }], golden_from, total_usd, total_okb, count (these three over all payments, also too small ones),
        recent:[{ token, symbol (null when unknown), logo, payer, usd, boosts, at, ends_at, tx }] } last 20 that bought boosts, whether or not
        the token qualifies. Rebuilt per tick.
GET /api/boosts/{tx} -> [{ token, boosts, active (false once it has ended) }] that this transaction paid for, [] until the server has read it
        (0 boosts when too small)
GET /api/events -> SSE, event "tick", data { block, now, lag_secs }, after each collector tick. The browser then refetches.
The React + TypeScript + Vite app in web/ builds to web/dist, which is embedded in the binary and served at /. Unknown non-API paths return index.html.

## Text
Token name/symbol are hostile input: the API returns them stripped of control, newline, bidi and zero-width
characters and capped at 32 chars; the browser only ever inserts them as text. Missing data says "no data", never "safe".
Top 10 holders, dev holding and dev rug count need the optional OKX key: without it top 10 comes from
GeckoTerminal when it answers (risk.top10_approx = true, shown with "~"), and the others are null and shown as "n/a".

## Known limits
swaps.liquidity_usd and is_main are recorded as each swap happens, so missed ticks and downtime do not change V2/V4 results. Left:
- V3 has no historical liquidity. For a token with a V3 pool, a gap (app down or lagging) is judged by the state after it,
  so the peak can come out too low or too high.
- A pool pulled after the 24 h mark but before a late finalisation is recorded as 0.
- Older V4-only pools are not detected, so such a token can look new.
- V4 pools older than Xscan are missing from the numbers of an imported token.
