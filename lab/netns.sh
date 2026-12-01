#!/usr/bin/env bash
# Builds the NAT lab topology used by lab/matrix.sh. Nothing here touches the
# real network: every interface is a veth inside a private namespace.
#
#   gsrelay  (10.0.0.4)      runs the iroh relay
#   gsrouter (10.0.0.1, 192.168.10.1, 192.168.20.1)
#   gshost   (192.168.10.2)  behind NAT "host"
#   gsclient (192.168.20.2)  behind NAT "client"
#
# Usage:
#   sudo ./lab/netns.sh up [host-nat] [client-nat]
#   sudo ./lab/netns.sh down
#
# NAT kinds:
#   cone       endpoint-independent mapping (plain masquerade)
#   symmetric  per-packet random source port (masquerade fully-random)
#   cgnat      same nft rule as symmetric; nothing is ever port-forwarded, so
#              an inbound direct path is impossible

set -euo pipefail

NSS=(gsrelay gsrouter gshost gsclient)

cleanup() {
  for ns in "${NSS[@]}"; do
    ip netns del "$ns" 2>/dev/null || true
  done
}

if [ "${1:-}" = down ]; then
  [ "$(id -u)" -eq 0 ] || { echo "must run as root" >&2; exit 1; }
  cleanup
  echo "topology down"
  exit 0
fi

if [ "${1:-}" != up ]; then
  echo "usage: $0 {up|down} [host-nat] [client-nat]" >&2
  exit 2
fi

[ "$(id -u)" -eq 0 ] || { echo "must run as root" >&2; exit 1; }

HOST_NAT=${2:-cone}
CLIENT_NAT=${3:-symmetric}

nat_flag() {
  case "$1" in
    cone) echo "" ;;
    symmetric|cgnat) echo "fully-random" ;;
    *) echo "unknown NAT kind: $1" >&2; exit 2 ;;
  esac
}

cleanup
for ns in "${NSS[@]}"; do ip netns add "$ns"; done

# --- links ---------------------------------------------------------------
ip link add v-relay type veth peer name v-router-a
ip link set v-relay netns gsrelay
ip link set v-router-a netns gsrouter

ip link add v-host type veth peer name v-router-b
ip link set v-host netns gshost
ip link set v-router-b netns gsrouter

ip link add v-client type veth peer name v-router-c
ip link set v-client netns gsclient
ip link set v-router-c netns gsrouter

ip -n gsrelay  addr add 10.0.0.4/24      dev v-relay
ip -n gsrouter addr add 10.0.0.1/24      dev v-router-a
ip -n gshost   addr add 192.168.10.2/24  dev v-host
ip -n gsrouter addr add 192.168.10.1/24  dev v-router-b
ip -n gsclient addr add 192.168.20.2/24  dev v-client
ip -n gsrouter addr add 192.168.20.1/24  dev v-router-c

ip -n gsrelay  link set v-relay up
ip -n gsrouter link set v-router-a up
ip -n gshost   link set v-host up
ip -n gsrouter link set v-router-b up
ip -n gsclient link set v-client up
ip -n gsrouter link set v-router-c up
for ns in "${NSS[@]}"; do ip -n "$ns" link set lo up; done

ip -n gshost   route add default via 192.168.10.1
ip -n gsclient route add default via 192.168.20.1
ip -n gsrouter sysctl -qw net.ipv4.ip_forward=1
for ns in gsrelay gshost gsclient; do
  ip -n "$ns" sysctl -qw net.ipv4.ip_forward=0
done

# --- NAT -----------------------------------------------------------------
# One postrouting chain, one rule per LAN, so both sides can emulate a
# different NAT behaviour at the same time.
HF=$(nat_flag "$HOST_NAT")
CF=$(nat_flag "$CLIENT_NAT")

{
  echo "table ip gsnat"
  echo "delete table ip gsnat"
  echo "table ip gsnat {"
  echo "  chain postrouting {"
  echo "    type nat hook postrouting priority srcnat; policy accept;"
  echo "    oifname \"v-router-a\" ip saddr 192.168.10.0/24 masquerade $HF"
  echo "    oifname \"v-router-a\" ip saddr 192.168.20.0/24 masquerade $CF"
  echo "  }"
  echo "}"
} | ip netns exec gsrouter nft -f -

cat <<EOF
topology up
  relay   gsrelay   10.0.0.4
  router  gsrouter  10.0.0.1 / 192.168.10.1 / 192.168.20.1
  host    gshost    192.168.10.2  (NAT: $HOST_NAT)
  client  gsclient  192.168.20.2  (NAT: $CLIENT_NAT)
EOF
