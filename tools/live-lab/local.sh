#!/bin/bash
# The live lab on one Mac, free: the remote side (domcast live, its Chromium and sound, the lab
# site, the probe) in one capped OrbStack/Docker container behind a shaped link (~160 ms RTT,
# jitter, 1.5 MB/s, scripted slow spells); the viewer is one muted Chrome on the Mac.
#   local.sh up                     images, container, link
#   local.sh build <rev>            Linux release binary of a git revision (cached by commit)
#   local.sh start <rev> [url]      (re)starts the remote side with that build; prints nothing secret
#   local.sh run <rev> [outDir]     build + start + live run + real run + scorecard
#   local.sh live <rev> <out> / real <out> <a live run>   the two halves: to compare revisions, score
#                                   several live runs against the same real runs (score.py <real> <live>)
#   local.sh spell [KB/s] [s]       a slow spell on the link (default 75 KB/s for 5 s)
#   local.sh link                   the viewer link (holds the session token)
#   local.sh down [all]             removes the container (all: also the build volume and images)
# Env: LAB_WORK (binaries and runs, default ~/.cache/domcast-lab), LAB_CPUS (3), LAB_MEM (3g),
# RTT / JITTER / KBPS, LAB_HEAVY (a wrapper command for the build), CARGO_REGISTRY (an existing
# registry to build offline from), TRACE=1 (stream log).
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); REPO=$(cd "$HERE/../.." && pwd)
WORK=${LAB_WORK:-$HOME/.cache/domcast-lab}; C=domcast-lab; VOL=domcast-lab-target
mkdir -p "$WORK/bin" "$WORK/runs"
load() { sysctl -n vm.loadavg | awk '{print int($2)}'; }
calm() { for _ in $(seq 60); do [ "$(load)" -lt "${1:-12}" ] && return; sleep 5; done; echo "local.sh: load stays at $(load)" >&2; exit 1; }
sha() { git -C "$REPO" rev-parse --short=7 "$1^{commit}"; }
build() {
  local s; s=$(sha "$1"); [ -x "$WORK/bin/domcast-$s" ] && return
  docker image inspect $C:build >/dev/null 2>&1 || docker build -q --target build -t $C:build "$HERE/local" >/dev/null
  docker rm -f $C-build >/dev/null 2>&1 || true
  local reg=(); [ -n "${CARGO_REGISTRY:-}" ] && reg=(-v "$CARGO_REGISTRY:/usr/local/cargo/registry:ro" -e CARGO_NET_OFFLINE=true)
  # One target volume for every revision: the fresh mtimes make cargo rebuild the workspace's
  # own crates each time and only those.
  git -C "$REPO" archive --format=tar "$s" Cargo.toml Cargo.lock crates skills > "$WORK/src-$s.tar"
  ${LAB_HEAVY:-} docker run --rm --name $C-build --cpus 4 --memory 6g --memory-swap 6g -v $VOL:/target "${reg[@]}" \
    -v "$WORK:/work" -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=4 -e CARGO_INCREMENTAL=0 $C:build bash -c "
      mkdir /src && cd /src && tar xmf /work/src-$s.tar &&
      cargo build --release --manifest-path crates/domcast-cli/Cargo.toml --no-default-features --features stream,tiles,audio &&
      cp /target/release/domcast /work/bin/domcast-$s.tmp && mv /work/bin/domcast-$s.tmp /work/bin/domcast-$s" > "$WORK/build-$s.log" 2>&1 ||
    { tail -20 "$WORK/build-$s.log" >&2; exit 1; }
  rm -f "$WORK/src-$s.tar"; echo "built $s"
}
up() {
  docker image inspect $C:run >/dev/null 2>&1 || docker build -q --target run -t $C:run "$HERE/local" >/dev/null
  docker rm -f $C >/dev/null 2>&1 || true
  # The media page's video: any short mp4 (the repo's sample).
  [ -f "$HERE/site/clip.mp4" ] || cp "$REPO/site/public/rec/agent-run.mp4" "$HERE/site/clip.mp4"
  docker run -d --init --name $C --cpus "${LAB_CPUS:-3}" --memory "${LAB_MEM:-3g}" --memory-swap "${LAB_MEM:-3g}" --shm-size 512m --cap-add NET_ADMIN \
    -e RTT -e JITTER -e KBPS -v "$HERE:/root/lab:ro" -v "$WORK/bin:/root/bin:ro" \
    -p 127.0.0.1:8080:8080 -p 127.0.0.1:8787:8787 -p 127.0.0.1:8788:8788 -p 127.0.0.1:9100:9100 $C:run sleep infinity >/dev/null
  docker exec $C bash /root/lab/local/net.sh on
  echo "lab up: $(docker exec $C chromium --version 2>/dev/null)"
}
start() { # <rev> [url]
  local s; s=$(sha "$1"); [ -x "$WORK/bin/domcast-$s" ] || { echo "no build of $s" >&2; exit 1; }
  # The same Chromium flags for every revision (Chromium honours only the last --disable-features).
  docker exec -e TRACE="${TRACE:-0}" -e LAB_URL="${2:-}" -e CHROME_ARGS=--disable-features=Translate,MediaRouter,OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints \
    $C bash -c "pulseaudio --check 2>/dev/null || pulseaudio --start --exit-idle-time=-1 2>/dev/null; bash /root/lab/start-remote.sh http://127.0.0.1:8788 /root/bin/domcast-$s" | sed 's/t=[0-9a-f]*/t=…/g'
}
link() { echo "http://127.0.0.1:8788/#$(docker exec $C grep -o 't=[0-9a-f]*' /root/live.log | head -1)&ws=ws://127.0.0.1:8787/"; }
# The Mac's load and received MB, every 5 s, next to a run.
watch_load() { while :; do echo "$(date +%s) $(sysctl -n vm.loadavg) $(netstat -ibn | awk '$1 ~ /^en/ && $3 ~ /Link/ {s+=$7} END{printf "%d", s/1e6}')"; sleep 5; done > "$1"; }
lab() { # <out> <lab.mjs args...>: one driver run, with its load
  local out=$1; shift; calm; watch_load "$out.load" & local lp=$!; disown $lp
  local rc=0; node "$HERE/lab.mjs" "$@" > "$out.log" 2>&1 || rc=$?
  kill $lp 2>/dev/null || true
  [ $rc = 0 ] || { tail -5 "$out.log" | sed 's/t=[0-9a-f]*/t=…/g' >&2; exit 1; }
  echo "$(basename "$out"): peak load $(awk '{print $3}' "$out.load" | sort -n | tail -1), exceptions $(cat "$out/console.jsonl" 2>/dev/null | wc -l | tr -d ' ')"
}
# Without the page's checkpoints a run cannot show a missing effect: no run then.
probed() { for _ in 1 2 3 4 5 6; do curl -s -m 5 http://127.0.0.1:9100/lab | grep -q '"counter"' && return; sleep 1; done; echo "local.sh: the probe does not see the lab page" >&2; exit 1; }
live() { build "$1"; mkdir -p "$(dirname "$2")"; start "$1" > "$2.start"; probed; lab "$2" live "$(link)" http://127.0.0.1:9100 "$2"; }
real() { # <out> <a live run: its viewport>
  local w h; read -r w h < <(python3 -c "import json;o=json.load(open('$2/meta.json'))['off'];print(round(o['w']),round(o['h']))")
  mkdir -p "$(dirname "$1")"; lab "$1" real http://127.0.0.1:8080/ "$1" "$w" "$h"
}
run() {
  local out=${2:-$WORK/runs/$(sha "$1")-$(date +%H%M%S)}; mkdir -p "$out"
  live "$1" "$out/live"; real "$out/real" "$out/live"
  python3 "$HERE/score.py" "$out/real" "$out/live" --json "$out/score.json" --md "$out/score.md"
}
case ${1:-} in
up) up;; build) build "$2";; start) start "$2" "${3:-}";; run) run "$2" "${3:-}";; live) live "$2" "$3";; real) real "$2" "$3";; link) link;;
spell) docker exec $C bash /root/lab/local/net.sh spell "${2:-75}" "${3:-5}";;
down) docker rm -f $C $C-build >/dev/null 2>&1 || true; [ "${2:-}" = all ] && { docker volume rm $VOL; docker rmi $C:run $C:build; } || true;;
*) sed -n '2,19p' "$0"; exit 2;;
esac
