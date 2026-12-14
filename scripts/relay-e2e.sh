#!/usr/bin/env bash
# End-to-end check of the push relay, entirely on this machine: the daemon's relay client →
# `wrangler dev` (services/relay, throwaway HANDLE_KEY and APNs key) → a mock APNs that the Rust
# test serves. Checks the payload, headers, signed provider token, and 410 → device dropped.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$PWD/scripts/swiftpm:/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
RELAY_PORT=${RELAY_PORT:-8787}
APNS_PORT=${APNS_PORT:-8789}

work=$(mktemp -d)
set -m # own process group for wrangler, so cleanup also stops workerd
cleanup() { [[ -n ${pid:-} ]] && kill -- "-$pid" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT

openssl ecparam -name prime256v1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt > "$work/key.p8"
{
  printf 'APNS_KEY_P8="%s"\n' "$(awk '{printf "%s\\n", $0}' "$work/key.p8")"
  echo "APNS_KEY_ID=E2ETESTKEY"
  echo "APNS_TEAM_ID=E2ETEAM123"
  echo "HANDLE_KEY=$(openssl rand -base64 32)"
  echo "APNS_ENDPOINT=http://127.0.0.1:$APNS_PORT"
} > "$work/env"

[[ -d services/relay/node_modules ]] || (cd services/relay && npm install --silent)
(cd services/relay && exec npx wrangler dev --local --ip 127.0.0.1 --port "$RELAY_PORT" \
  --env-file "$work/env" --persist-to "$work/state" > "$work/wrangler.log" 2>&1) &
pid=$!

for _ in $(seq 1 60); do
  curl -s -o /dev/null "http://127.0.0.1:$RELAY_PORT/" && break
  sleep 0.5
done
curl -s -o /dev/null "http://127.0.0.1:$RELAY_PORT/" || { cat "$work/wrangler.log"; exit 1; }

status=0
SHEDBELL_E2E_RELAY="http://127.0.0.1:$RELAY_PORT" SHEDBELL_E2E_APNS_PORT=$APNS_PORT \
  cargo test -q -p shedbell relay_end_to_end -- --ignored --nocapture || status=$?
echo "--- relay log"
grep -E '^\[|POST /v1' "$work/wrangler.log" || tail -20 "$work/wrangler.log"
exit $status
