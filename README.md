# Xscan

Live web app that lists new X Layer tokens with real trading and keeps a public record of how each one did.
One Rust process, one SQLite file. [SPEC.md](SPEC.md) has the exact definitions behind every number.

## Run

    (cd web && npm ci && npm run build)
    cargo build --release
    ./target/release/xscan

The frontend (React, Vite) is built first because the binary embeds `web/dist`.

Open http://127.0.0.1:8090. It needs no keys, only internet access: without OKX credentials risk data comes from
GoPlus alone, and the fields only OKX has show "no data". A fresh database first reads back a full day of blocks, which takes about an hour.

A debug build (`cargo run`) reads `web/dist` from disk: after `npm run build` only a page reload is needed.

## Settings

Environment variables, all optional. The app does not read `.env` itself: `set -a; . ./.env; set +a`.

| Variable | Default | Meaning |
|---|---|---|
| `RPC_URLS` | `https://rpc.xlayer.tech,https://xlayerrpc.okx.com` | X Layer RPC endpoints, comma-separated |
| `DB_PATH` | `xscan.db` | SQLite file |
| `LISTEN` | `127.0.0.1:8090` | Address of the web server |
| `OKX_KEY`, `OKX_SECRET`, `OKX_PASSPHRASE` | none | OKX API credentials for risk data; used only when all three are set |
| `MIN_LIQ` | `10000` | Liquidity in USD needed for a flag |
| `MIN_BUYERS` | `40` | Distinct buyers needed for a flag |
| `MIN_SELLERS` | `10` | Distinct sellers needed for a flag, developer excluded |
| `MAX_AGE_H` | `6` | Oldest token, in hours, that can be flagged |
| `WATCH_LIQ` | `1000` | Below this liquidity in USD a token gets no wallet lookups and no risk check |
| `BACKFILL_BLOCKS` | `86400` | Blocks to read back on a fresh database (1 block = 1 second) |
| `BOOST_CONTRACT` | none | Address of the deployed [boost contract](contracts/README.md); without it there is no boost feature. The server does not start when the address is wrong |
| `RUST_LOG` | `info` | Log level |

## Boosts on your own machine

`./scripts/boost-local.sh` starts a local copy of X Layer, the boost contract and the server on http://127.0.0.1:8095, and
boosts three real tokens with test money. Ctrl-C stops everything. Give it an existing database for a full feed:
`./scripts/boost-local.sh xscan.db` works on a copy. It needs [Foundry](https://getfoundry.sh) and `jq`.

## Tune the limits before launch

A token is flagged at most once and its flag is never removed: the flags are the public track record. Try other limits
on a separate file, and start the public one only when they are settled:

    DB_PATH=tuning.db MIN_LIQ=5000 cargo run --release

## Deploy

On a Linux server with systemd and [Caddy](https://caddyserver.com). Building needs Rust and Node.js; the server
itself needs only the binary:

    (cd web && npm ci && npm run build)
    cargo build --release
    sudo useradd --system --shell /usr/sbin/nologin xscan
    sudo install -m 755 target/release/xscan /usr/local/bin/xscan
    sudo install -m 600 .env.example /etc/xscan.env
    sudo install -m 644 deploy/xscan.service /etc/systemd/system/xscan.service
    sudo systemctl daemon-reload
    sudo systemctl enable --now xscan
    journalctl -u xscan -f

The database is `/var/lib/xscan/xscan.db`. For HTTPS, put your domain in [deploy/Caddyfile](deploy/Caddyfile), add it to
`/etc/caddy/Caddyfile` and run `sudo systemctl reload caddy`. Keep `LISTEN` on 127.0.0.1 so that only Caddy is public.

To update, build the frontend and then the binary, install the binary again and run `sudo systemctl restart xscan`. It continues from the last saved block.

## Back up

The track record cannot be rebuilt from the chain, so copy it off the server regularly. This is safe while the app runs;
copying only the `.db` file is not, because recent writes are in the `-wal` file next to it:

    sudo -u xscan sqlite3 /var/lib/xscan/xscan.db "VACUUM INTO '/var/lib/xscan/backup-$(date +%F).db'"

To restore, stop the service, delete `xscan.db-wal` and `xscan.db-shm`, put the copy in place of `xscan.db` (owner
`xscan`) and start the service.

## Production

- Frontend: Cloudflare Pages project `xscan`. `cd web && npm run build && npx wrangler pages deploy dist --project-name xscan --branch main`. The Pages secret `BACKEND_URL` points to the server.
- Backend: Fly.io app `xscan-api`, one machine in Singapore with the database on volume `data`. `fly deploy --app xscan-api --ha=false`. Never scale it past one machine: each would keep its own track record.
- Keys: `fly secrets set OKX_KEY=... OKX_SECRET=... OKX_PASSPHRASE=... --app xscan-api`.
- To replace the database, upload it as `/data/seed.db` (`fly ssh sftp put`) and restart the machine.
- `npm run dev` uses the production API.
