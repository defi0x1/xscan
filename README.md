<h1 align="center"><img src="docs/brand/xscan-icon.svg" width="34" height="34" alt=""> Xscan</h1>

<p align="center">
  <strong>A real-time token scanner for X Layer.</strong><br>
  It reads every swap on the chain, flags new tokens with real trading and records how each one does over the next 24 hours.
</p>

<p align="center">
  <a href="https://github.com/defi0x1/xscan/actions/workflows/ci.yml"><img src="https://github.com/defi0x1/xscan/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/Rust-2024-b7410e" alt="Rust 2024">
  <img src="https://img.shields.io/badge/PostgreSQL-18-336791" alt="PostgreSQL 18">
  <img src="https://img.shields.io/badge/React-19-149eca" alt="React 19">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license"></a>
</p>

![Token feed with price trends, liquidity, distinct buyers and sellers, risk checks and performance since each flag](docs/images/discovery.png)

## Features

- **Live feed.** Uniswap V2, V3 and V4 and PotatoSwap, decoded from raw chain logs. No third-party price API.
- **Real trading only.** A token is flagged when it has enough liquidity and enough distinct buyers and sellers, and passes the honeypot and tax checks. Sales by the developer do not count.
- **Public track record.** Every flag stays on record, including the ones that went to zero. Peak and 24-hour result follow fixed rules.
- **Any token by address.** Paste a contract address and Xscan loads its last 24 hours from the chain while you watch.
- **Charts and trades.** Candles from one minute to four hours, pools, recent trades, and a watchlist kept in the browser.
- **English and Chinese**, on desktop and mobile.

| Search | Token | Track record |
| :---: | :---: | :---: |
| ![Search dialog](docs/images/search.png) | ![Token page with a candlestick chart](docs/images/token.png) | ![Distribution of 24-hour results](docs/images/record.png) |

<sub>The screenshots show generated sample data.</sub>

## Quick start

You need Docker with Compose.

```sh
git clone https://github.com/defi0x1/xscan.git
cd xscan
docker compose up --build
```

Open <http://localhost:8090>. The first start reads one day of history, so the feed fills up over time. For a faster first look, read back one hour only:

```sh
BACKFILL_BLOCKS=3600 docker compose up --build
```

To see the interface with sample data and no server, run `npm ci && npm run dev` in `web/` and open <http://localhost:5173/?mock=1>.

## Architecture

```mermaid
flowchart LR
  chain[(X Layer RPC)] --> collector
  subgraph server [Rust server]
    collector -- tick --> filter
    collector -- tick --> tracker
    import[import by address]
    enrich[risk and profiles]
    api[HTTP API and SSE]
  end
  chain --> import
  sources[GoPlus, OKX, launchpads] --> enrich
  collector --> db[(PostgreSQL)]
  import --> db
  filter <--> db
  tracker <--> db
  enrich --> db
  db --> api --> web[React app]
```

| Part | What it does |
| --- | --- |
| Collector | Reads blocks in chunks of 100. The swaps of a chunk and the cursor commit in one transaction, so a restart neither skips nor repeats a block. |
| Filter | Computes price, market cap, liquidity, volume and distinct wallets per token, and flags the ones that pass. |
| Tracker | Follows each flag for 24 hours and writes its peak and final result once. |
| Import | Loads the last day of any token on request, newest first, within its own share of the RPC limit. |
| Enrich | Adds honeypot, tax and holder data, logos and links. |
| API | Serves JSON, a server-sent event stream and the web app, which is embedded in the binary. |

Writers take a PostgreSQL advisory lock and run one after the other. Readers use snapshots and never wait for them.

**Stack:** Rust, Tokio, Axum, SQLx, PostgreSQL, React, TypeScript, Vite and Lightweight Charts.

```
server/        Rust server
  migrations/  database schema, applied at startup
  src/chain    RPC client, event decoding, known contracts
  src/ingest   collector and import by address
  src/analysis market numbers, filter and tracker
  src/enrich   risk, logos and links
  src/api      HTTP API and event stream
web/           React app
contracts/     XscanBoost and its tests
docs/          specification and images
```

The [specification](docs/specification.md) has the exact definitions of every number, all API fields and the known limits.

## Boost (experimental)

This branch adds a trending bar in which people can pay to raise a token. The payment goes through a small ownerless [Solidity contract](contracts/README.md). It never affects flags or the track record. See the [ranking rules](docs/boost.md).

![Trending bar with boosted tokens](docs/images/boost-feed.png)

The feature is off until `BOOST_CONTRACT` holds the address of the deployed contract. To try all of it on a local fork with test funds, install [Foundry](https://getfoundry.sh) and `jq`, build the web app and run `./scripts/boost-local.sh`. For the interface alone, open <http://localhost:5173/?mock=1&wallet=none>.

## API

| Path | Response |
| --- | --- |
| `GET /api/tokens` | Current block, lag, flag limits and all new tokens |
| `GET /api/tokens/{address}` | One token with its pools and last 50 trades |
| `GET /api/tokens/{address}/candles?tf=300` | Candles of the main pool; `tf` is 60, 300, 900, 3600 or 14400 seconds |
| `GET /api/record` | Every flag and the overall results |
| `POST /api/import/{address}` | Starts loading a token, or returns the progress |
| `GET /api/boosts` | Packs, totals and the last 20 payments |
| `GET /api/boosts/{tx}` | What one transaction paid for |
| `GET /api/events` | Server-sent `tick` events, one after each block range |

```sh
curl -s http://localhost:8090/api/tokens
curl -N http://localhost:8090/api/events
```

## Configuration

Every setting is optional. Copy [`.env.example`](.env.example) to `.env` to change one.

| Variable | Default | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | `postgres://xscan:xscan@localhost:5432/xscan` | PostgreSQL connection; set by Compose |
| `LISTEN` | `127.0.0.1:8090` | Address of the web server; set by Compose |
| `RPC_URLS` | two public X Layer endpoints | Comma-separated; the server switches when one fails |
| `MIN_LIQ` | `10000` | Liquidity in USD a token needs to be flagged |
| `MIN_BUYERS` | `40` | Distinct buyers it needs |
| `MIN_SELLERS` | `10` | Distinct sellers it needs, developer excluded |
| `MAX_AGE_H` | `6` | Oldest token, in hours, that can be flagged |
| `WATCH_LIQ` | `1000` | Below this liquidity a token gets no wallet lookups and no risk check |
| `BACKFILL_BLOCKS` | `86400` | Blocks to read into an empty database, about one per second |
| `OKX_KEY`, `OKX_SECRET`, `OKX_PASSPHRASE` | none | OKX API credentials for holder and developer data |
| `BOOST_CONTRACT` | none | Address of the deployed boost contract |
| `RUST_LOG` | `info` | Log level |

Compose binds both ports to this machine only. To publish the app, put a TLS proxy in front, set `POSTGRES_PASSWORD` before the first start and run a single server per database.

## Development

You need a stable Rust toolchain (1.94 or newer), Node.js 24, CMake and Docker.

```sh
docker compose up -d db                 # PostgreSQL on localhost:5432
(cd web && npm ci && npm run build)     # the server serves web/dist
(cd server && cargo run)                # http://localhost:8090
(cd web && npm run dev)                 # optional: hot reload on http://localhost:5173
```

Tests run against a real PostgreSQL. Each one gets its own database, which is removed afterwards.

```sh
cd server
DATABASE_URL=postgres://xscan:xscan@localhost:5432/xscan cargo test
```

The web tests run with `node --test tests/*.mjs` in `web/`, the contract tests with `forge test` in `contracts/`.

See [CONTRIBUTING.md](CONTRIBUTING.md) before you open a pull request.

## Disclaimer

A flag says that a token has real trading. It does not say that the token is safe or a good investment. Nothing here is financial advice.

## License

[MIT](LICENSE)
