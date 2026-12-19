#!/bin/bash
# Lab, sandbox side: (re)starts the site (8080), domcast live (8787/8788) and the probe (9100).
# usage: start-remote.sh <viewer origin (the 8788 preview URL)> [domcast binary]
ALLOW=$1; BIN=${2:-~/dc/target/release/domcast}
pkill -f 'lab/server.mjs'; pkill -f 'probe.mjs'; pkill -f 'domcast[^ ]* live http'  # any binary name
for i in $(seq 1 40); do ss -ltn | grep -qE ':(878[78]|8080|9100) ' || break; sleep 0.5; done
pkill -9 -f 'domcast[^ ]* live http'; pkill -9 -f domcast-chrome; sleep 0.5
cd ~
setsid nohup node ~/lab/server.mjs 8080 0.0.0.0 > ~/lab-site.log 2>&1 < /dev/null &
setsid nohup node ~/lab/probe.mjs 9100 > ~/lab-probe.log 2>&1 < /dev/null &
CHROME_NO_SANDBOX=1 DOMCAST_EXPERIMENTAL=1 DOMCAST_STREAM_LOG=${TRACE:-0} setsid nohup $BIN live "${LAB_URL:-http://localhost:8080/}" --host 0.0.0.0 --allow-origin "$ALLOW" --idle-exit 60m --deadline 170m > ~/live.log 2>&1 < /dev/null &
for i in $(seq 1 60); do grep -qE 'open:|rror' ~/live.log 2>/dev/null && break; sleep 0.5; done
cat ~/live.log
