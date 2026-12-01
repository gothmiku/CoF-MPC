#!/usr/bin/env bash
# Runs the iroh tunnel through the netns NAT lab and prints measured numbers.
#
# Prerequisites (Linux, root):
#   cargo build --release -p gs-transport-iroh --example tunnel_bench
#   cargo install iroh-relay --version 1.5.0 --features server --locked
#   iproute2, nft
#
#   sudo ./lab/matrix.sh            # every NAT pair, 5 runs each
#   sudo ./lab/matrix.sh cone cone  # a single pair
#
# The relay runs over plain HTTP inside gsrelay: the lab has no PKI, and iroh
# only uses TLS for https/ws relay URLs. Production relays are https; see
# docs/RELAY.md.
#
# Every number printed is measured on this machine. Nothing is estimated.

set -euo pipefail
cd "$(dirname "$0")/.."

REPO=$PWD
BENCH=$REPO/target/release/examples/tunnel_bench
RUNS=${RUNS:-5}
COUNT=${COUNT:-300}
SIZE=${SIZE:-512}
RELAY_HOST=relay.gslab
RELAY_IP=10.0.0.4
WORK=$(mktemp -d)

die() { echo "error: $*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "run as root"
[ -x "$BENCH" ] || die "build the bench first: cargo build --release -p gs-transport-iroh --example tunnel_bench"
command -v iroh-relay >/dev/null || die "install the relay first: cargo install iroh-relay --version 1.5.0 --features server --locked"

cleanup() {
  ./lab/netns.sh down >/dev/null 2>&1 || true
}
trap cleanup EXIT

"$REPO/lab/netns.sh" down >/dev/null 2>&1 || true

# --- relay config --------------------------------------------------------
cat > "$WORK/relay.toml" <<EOF
enable_relay = true
http_bind_addr = "0.0.0.0:80"
enable_quic_addr_discovery = false
EOF

# Each namespace needs its own resolv/hosts view for the relay hostname.
set_hosts() {
  local ns=$1
  mkdir -p "/etc/netns/$ns"
  echo "$RELAY_IP $RELAY_HOST" > "/etc/netns/$ns/hosts"
}

run_pair() {
  local host_nat=$1 client_nat=$2
  "$REPO/lab/netns.sh" up "$host_nat" "$client_nat" >/dev/null
  set_hosts gshost
  set_hosts gsclient

  ip netns exec gsrelay iroh-relay --config-path "$WORK/relay.toml" \
    >"$WORK/relay.log" 2>&1 &
  local relay_pid=$!
  sleep 2

  ip netns exec gshost "$BENCH" host \
    --relay "http://$RELAY_HOST" \
    --ticket-file "$WORK/ticket" --seconds 120 \
    >"$WORK/host.log" 2>&1 &
  local host_pid=$!

  local waited=0
  while [ ! -s "$WORK/ticket" ]; do
    sleep 0.5
    waited=$((waited + 1))
    [ "$waited" -lt 60 ] || die "host never published a ticket (see $WORK/host.log)"
  done
  local ticket
  ticket=$(cat "$WORK/ticket")

  local run=1
  while [ "$run" -le "$RUNS" ]; do
    ip netns exec gsclient "$BENCH" client \
      --ticket "$ticket" --relay "http://$RELAY_HOST" \
      --count "$COUNT" --size "$SIZE" --interval-ms 10 --connect-timeout 25 \
      >"$WORK/client-$run.log" 2>&1 || true
    local line
    line=$(grep -o 'RESULT {.*}' "$WORK/client-$run.log" | tail -1 || true)
    printf '%s\t%s\t%s\n' "$host_nat" "$client_nat" "${line:-RESULT {}}"
    run=$((run + 1))
  done

  kill "$host_pid" 2>/dev/null || true
  kill "$relay_pid" 2>/dev/null || true
  wait "$host_pid" 2>/dev/null || true
  wait "$relay_pid" 2>/dev/null || true
  "$REPO/lab/netns.sh" down >/dev/null
}

PAIRS=()
if [ $# -ge 2 ]; then
  PAIRS+=("$1 $2")
else
  PAIRS=(cone cone cone symmetric symmetric cone symmetric symmetric cgnat cone cone cgnat)
fi

echo "host_nat	client_nat	measurement"
for pair in "${PAIRS[@]}"; do
  # shellcheck disable=SC2086
  run_pair $pair
done

echo
echo "raw logs: $WORK"
