-- Payments to the boost contract, all of them, also for unknown tokens. Read only by the API.
CREATE TABLE boosts (
  tx        TEXT NOT NULL,
  log_index BIGINT NOT NULL,
  block     BIGINT NOT NULL,
  at        BIGINT NOT NULL,
  token     TEXT NOT NULL,
  payer     TEXT NOT NULL,
  amount    TEXT NOT NULL,              -- raw OKB (18 decimals), decimal string
  usd       DOUBLE PRECISION NOT NULL,  -- at the OKB price when it was read
  boosts    BIGINT NOT NULL,            -- 0 when the payment was too small
  ends_at   BIGINT,                     -- NULL when boosts = 0
  PRIMARY KEY (tx, log_index)
);
CREATE INDEX boosts_token ON boosts (token, ends_at);
