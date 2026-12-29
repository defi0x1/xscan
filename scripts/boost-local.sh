#!/usr/bin/env bash
# The whole boost feature on this machine: a fork of X Layer (anvil, port 8545), the contract, the server (port 8095) and
# three boosted tokens, on a PostgreSQL of its own. Nothing reaches the real chain. Ctrl-C stops everything and removes the
# database; the logs stay in a temporary folder, whose path is shown.
#
#   ./scripts/boost-local.sh
#
# It reads the last hour of X Layer, which holds only a few tokens. Set BACKFILL_BLOCKS for more; one block is one second.
#
# Needs Docker, Foundry, jq and a built frontend (cd web && npm ci && npm run build).
# The fork gets no new trades, so the Trending bar empties within the hour: start again for fresh ones.
set -euo pipefail
cd "$(dirname "$0")/.."

RPC=http://127.0.0.1:8545
SITE=http://127.0.0.1:8095
TREASURY=0x000000000000000000000000000000000000b005
# anvil's test accounts. anvil signs for them, so no key is needed here.
PAYERS=(0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 0x70997970C51812dc3A010C7d01b50e0d17dc79C8 0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC)
PACKS=(10 60 200)

for port in 8545 8095; do
  if lsof -nP -iTCP:$port -sTCP:LISTEN >/dev/null; then
    echo "Port $port is in use." >&2
    exit 1
  fi
done

tmp=$(mktemp -d)
db=$(docker run -d --rm -e POSTGRES_USER=xscan -e POSTGRES_PASSWORD=xscan -p 127.0.0.1::5432 postgres:18-alpine)
anvil_pid=
server_pid=
stop() {
  if [ -n "$server_pid" ]; then kill "$server_pid" 2>/dev/null || true; fi
  if [ -n "$anvil_pid" ]; then kill "$anvil_pid" 2>/dev/null || true; fi
  wait
  docker stop -t 1 "$db" >/dev/null
}
trap stop EXIT
trap 'exit 130' INT TERM

# Ends the script when a program it started has ended.
check() {
  if ! kill -0 "$1" 2>/dev/null; then
    echo "A program stopped, see $tmp" >&2
    tail -n 5 "$tmp"/*.log >&2
    exit 1
  fi
}

until docker exec "$db" pg_isready -q -U xscan -h 127.0.0.1; do sleep 1; done
DATABASE_URL="postgres://xscan:xscan@$(docker port "$db" 5432/tcp)/xscan"

# Runs the server with the given extra settings.
start_server() {
  env "$@" DATABASE_URL="$DATABASE_URL" LISTEN=127.0.0.1:8095 BACKFILL_BLOCKS="${BACKFILL_BLOCKS:-3600}" \
    "${CARGO_TARGET_DIR:-server/target}/debug/xscan" >>"$tmp/server.log" 2>&1 &
  server_pid=$!
}

# Waits until the feed is up to date and the jq condition holds; after that long in seconds it goes on anyway.
feed='{}'
wait_feed() {
  local left=$2
  while [ "$left" -gt 0 ]; do
    check $server_pid
    feed=$(curl -sf $SITE/api/tokens || echo '{}')
    if echo "$feed" | jq -e '.lag_secs != null and .lag_secs < 30' >/dev/null; then
      if echo "$feed" | jq -e "$1" >/dev/null; then return; fi
      left=$((left - 1))
    fi
    sleep 1
  done
}

cargo build --manifest-path server/Cargo.toml
# The history comes from the real chain: through the fork every call becomes several, and the public endpoint would block us.
start_server BOOST_CONTRACT=
echo "Reading X Layer up to now. Logs: $tmp"
wait_feed 'all(.tokens[]; .liquidity_usd < 1000 or .wallets_complete)' 60
kill $server_pid
wait $server_pid 2>/dev/null || true
server_pid=

anvil --fork-url https://xlayerrpc.okx.com --chain-id 196 --block-time 1 --port 8545 >"$tmp/anvil.log" 2>&1 &
anvil_pid=$!
until cast block-number --rpc-url $RPC >/dev/null 2>&1; do
  check $anvil_pid
  sleep 1
done

# FOUNDRY_BROADCAST: this deployment must not end up among the records of real ones.
if ! (cd contracts && TREASURY=$TREASURY FOUNDRY_BROADCAST="$tmp/broadcast" forge script script/Deploy.s.sol \
  --rpc-url $RPC --broadcast --unlocked --sender "${PAYERS[0]}" >"$tmp/deploy.log" 2>&1); then
  cat "$tmp/deploy.log" >&2
  exit 1
fi
contract=$(jq -r '.transactions[0].contractAddress' "$tmp/broadcast/Deploy.s.sol/196/run-latest.json")

start_server RPC_URLS=$RPC BOOST_CONTRACT="$contract"
# The lowest ranks of the Trending bar, so that one can see what a boost does.
ranked='[.tokens[] | select(.trending_rank)] | sort_by(-.trending_rank)[:3]'
wait_feed "$ranked | length == 3" 30

okb_usd=$(curl -sf $SITE/api/boosts | jq .okb_usd)
i=0
for token in $(echo "$feed" | jq -r "$ranked[].address"); do
  gwei=$(jq -n "${PACKS[$i]} / $okb_usd * 1e9 | ceil")
  cast send --rpc-url $RPC --unlocked --from "${PAYERS[$i]}" "$contract" "boost(address)" "$token" --value "${gwei}gwei" >/dev/null
  echo "Paid \$${PACKS[$i]} for $token"
  i=$((i + 1))
done
if [ $i -lt 3 ]; then echo "Only $i tokens qualify right now."; fi

echo
echo "Site      $SITE"
echo "Chain     $RPC (chain 196)"
echo "Contract  $contract"
echo "Treasury  $TREASURY"
echo "Logs      $tmp"
echo
echo "Pay for another one:"
echo "  cast send --rpc-url $RPC --unlocked --from ${PAYERS[0]} $contract \"boost(address)\" <token> --value 0.5ether"
echo
echo "Ctrl-C stops everything."
while :; do
  check $anvil_pid
  check $server_pid
  sleep 1
done
