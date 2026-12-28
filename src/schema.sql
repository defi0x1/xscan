CREATE TABLE IF NOT EXISTS cursor (id INTEGER PRIMARY KEY CHECK (id = 1), block INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tokens (
  address TEXT PRIMARY KEY, symbol TEXT NOT NULL, name TEXT NOT NULL, decimals INTEGER NOT NULL,
  total_supply TEXT NOT NULL,           -- raw uint256, decimal string
  first_liq_at INTEGER, first_liq_tx TEXT, dev TEXT, -- first_liq_at = 0: older than Xscan can tell
  status TEXT NOT NULL DEFAULT 'watching', -- watching | flagged | expired | blocked | imported
  risk TEXT, risk_at INTEGER,           -- JSON Risk, and when it was last checked
  -- Only for status 'imported', see import.rs. A new column must also be added in Db::open.
  viewed_at INTEGER,                    -- last time someone looked; NULL = no longer followed
  gap_from INTEGER, gap_to INTEGER      -- blocks whose swaps are still missing; gap_from is NULL once the import is complete
);
CREATE TABLE IF NOT EXISTS pools (
  id TEXT PRIMARY KEY,                  -- pair/pool address, or bytes32 for V4
  token TEXT NOT NULL, quote TEXT NOT NULL,
  quote_is_0 INTEGER NOT NULL,          -- 1 when the quote is token0/currency0
  dex TEXT NOT NULL, created_block INTEGER NOT NULL, -- 0 for a pool found by an import
  sqrt_price TEXT,                      -- V3/V4 sqrtPriceX96, decimal string
  reserve_quote TEXT, reserve_token TEXT -- V2 from Sync, raw, decimal string
);
CREATE INDEX IF NOT EXISTS pools_token ON pools(token);
CREATE TABLE IF NOT EXISTS v4_positions (
  pool TEXT NOT NULL, tick_lower INTEGER NOT NULL, tick_upper INTEGER NOT NULL,
  liquidity TEXT NOT NULL,              -- net, decimal string
  PRIMARY KEY (pool, tick_lower, tick_upper)
);
CREATE TABLE IF NOT EXISTS swaps (
  tx TEXT NOT NULL, log_index INTEGER NOT NULL, block INTEGER NOT NULL, at INTEGER NOT NULL,
  pool TEXT NOT NULL, token TEXT NOT NULL, is_buy INTEGER NOT NULL,
  usd REAL NOT NULL, price_usd REAL NOT NULL, -- token price right after this swap
  wallet TEXT,                          -- tx.from; NULL until looked up
  liquidity_usd REAL,                   -- of the pool at that moment, see market::pool_usd; NULL for V3, whose events do not tell
  is_main INTEGER,                      -- 1 when this was the token's most liquid pool at that moment; NULL when a V3 pool makes it unknown
  PRIMARY KEY (tx, log_index)
);
CREATE INDEX IF NOT EXISTS swaps_token ON swaps(token, block, log_index);
CREATE INDEX IF NOT EXISTS swaps_token_at ON swaps(token, at);
CREATE INDEX IF NOT EXISTS swaps_pool ON swaps(pool, at);
CREATE INDEX IF NOT EXISTS swaps_at ON swaps(at);
-- Latest numbers per token, written by filter.rs, read by the API.
CREATE TABLE IF NOT EXISTS stats (
  token TEXT PRIMARY KEY, at INTEGER NOT NULL, main_pool TEXT NOT NULL, dex TEXT NOT NULL,
  price_usd REAL NOT NULL, mcap_usd REAL NOT NULL, liquidity_usd REAL NOT NULL, volume_usd REAL NOT NULL,
  swaps INTEGER NOT NULL, buys INTEGER NOT NULL, buyers INTEGER NOT NULL, sellers INTEGER NOT NULL,
  wallets_complete INTEGER NOT NULL     -- 0 while some swaps still have no wallet
);
-- First time a token passed the filter. The public track record; rows are never deleted.
CREATE TABLE IF NOT EXISTS flags (
  token TEXT PRIMARY KEY, at INTEGER NOT NULL,
  price_usd REAL NOT NULL, mcap_usd REAL NOT NULL, liquidity_usd REAL NOT NULL,
  buyers INTEGER NOT NULL, sellers INTEGER NOT NULL,
  peak_price REAL NOT NULL, last_minute INTEGER, -- unix minute already folded into peak_price
  last_close REAL,                      -- newest close that counted; becomes price_24h
  price_24h REAL, final_at INTEGER      -- both set once, 24 h after `at`
);
-- Logo and links from the launchpad that made the token. A row without logo means none was found.
CREATE TABLE IF NOT EXISTS profiles (
  token TEXT PRIMARY KEY, at INTEGER NOT NULL,
  logo BLOB,                            -- PNG, at most 96 px
  website TEXT, twitter TEXT, telegram TEXT
);
-- Payments to the boost contract, all of them, also for unknown tokens. Read only by the API.
CREATE TABLE IF NOT EXISTS boosts (
  tx TEXT NOT NULL, log_index INTEGER NOT NULL, block INTEGER NOT NULL, at INTEGER NOT NULL,
  token TEXT NOT NULL, payer TEXT NOT NULL,
  amount TEXT NOT NULL,                 -- raw OKB (18 decimals), decimal string
  usd REAL NOT NULL,                    -- at the OKB price when it was read
  boosts INTEGER NOT NULL,              -- 0 when the payment was too small
  ends_at INTEGER,                      -- NULL when boosts = 0
  PRIMARY KEY (tx, log_index)
);
CREATE INDEX IF NOT EXISTS boosts_token ON boosts(token, ends_at);
