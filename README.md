<h1 align="center"><img src="docs/brand/xscan-icon.svg" width="34" height="34" alt=""> Xscan</h1>

<p align="center">
  <strong>Discover new tokens on X Layer and follow their first 24 hours after a flag.</strong><br>
  Rust · SQLite · React · TypeScript · English &amp; 中文
</p>

<p align="center">
  <a href="#try-the-interface">Quick start</a> ·
  <a href="#product-tour">Product tour</a> ·
  <a href="#run-your-own-scanner">Run locally</a> ·
  <a href="#http-api">API</a> ·
  <a href="SPEC.md">Specification</a> ·
  <a href="LICENSE">MIT license</a>
</p>

![Xscan desktop feed with price trends, liquidity, distinct buyers and sellers, risk checks and performance since each flag](docs/shots/readme/discovery.png)

Xscan watches decentralized exchanges on X Layer. When a new token meets the liquidity, wallet and risk criteria, Xscan records its price and follows it for 24 hours. The track record keeps every flag, including tokens that lose liquidity.

> **Project status** · The hosted live service was retired in December 2026. The screenshots show generated sample data. You can explore the demo, browse the historical snapshot or run your own scanner.

## Try the interface

With Node.js 24 and npm installed, run these commands from the repository root.

```sh
cd web
npm ci
npm run dev
```

Open [the sample feed](http://localhost:5173/?mock=1). If Vite prints a different port, use that port and keep `?mock=1`. This mode generates data in the browser and needs no Rust server, API keys or wallet.

To test different feed states, try [empty](http://localhost:5173/?mock=1&state=empty), [delayed](http://localhost:5173/?mock=1&state=late) or [request error](http://localhost:5173/?mock=1&state=error).

## Product tour

| Search | Token details | Track record |
| :---: | :---: | :---: |
| ![Search dialog with top tokens by volume](docs/shots/readme/search.png) | ![Token price, multiple since flag and candlestick chart with the flag price marked](docs/shots/readme/token.png) | ![Distribution of 24-hour results with the median and loss rate](docs/shots/readme/record.png) |

1. **Find a token.** Open Search or press <kbd>/</kbd>. Enter a name, symbol or contract address. Use the arrow keys and <kbd>Enter</kbd> to open a result.
2. **Check what changed.** Compare the current price with the flag price and the highest recorded minute close. Inspect the pools and recent trades, then use the star to save the token in this browser.
3. **Check the full record.** Compare the percentage that reached 2× with the percentage that lost at least 90% by the 24-hour cutoff. Open flags stay visible while the summary counts only completed observations.

## Choose a branch

| Branch | What it contains | How to run it |
| --- | --- | --- |
| `main` | The self-hosted scanner | Follow the build steps below |
| `static` | A frozen dataset and a frontend that reads local JSON files | Switch to `static`, run the frontend commands above and open the Vite URL without `?mock=1` |
| `boost` | Experimental paid placement in Trending and a Solidity contract | Use sample mode to explore the UI with simulated wallets |

## Run your own scanner

Use a current stable Rust toolchain with Edition 2024 support, Node.js 24, npm and a native build toolchain. On Debian, the [Dockerfile](Dockerfile) uses `build-essential`, `cmake` and `pkg-config`. SQLite is bundled.

From the repository root on `main` or `boost`, build the frontend first. The release binary embeds `web/dist` and serves both the UI and the API.

```sh
(cd web && npm ci && npm run build)
cargo build --release --locked
./target/release/xscan
```

Open [the local scanner](http://127.0.0.1:8090/). It needs internet access to read X Layer RPC endpoints. The first run creates `xscan.db` and reads up to 86,400 blocks of history. Catch-up time depends on RPC availability. You can check the current block and lag at [`/api/tokens`](http://127.0.0.1:8090/api/tokens).

For a shorter trial, use a separate database and a smaller initial window.

```sh
DB_PATH=trial-local.db BACKFILL_BLOCKS=3600 ./target/release/xscan
```

A short backfill can miss earlier activity. Choose thresholds before starting a long-running instance. Each token can be flagged only once, and changing settings leaves existing flags in place.

## How the numbers work

One Rust process collects swap events, stores them in SQLite and serves a JSON API. The React frontend refreshes when it receives a server-sent event from `/api/events`.

- **Flag.** By default, a token must be at most six hours old, have at least $10,000 in liquidity, 40 distinct buyers and 10 distinct sellers, and pass the risk filter. The seller count excludes the developer. A flag does not establish that a token is safe.
- **Peak.** Xscan starts at the flag price and tracks completed one-minute closes in the main pool. An intraminute high can exceed the recorded peak.
- **24-hour result.** The tracker uses the last close at or before the cutoff. Liquidity below $1,000 counts as a zero price. Only finalized flags enter the summary rates and medians.
- **Coverage.** Wallet counts can be incomplete while lookups catch up. Missing risk data means unknown. Older V4 pools and gaps in V3 liquidity history can affect token age and results.

See [SPEC.md](SPEC.md) for exact definitions, API fields and known limitations. The [collector](src/collector.rs), [filter](src/filter.rs) and [tracker](src/tracker.rs) implement the data flow.

## HTTP API

The self-hosted server exposes these read endpoints on `http://127.0.0.1:8090`. Times are Unix seconds. Unknown values are `null`.

| GET path | Response |
| --- | --- |
| `/api/tokens` | Current block, feed lag, flag thresholds and token rows |
| `/api/tokens/{address}` | Token details, pools and up to 50 recent trades |
| `/api/tokens/{address}/candles?tf=300` | Five-minute OHLCV candles for the main pool |
| `/api/record` | All flags and aggregate 24-hour outcomes |
| `/api/events` | Server-sent `tick` events with the block number and lag |

See [Boost](docs/boost.md) for paid placement and [SPEC.md](SPEC.md) for the payment lookup endpoints.

For example, inspect the feed and follow new blocks in a second terminal. Stop the stream with Ctrl-C.

```sh
curl -fsS http://127.0.0.1:8090/api/tokens
curl -N http://127.0.0.1:8090/api/events
```

## Configuration

All settings are optional. The process reads environment variables directly. Copy [.env.example](.env.example) to a private file if you use an environment loader. Xscan does not load it automatically. Without OKX credentials, GoPlus and GeckoTerminal can still provide some risk data.

<details>
<summary>Environment variables and defaults</summary>

| Variable | Default | Meaning |
|---|---|---|
| `RPC_URLS` | `https://rpc.xlayer.tech,https://xlayerrpc.okx.com` | X Layer RPC endpoints, comma-separated |
| `DB_PATH` | `xscan.db` | SQLite file |
| `LISTEN` | `127.0.0.1:8090` | Address of the web server |
| `OKX_KEY`, `OKX_SECRET`, `OKX_PASSPHRASE` | none | OKX API credentials for risk data, used only when all three are set |
| `MIN_LIQ` | `10000` | Liquidity in USD needed for a flag |
| `MIN_BUYERS` | `40` | Distinct buyers needed for a flag |
| `MIN_SELLERS` | `10` | Distinct sellers needed for a flag, developer excluded |
| `MAX_AGE_H` | `6` | Oldest token, in hours, that can be flagged |
| `WATCH_LIQ` | `1000` | Below this liquidity in USD a token gets no wallet lookups and no risk check |
| `BACKFILL_BLOCKS` | `86400` | Blocks to read back on a fresh database (roughly one block per second) |
| `BOOST_CONTRACT` | none | Address of the deployed [boost contract](contracts/README.md). Leave unset to disable Boost |
| `RUST_LOG` | `info` | Log level |

</details>

## Test Boost locally

Boost changes placement in Trending. It has no effect on flags or the track record. See the [ranking rules](docs/boost.md) and [contract instructions](contracts/README.md).

For a UI-only walkthrough, open [sample mode without a wallet](http://localhost:5173/?mock=1&wallet=none). For an end-to-end test, build the frontend and install [Foundry](https://getfoundry.sh), `jq` and `curl`. Run `./scripts/boost-local.sh` from the repository root. It starts a local fork on port 8545 and a scanner on [port 8095](http://127.0.0.1:8095/), then uses test funds for three sample payments. Stop it with Ctrl-C.

With the SQLite CLI installed, `./scripts/boost-local.sh xscan.db` seeds the test from a copy of an existing database.

## Development and tests

A debug server (`cargo run --locked`) reads `web/dist` from disk. For hot reload on `main` or `boost`, check that the [Vite API proxy](web/vite.config.ts) points to `http://127.0.0.1:8090`. Run the scanner and Vite in separate terminals, then open the Vite URL without `?mock=1`.

```sh
(cd web && npm ci && npm run typecheck && npm run build)
cargo test --locked --lib -- --skip goplus_live
python3 -m unittest discover -s tests
```

Run `node --test tests/*.mjs` with Node.js 24 for the Boost and clipboard unit tests. The optional dialog test (`node --test tests/boost_dialog.cjs`) also needs jsdom 29 and esbuild 0.28 on `NODE_PATH`.

Run `cargo test --locked --lib goplus_live` separately to exercise the external GoPlus API. The service can rate-limit requests.

## Contributing

For bug reports, include the branch, commit, steps to reproduce and expected behavior. For UI changes, include desktop and mobile screenshots. Keep API credentials, local databases and private wallet data out of reports and commits.

## Deploy with systemd

Run one writer per SQLite database. The [systemd service](deploy/xscan.service) runs as the `xscan` user and stores state in `/var/lib/xscan`. On a Linux host with systemd, build the release binary first, then run these commands once.

```sh
sudo useradd --system --shell /usr/sbin/nologin xscan
sudo install -m 755 target/release/xscan /usr/local/bin/xscan
sudo install -m 600 .env.example /etc/xscan.env
sudo install -m 644 deploy/xscan.service /etc/systemd/system/xscan.service
sudo systemctl daemon-reload
sudo systemctl enable --now xscan
journalctl -u xscan -f
```

Set your own domain in the [Caddy example](deploy/Caddyfile) and keep the application bound to loopback. The event stream needs unbuffered responses. For upgrades, replace the binary and restart the service with the same database.

### Backups

The chain alone cannot reproduce the original flag decisions. Use SQLite's backup command to capture committed changes, including those still in the write-ahead log.

```sh
sudo -u xscan sqlite3 /var/lib/xscan/xscan.db ".backup '/var/lib/xscan/backup-$(date +%F-%H%M%S).db'"
```

Keep a copy off the host. To restore, stop the service, place the backup at a fresh path owned by `xscan`, set `DB_PATH` in `/etc/xscan.env` to that path and start the service.

## License

Xscan's code and documentation are available under the [MIT License](LICENSE). Third-party dependencies, token logos and external data retain their respective terms.
