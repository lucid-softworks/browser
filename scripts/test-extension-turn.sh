#!/usr/bin/env bash
# Exercise a real authenticated TURN relay on Linux. Keep the loopback-only
# fixture and its test credentials inside a fresh network namespace.
set -euo pipefail
cd "$(dirname "$0")/.."

# Build before isolating the network so Cargo can fetch dependencies.
binary=$(cargo test --locked -p engine --lib --no-run --message-format=json |
    python3 -c '
import json, sys
artifacts = [json.loads(line) for line in sys.stdin]
print(next(a["executable"] for a in artifacts
           if a.get("executable") and a["target"]["name"] == "engine"
           and a["profile"]["test"]))
')
export TEST_TURN_PORT=34780
exec unshare --user --map-root-user --net bash -euo pipefail -s -- "$binary" <<'RELAY'
ip link set lo up
work=$(mktemp -d)
turnserver -n --listening-ip=127.0.0.1 --relay-ip=127.0.0.1 \
    --listening-port="$TEST_TURN_PORT" --no-tls --no-dtls --no-tcp --no-tcp-relay \
    --allow-loopback-peers --no-multicast-peers --no-cli --pidfile="$work/pid" \
    --realm=fixture.test --lt-cred-mech --user=fixture:local-only \
    --userdb="$work/test.db" --log-file=stdout >"$work/log" 2>&1 &
pid=$!
cleanup_relay() {
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    rm -rf -- "$work"
}
trap cleanup_relay EXIT
# Wait for coturn to bind its UDP socket, including on slower CI machines.
for _ in {1..100}; do
    kill -0 "$pid" 2>/dev/null || { cat "$work/log"; exit 1; }
    if ss -H -lun "sport = :$TEST_TURN_PORT" | grep '127.0.0.1' >/dev/null; then
        "$1" --ignored --exact extensions::tests::rtc_turn_relay_only
        exit
    fi
    sleep .05
done
cat "$work/log"
exit 1
RELAY
