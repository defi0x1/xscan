-- Addresses and hashes are lowercase hex with the 0x prefix. Times are Unix seconds, as in the blocks.
-- Raw uint256 values are decimal strings: they are only ever read back whole.

-- How far the collector is.
CREATE TABLE cursor (
  id    SMALLINT PRIMARY KEY CHECK (id = 1),
  block BIGINT NOT NULL
);

CREATE TABLE tokens (
  address      TEXT PRIMARY KEY,
  symbol       TEXT NOT NULL,
  name         TEXT NOT NULL,
  decimals     SMALLINT NOT NULL,
  total_supply TEXT NOT NULL,
  first_liq_at BIGINT,                  -- 0: older than Xscan can tell
  first_liq_tx TEXT,
  dev          TEXT,                    -- sender of first_liq_tx
  status       TEXT NOT NULL DEFAULT 'watching'
               CHECK (status IN ('watching', 'flagged', 'expired', 'blocked', 'imported')),
  risk         JSONB,
  risk_at      BIGINT,                  -- when the risk was last checked
  -- Only for status 'imported', see ingest/import.rs.
  viewed_at    BIGINT,                  -- last time someone looked; NULL = no longer followed
  gap_from     BIGINT,                  -- blocks whose swaps are still missing; gap_from is NULL once the import is complete
  gap_to       BIGINT
);
CREATE INDEX tokens_first_liq ON tokens (first_liq_at);

CREATE TABLE pools (
  id            TEXT PRIMARY KEY,       -- pair or pool address, or bytes32 for V4
  token         TEXT NOT NULL,
  quote         TEXT NOT NULL,
  quote_is_0    BOOLEAN NOT NULL,       -- the quote is token0/currency0
  dex           TEXT NOT NULL CHECK (dex IN ('uni_v2', 'uni_v3', 'uni_v4', 'potato_v2')),
  created_block BIGINT NOT NULL,        -- 0 for a pool found by an import
  sqrt_price    TEXT,                   -- V3 and V4: sqrtPriceX96
  reserve_quote TEXT,                   -- V2, from Sync
  reserve_token TEXT
);
CREATE INDEX pools_token ON pools (token);

CREATE TABLE v4_positions (
  pool       TEXT NOT NULL,
  tick_lower INTEGER NOT NULL,
  tick_upper INTEGER NOT NULL,
  liquidity  TEXT NOT NULL,             -- net
  PRIMARY KEY (pool, tick_lower, tick_upper)
);

CREATE TABLE swaps (
  tx            TEXT NOT NULL,
  log_index     BIGINT NOT NULL,
  block         BIGINT NOT NULL,
  at            BIGINT NOT NULL,
  pool          TEXT NOT NULL,
  token         TEXT NOT NULL,
  is_buy        BOOLEAN NOT NULL,
  usd           DOUBLE PRECISION NOT NULL,
  price_usd     DOUBLE PRECISION NOT NULL, -- token price right after this swap
  wallet        TEXT,                   -- tx.from; NULL until looked up
  liquidity_usd DOUBLE PRECISION,       -- of the pool at that moment; NULL for V3, whose events do not tell
  is_main       BOOLEAN,                -- this was the token's most liquid pool at that moment; NULL when a V3 pool makes it unknown
  PRIMARY KEY (tx, log_index)
);
CREATE INDEX swaps_token ON swaps (token, block, log_index);
CREATE INDEX swaps_token_at ON swaps (token, at);
CREATE INDEX swaps_pool ON swaps (pool, at, block, log_index);
CREATE INDEX swaps_at ON swaps (at);

-- Latest numbers per token, written by the filter, read by the API.
CREATE TABLE stats (
  token            TEXT PRIMARY KEY,
  at               BIGINT NOT NULL,
  main_pool        TEXT NOT NULL,
  dex              TEXT NOT NULL,
  price_usd        DOUBLE PRECISION NOT NULL,
  mcap_usd         DOUBLE PRECISION NOT NULL,
  liquidity_usd    DOUBLE PRECISION NOT NULL,
  volume_usd       DOUBLE PRECISION NOT NULL,
  swaps            BIGINT NOT NULL,
  buys             BIGINT NOT NULL,
  buyers           BIGINT NOT NULL,
  sellers          BIGINT NOT NULL,
  wallets_complete BOOLEAN NOT NULL     -- false while some swaps still have no wallet
);

-- First time a token passed the filter. The public track record: rows are never deleted.
CREATE TABLE flags (
  token         TEXT PRIMARY KEY,
  at            BIGINT NOT NULL,
  price_usd     DOUBLE PRECISION NOT NULL,
  mcap_usd      DOUBLE PRECISION NOT NULL,
  liquidity_usd DOUBLE PRECISION NOT NULL,
  buyers        BIGINT NOT NULL,
  sellers       BIGINT NOT NULL,
  peak_price    DOUBLE PRECISION NOT NULL,
  last_minute   BIGINT,                 -- unix minute already folded into peak_price
  last_close    DOUBLE PRECISION,       -- newest close that counted; becomes price_24h
  price_24h     DOUBLE PRECISION,       -- both set once, 24 h after `at`
  final_at      BIGINT
);
CREATE INDEX flags_open ON flags (token) WHERE final_at IS NULL;

-- Logo and links from the launchpad that made the token. A row without logo means none was found.
CREATE TABLE profiles (
  token    TEXT PRIMARY KEY,
  at       BIGINT NOT NULL,
  logo     BYTEA,                       -- PNG, at most 96 px
  website  TEXT,
  twitter  TEXT,
  telegram TEXT
);
