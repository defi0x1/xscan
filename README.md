# Xscan

Xscan tracks new tokens on X Layer and records what happens in the 24 hours after each token meets a set of trading and liquidity thresholds. You can inspect the trades, compare wallet counts and see how many flagged tokens doubled or lost 90% of their value.

**Project status — December 2026.** The hosted live service has been retired. You can still explore the interface with sample data, browse a historical snapshot or run your own collector.

![Xscan discovery feed showing token age, liquidity, volume and trading activity](docs/shots/feed-dark.png)

## Try the interface

Use Node.js 24 and npm. From the repository root, run the following commands.

```sh
cd web
npm ci
npm run dev
```

Open [the sample feed](http://localhost:5173/?mock=1). If Vite prints a different port, use that port and keep `?mock=1`. This mode generates data in the browser and needs no Rust server, API keys or wallet. The default Vite proxy still points to the retired backend.

Press **/** to search by name, symbol or contract address. Open a token to inspect its pools and candles, then star it to save it in this browser. Switch to **Track record** to compare peak and 24-hour results. The interface supports English and Chinese.

For UI testing, try the [empty feed](http://localhost:5173/?mock=1&state=empty), [delayed feed](http://localhost:5173/?mock=1&state=late) or [request error](http://localhost:5173/?mock=1&state=error).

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

## Configuration

All settings are optional. The process reads environment variables directly. Copy [.env.example](.env.example) to a private file if you use an environment loader. Xscan does not load it automatically. Without OKX credentials, GoPlus and GeckoTerminal can still provide some risk data.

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

## Test Boost locally

Boost changes placement in Trending. It has no effect on flags or the track record. See the [ranking rules](docs/boost.md) and [contract instructions](contracts/README.md).

For a UI-only walkthrough, open [sample mode without a wallet](http://localhost:5173/?mock=1&wallet=none). For an end-to-end test, build the frontend and install [Foundry](https://getfoundry.sh), `jq` and `curl`. Run `./scripts/boost-local.sh` from the repository root. It starts a local fork on port 8545 and a scanner on [port 8095](http://127.0.0.1:8095/), then uses test funds for three sample payments. Stop it with Ctrl-C.

With the SQLite CLI installed, `./scripts/boost-local.sh xscan.db` seeds the test from a copy of an existing database.

## Development and tests

A debug server (`cargo run --locked`) reads `web/dist` from disk. Rebuild the frontend and reload the page to see changes. For hot reload against your own API, change the proxy target in [web/vite.config.ts](web/vite.config.ts) to `http://127.0.0.1:8090`.

```sh
(cd web && npm ci && npm run typecheck && npm run build)
cargo test --locked --lib -- --skip goplus_live
python3 -m unittest discover -s tests
```

Run `cargo test --locked --lib goplus_live` separately to exercise the external GoPlus API. The service can rate-limit requests.

For bug reports, include the branch, commit, steps to reproduce and expected behavior. For UI changes, include desktop and mobile screenshots. Keep API credentials, local databases and private wallet data out of reports and commits.

## Self-hosting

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
