#!/bin/bash
# In the container: the viewer's link as a long one (India - Frankfurt), both ways. Only the lab's
# own ports are shaped, so the remote Chrome loads the internet at full speed, as on a server.
#   net.sh on             RTT ms / jitter ms / down KB/s from $RTT $JITTER $KBPS
#   net.sh spell <KB/s> <seconds>   a slow spell, then back to normal
#   net.sh off | show
RTT=${RTT:-160}; JITTER=${JITTER:-15}; KBPS=${KBPS:-1500}; HALF=$((RTT / 2)); J=$((JITTER / 2))
PORTS="8080 8787 8788 9100"
# netem's limit is in packets: what the delay holds plus ~400 ms of queue, like a home router's.
lim() { echo $(( $1 * (HALF + 400) / 1500 + 20 )); }
# With `rate`, netem releases packets in order: jitter never looks like loss to TCP.
down() { echo "netem delay ${HALF}ms ${J}ms 25% rate $(($1 * 8))kbit limit $(lim "$1")"; }
case $1 in
on)
  tc qdisc del dev eth0 root 2>/dev/null; tc qdisc del dev eth0 ingress 2>/dev/null; ip link del ifb0 2>/dev/null
  set -e
  ethtool -K eth0 tso off gso off gro off
  tc qdisc add dev eth0 root handle 1: prio bands 4 priomap 1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1
  tc qdisc add dev eth0 parent 1:4 handle 40: $(down "$KBPS")
  ip link add ifb0 type ifb; ip link set ifb0 up
  tc qdisc add dev eth0 handle ffff: ingress
  tc qdisc add dev ifb0 root netem delay ${HALF}ms ${J}ms 25% rate $((KBPS * 8))kbit limit 1000
  for p in $PORTS; do
    tc filter add dev eth0 parent 1: protocol ip prio 1 u32 match ip sport "$p" 0xffff flowid 1:4
    tc filter add dev eth0 parent ffff: protocol ip prio 1 u32 match ip dport "$p" 0xffff action mirred egress redirect dev ifb0
  done;;
spell)
  tc qdisc change dev eth0 parent 1:4 handle 40: $(down "$2"); echo "$(date +%s%3N) slow $2 KB/s"
  sleep "$3"
  tc qdisc change dev eth0 parent 1:4 handle 40: $(down "$KBPS"); echo "$(date +%s%3N) normal $KBPS KB/s";;
off) tc qdisc del dev eth0 root; tc qdisc del dev eth0 ingress; ip link del ifb0;;
show) tc -s qdisc show dev eth0; tc -s qdisc show dev ifb0;;
esac
