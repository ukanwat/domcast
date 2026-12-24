#!/usr/bin/env bash
# Rebuilds everything the site shows: the player bundle, every recording, the patched,
# redacted and diffed files made from them, and the README GIF. Every file is made by the
# domcast CLI from this repo; nothing is hand-edited. Each one must pass
# `domcast verify --browser --player` with the player the site ships, or the script fails.
#
# Every page recorded here is our own: Slackwater, a demo app in its own repo:
# https://github.com/ukanwat/slackwater (clone it next to this repo as domcast-demo-app)
# (static, MIT, OFL fonts), and the little to-do page next to this script.
#
#   DEMO_APP=<checkout of the demo app> site/recordings/make.sh   # needs Chrome, node + pnpm install
#
# DEMO_APP defaults to ../domcast-demo-app next to this repo.
# Inside a sandbox where Chrome's own sandbox can't start, run with CHROME_NO_SANDBOX=1.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
site="$root/site"
here="$site/recordings"
out="$site/public/rec"
assets="$site/public/assets"
domcast="${DOMCAST:-$root/target/release/domcast}"
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
demo_app="${DEMO_APP:-$root/../domcast-demo-app}"
export APP="http://127.0.0.1:8732"
mkdir -p "$out" "$assets" "$root/docs/media"
[ -f "$demo_app/build.mjs" ] || { echo "no demo app at $demo_app: set DEMO_APP" >&2; exit 1; }

if [ ! -x "$domcast" ]; then
  (cd "$root" && cargo build --release -p domcast-cli)
fi
export DOMCAST="$domcast"

# Player: the standalone bundle plus media.min.js (pixel tiles and media), steps.min.js
# (click-through) and studio.min.js (the page's presentation add-on), served side by side. All come from this repo's build.
# PLAYER_DIST=<dir> uses an already-built player instead (e.g. another checkout's packages/player/dist).
if [ -z "${PLAYER_DIST:-}" ]; then
  (cd "$root/packages/player" && pnpm build >/dev/null)
  PLAYER_DIST="$root/packages/player/dist"
fi
cp "$PLAYER_DIST/player.min.js" "$PLAYER_DIST/media.min.js" "$PLAYER_DIST/steps.min.js" "$PLAYER_DIST/studio.min.js" "$assets/"

# The demo app and the to-do page, served for as long as this script runs.
pids=()
trap 'kill "${pids[@]}" 2>/dev/null || true' EXIT
node "$demo_app/build.mjs" >/dev/null
node "$demo_app/serve.mjs" 8732 >/dev/null & pids+=($!)
python3 -m http.server 8731 --bind 127.0.0.1 --directory "$here/todo-app" >/dev/null 2>&1 & pids+=($!)
for u in "$APP/" http://127.0.0.1:8731/; do curl -s -o /dev/null --retry 20 --retry-delay 1 --retry-connrefused "$u"; done

rec() { # rec <name> <url> <scene> [viewport]
  # domcast refuses a take that isn't faithful to the page (another job hogging the machine can
  # make one read late). A refused take is never used: it's taken again, three times at most.
  local report try
  for try in 1 2 3; do
    report=$("$domcast" rec "$out/$1.dcast" "$2" --viewport "${4:-1280x800}" --no-platform-fonts --opt --force --json -- node "$here/drive.cjs" "$3") && return
    echo "$1, take $try refused: $report" >&2
  done
  exit 1
}
chrome_on() { # chrome_on <port>: a browser for the start/mark/stop scripts to attach to
  "$chrome" --headless=new --mute-audio ${CHROME_NO_SANDBOX:+--no-sandbox} --remote-debugging-port="$1" \
    --disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints \
    --user-data-dir="$(mktemp -d)" --window-size=1280,800 --no-first-run about:blank >/dev/null 2>&1 &
  chrome_pid=$!; pids+=($chrome_pid)
  curl -s -o /dev/null --retry 20 --retry-delay 1 --retry-connrefused "http://127.0.0.1:$1/json/version"
}

# 1. An agent's run through the docs, the way an agent records: start, mark each step, stop.
chrome_on 9333
node "$here/agent.cjs" 9333 "$out/agent-run.dcast"
kill $chrome_pid 2>/dev/null || true

# 2. The product demo: a guided walkthrough with a mark per step (the marks become the tooltips),
#    and the same file patched later without re-recording.
chrome_on 9335
node "$here/demo.cjs" 9335 "$out/pricing-tour.dcast"
kill $chrome_pid 2>/dev/null || true
"$domcast" patch "$out/pricing-tour.dcast" -o "$out/pricing-tour.patched.dcast" --force --json \
  --replace "Ships, tides and people are free.=Patched after recording: this line was never on the page." >/dev/null

# And the same tour with its prices in dollars.
"$domcast" patch "$out/pricing-tour.dcast" -o "$out/pricing-tour.usd.dcast" --force --json --replace '€=$' >/dev/null

# And with a text per click, for the click-through demo in the player's docs.
cp "$out/pricing-tour.dcast" "$out/pricing-tour.steps.dcast"
texts=("Switch to paying monthly" "Set the length of your quay" "Pick the Port plan")
i=0
for t in $("$domcast" inspect "$out/pricing-tour.dcast" --json --fields clicks | node -e 'for (const c of JSON.parse(require("fs").readFileSync(0, "utf8")).clicks) console.log(c.t_ms + "ms")'); do
  "$domcast" annotate "$out/pricing-tour.steps.dcast" add --at "$t" --kind callout --text "${texts[$i]}" --in-place >/dev/null
  i=$((i + 1))
done

changes() { # changes <a> <b> <name> [time]: what differs in the page's body, for the page to draw on the replay of b
  "$domcast" diff "$out/$1.dcast" "$out/$2.dcast" --at-a "${4:-0s}" --at-b "${4:-0s}" --json | node -e '
    const d = JSON.parse(require("fs").readFileSync(0));
    const changes = d.changes.filter((c) => c.path.startsWith("html > body") && ["added", "removed", "text"].includes(c.op))
      .map(({ op, a_id, b_id, path }) => ({ op, a_id, b_id, path }));
    process.stdout.write(JSON.stringify({ summary: d.summary, changes }));' >"$out/$3.json"
}

# 3. The app in use, then two files made from it (no re-recording): patched for a new release,
#    and with a panel nobody has built yet.
rec release "$APP/app/" release
"$domcast" patch "$out/release.dcast" -o "$out/release.patched.dcast" --force --json \
  --replace "4.2.0=4.3.0" --replace "to its nearest free slot.=and tells its pilot." >/dev/null
"$domcast" patch "$out/release.dcast" -o "$out/release.mock.dcast" --force --json \
  --insert ".insp@append=$(cat "$here/mock/wind.html")" --add-css "$here/mock/wind.css" >/dev/null
changes release release.patched release-patched 20.5s
changes release release.mock release-mock

# 3b. The hard parts of the web in one take: WebGL, video, shadow DOM, another site's frame.
rec harbour "$APP/app/" harbour

# 4. A sign-up with made-up details typed in, then redacted everywhere in the timeline.
rec signup-form "$APP/signup/" signup
# Regex rules match per field across time: a match at any moment redacts that field at every
# moment (so keystroke prefixes go too), on decoded text (so URL-encoded copies go too).
"$domcast" patch "$out/signup-form.dcast" -o "$out/signup-form.redacted.dcast" --force --json --verify-no-pii \
  --redact-regex '[\w.+-]+@[\w-]+\.[\w.]+' --redact-regex 'Jane Doe' >/dev/null
node "$here/typed-gone.mjs" "$out/signup-form.redacted.dcast" jane.doe@example.com "Jane Doe"

# 5. Two versions of the same docs page, and what changed between them (body changes only;
#    the page draws them on the replay).
rec docs-v3 "$APP/docs/v3/tidal-windows/" still
rec docs-v4 "$APP/docs/tidal-windows/" still
changes docs-v3 docs-v4 docs-v3-v4

# 5b. The streaming section: the app as the site embeds it, and one real stream of it.
node "$demo_app/build.mjs" --out "$site/public/slackwater" --base /domcast/slackwater/ --only /app/ --chart /domcast/slackwater/chart/ --session >/dev/null
cp "$PLAYER_DIST/player-live.min.js" "$assets/"
embed="$(mktemp -d)"; mkdir "$embed/domcast"; ln -s "$site/public/slackwater" "$embed/domcast/slackwater"
node "$demo_app/serve.mjs" 8734 "$embed" >/dev/null & pids+=($!)
curl -s -o /dev/null --retry 20 --retry-delay 1 --retry-connrefused http://127.0.0.1:8734/domcast/slackwater/app/
node "$here/stream.mjs" http://127.0.0.1:8734/domcast/slackwater/app/ "$out/stream-session.bin" "$PLAYER_DIST/player-live.min.js"

# 5c. The extension's popup, as a picture.
node "$here/extension.cjs" "$assets/extension.png"

# 6. The to-do page. The README GIF is rendered from this recording by domcast itself.
rec todo http://127.0.0.1:8731/ todo 1000x640
# Every shipped file is optimized, including the ones patch wrote (opt never makes a file
# bigger, and a second pass changes nothing).
for f in "$out"/*.dcast; do
  "$domcast" opt "$f" --in-place --force --json >/dev/null
done

# What the explanatory sections show, all about the agent run: its inspect output, one moment
# frozen as static HTML, and the same run as an MP4 (the page compares their sizes honestly).
# The two video renders are the slow part and don't depend on each other.
"$domcast" export "$out/agent-run.dcast" -o "$out/agent-run.mp4" --fps 30 --force --json >/dev/null & mp4=$!
"$domcast" export "$out/todo.dcast" -o "$root/docs/media/demo.gif" --fps 12 --size 800x512 --force --json >/dev/null & gif=$!
"$domcast" inspect "$out/agent-run.dcast" >"$out/agent-run.inspect.txt"
"$domcast" inspect "$out/agent-run.dcast" --json >"$out/agent-run.inspect.json"
"$domcast" export "$out/agent-run.dcast" --at 7.5s -o "$out/agent-run.frozen.html" --force --json >/dev/null
(cd "$out" && "$domcast" verify agent-run.dcast --browser --player "$assets/player.min.js" >agent-run.verify.txt 2>&1)  # names the file, not this machine's path
for f in harbour pricing-tour pricing-tour.patched release release.mock release.patched signup-form.redacted docs-v4; do "$domcast" inspect "$out/$f.dcast" >"$out/$f.inspect.txt"; done  # "view source" links
wait $mp4; wait $gif

# Every shipped file replays cleanly with the player the site ships (three at a time).
files=("$out"/*.dcast)
for ((i = 0; i < ${#files[@]}; i += 3)); do
  checks=()
  for f in "${files[@]:i:3}"; do
    { "$domcast" verify "$f" --browser --player "$assets/player.min.js" --json >/dev/null || { echo "verify failed: $f" >&2; exit 1; }; } & checks+=($!)
  done
  for c in "${checks[@]}"; do wait "$c"; done
done
ls -la "$out"
