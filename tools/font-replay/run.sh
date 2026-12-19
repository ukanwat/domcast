#!/bin/bash
# The platform-font recording check (check.mjs) in the live lab's container image (tools/live-lab/
# local.sh builds it): records with all fonts, replays in a Chromium that has Liberation Serif only.
#   run.sh <Linux domcast binary> <outDir>
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); REPO=$(cd "$HERE/../.." && pwd)
BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); mkdir -p "$2"; OUT=$(cd "$2" && pwd)
docker image inspect domcast-lab:run >/dev/null 2>&1 || docker build -q --target run -t domcast-lab:run "$REPO/tools/live-lab/local" >/dev/null
docker run --rm --init --network none --memory 2g --memory-swap 2g --cpus 2 --shm-size 512m \
  -v "$HERE:/check:ro" -v "$REPO/crates/domcast-cli/assets:/assets:ro" -v "$BIN:/domcast:ro" -v "$OUT:/out" domcast-lab:run bash -c '
  mkdir -p /few && cp "$(fc-list -f "%{file}\n" "Liberation Serif:style=Regular" | head -1)" /few/
  # The machine'"'"'s own fontconfig rules (/etc/fonts/conf.d), other font directories.
  cat > /few/fonts.conf <<X
<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig><dir>/few</dir><include ignore_missing="yes">/etc/fonts/conf.d</include><cachedir>/tmp/fc-few</cachedir></fontconfig>
X
  echo "the replay browser has: $(FONTCONFIG_FILE=/few/fonts.conf fc-list : family | sort -u | tr "\n" ";")"
  node /check/check.mjs /domcast /usr/bin/chromium /assets/player.min.js /out /few/fonts.conf'
