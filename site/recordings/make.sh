#!/usr/bin/env bash
# Rebuilds everything the site shows: the player bundle, every recording, the patched,
# redacted and diffed files made from them, and the README GIF. Every file is made by the
# domcast CLI from this repo; nothing is hand-edited. Each one must pass
# `domcast verify --browser --player` with the player the site ships, or the script fails.
#
#   site/recordings/make.sh        # needs Chrome, network (the sites below), node + pnpm install
#
# Inside a sandbox where Chrome's own sandbox can't start, run with CHROME_NO_SANDBOX=1.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
site="$root/site"
here="$site/recordings"
out="$site/public/rec"
assets="$site/public/assets"
domcast="${DOMCAST:-$root/target/release/domcast}"
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
mkdir -p "$out" "$assets" "$root/docs/media"

if [ ! -x "$domcast" ]; then
  (cd "$root" && cargo build --release -p domcast-cli)
fi
export DOMCAST="$domcast"

# Player: the standalone bundle plus media.min.js (pixel tiles and media), served side by side.
# PLAYER_DIST=<dir> uses an already-built player instead (e.g. another checkout's packages/player/dist).
if [ -z "${PLAYER_DIST:-}" ]; then
  (cd "$root/packages/player" && pnpm build >/dev/null)
  PLAYER_DIST="$root/packages/player/dist"
fi
cp "$PLAYER_DIST/player.min.js" "$PLAYER_DIST/media.min.js" "$assets/"

rec() { # rec <name> <url> <scene> [extra rec flags]
  local name=$1 url=$2 scene=$3; shift 3
  "$domcast" rec "$out/$name.dcast" "$url" --viewport 1280x800 --opt --force --json "$@" -- node "$here/drive.cjs" "$scene" >/dev/null
}

# 1. An agent's run, the way an agent records: start, mark each step, stop.
port=9333
profile="$(mktemp -d)"
"$chrome" --headless=new ${CHROME_NO_SANDBOX:+--no-sandbox} --remote-debugging-port=$port \
  --user-data-dir="$profile" --window-size=1280,800 --no-first-run about:blank >/dev/null 2>&1 &
chrome_pid=$!
trap 'kill $chrome_pid 2>/dev/null || true' EXIT
sleep 2
node "$here/agent.cjs" $port "$out/stripe.dcast"
kill $chrome_pid 2>/dev/null || true
# The next page takes a couple of seconds to render after the click; cut that wait so no frame is
# empty. The window comes from the take itself: from the click (the page blanks at once), until shortly before the
# agent's "find" mark (agent.cjs marks it 1.2 s after the code block is visible).
cut=$("$domcast" inspect "$out/stripe.dcast" --json | node -e '
  const d = JSON.parse(require("fs").readFileSync(0));
  const click = d.clicks[0].t_ms, find = d.markers.find((m) => m.name === "find").t; // markers use t, clicks t_ms
  if (!(find - 1300 > click + 20)) { console.error("no load wait to cut", click, find); process.exit(1); }
  process.stdout.write(`${(click + 20) / 1000}s..${(find - 1300) / 1000}s`);')
"$domcast" edit "$out/stripe.dcast" --in-place --cut "$cut" --force --json >/dev/null

# 1b. The product demo: a guided walkthrough with a mark per step (the marks become the tooltips),
#     and the same file patched later without re-recording.
port=9335
profile="$(mktemp -d)"
"$chrome" --headless=new ${CHROME_NO_SANDBOX:+--no-sandbox} --remote-debugging-port=$port \
  --user-data-dir="$profile" --window-size=1280,800 --no-first-run about:blank >/dev/null 2>&1 &
chrome_pid=$!
sleep 2
node "$here/demo.cjs" $port "$out/demo.dcast"
kill $chrome_pid 2>/dev/null || true
"$domcast" patch "$out/demo.dcast" -o "$out/demo.patched.dcast" --force --json \
  --replace "Start for free and scale as you grow.=Patched after recording: this line was never on the page." >/dev/null

# 2. A product walkthrough, then the same file patched for a new release (no re-recording).
rec bun https://bun.sh bun
"$domcast" patch "$out/bun.dcast" -o "$out/bun.v16.dcast" --force --json \
  --replace 're:/^1\.5\.0$/=1.6.0' --replace "Compile TypeScript to machine code.=A new release, without re-recording." >/dev/null

# 3. A sign-up with made-up details typed in, then redacted everywhere in the timeline.
rec signup https://dashboard.stripe.com/register signup
# Start just before the first click: the page has painted by then, so no frame is empty.
window=$("$domcast" inspect "$out/signup.dcast" --json | node -e 'const d=JSON.parse(require("fs").readFileSync(0));process.stdout.write(`${Math.max(0,d.clicks[0].t_ms-400)/1000}s..${d.duration_ms/1000}s`)')
"$domcast" edit "$out/signup.dcast" --in-place --trim "$window" --force --json >/dev/null
# Regex rules match per field across time: a match at any moment redacts that field at every
# moment (so keystroke prefixes go too), on decoded text (so URL-encoded copies go too).
"$domcast" patch "$out/signup.dcast" -o "$out/signup.redacted.dcast" --force --json --verify-no-pii \
  --redact-regex '[\w.+-]+@[\w-]+\.[\w.]+' --redact-regex 'Jane Doe' >/dev/null
for gone in jane Doe %40; do
  "$domcast" inspect "$out/signup.redacted.dcast" --search "$gone" --json |
    node -e 'const h=JSON.parse(require("fs").readFileSync(0));process.exit(h.some(x=>x.node_id<2e9)?1:0)' ||
    { echo "redaction left '$gone' in the file" >&2; exit 1; }
done

# 4. Two releases of the same docs page, and what changed between them (body changes only;
#    the page draws them on the replay).
rec astro-v4 https://v4.docs.astro.build/en/getting-started/ still
rec astro-v7 https://docs.astro.build/en/getting-started/ still
"$domcast" diff "$out/astro-v4.dcast" "$out/astro-v7.dcast" --json | node -e '
  const d = JSON.parse(require("fs").readFileSync(0));
  const changes = d.changes.filter((c) => c.path.startsWith("html > body") && ["added", "removed", "text"].includes(c.op))
    .map(({ op, a_id, b_id, path }) => ({ op, a_id, b_id, path }));
  process.stdout.write(JSON.stringify({ summary: d.summary, changes }));' >"$out/astro.diff.json"

# 5. A bug report: a real failed request, captured with --trace; its moments go next to it.
rec vercel https://vercel.com/pricing pricing --trace
# End on the searched feature table, before the closing scroll.
"$domcast" edit "$out/vercel.dcast" --in-place --trim 0s..6.0s --force --json >/dev/null
"$domcast" inspect "$out/vercel.dcast" --json | node -e '
  const d = JSON.parse(require("fs").readFileSync(0));
  const marks = [...d.failed_network.map((n) => ({ ms: n.t_ms, kind: "err", label: `${n.method} ${new URL(n.url).pathname} → ${n.status}` })),
    ...d.console_errors.map((c) => ({ ms: c.t_ms, kind: "err", label: String(c.text).slice(0, 60) })),
    ...d.clicks.map((c) => ({ ms: c.t_ms, kind: "step", label: c.label || c.selector }))];
  process.stdout.write(JSON.stringify(marks));' >"$out/vercel.marks.json"

# 6. WebGL as pixel tiles. Headless Chrome has no GPU, so render with SwiftShader, and let the
#    model load before recording.
port=9334
profile="$(mktemp -d)"
"$chrome" --headless=new ${CHROME_NO_SANDBOX:+--no-sandbox} --remote-debugging-port=$port --user-data-dir="$profile" \
  --window-size=800,500 --use-angle=swiftshader --enable-unsafe-swiftshader --hide-scrollbars --no-first-run \
  https://threejs.org/examples/webgl_animation_keyframes.html >/dev/null 2>&1 &
chrome_pid=$!
sleep 25
"$domcast" rec "$out/tokyo.dcast" --cdp $port --target three --viewport 800x500 --duration 5s --opt --force --json >/dev/null
kill $chrome_pid 2>/dev/null || true

# What the explanatory sections show, all about the agent run: its inspect output, one moment
# frozen as static HTML, and the same run as an MP4 (the page compares their sizes honestly).
"$domcast" inspect "$out/stripe.dcast" >"$out/stripe.inspect.txt"
"$domcast" inspect "$out/stripe.dcast" --json >"$out/stripe.inspect.json"
"$domcast" export "$out/stripe.dcast" --at 7.5s -o "$out/stripe.frozen.html" --force --json >/dev/null
"$domcast" export "$out/stripe.dcast" -o "$out/stripe.mp4" --fps 30 --force --json >/dev/null
"$domcast" verify "$out/stripe.dcast" --browser --player "$assets/player.min.js" >"$out/stripe.verify.txt" 2>&1
for f in demo demo.patched bun.v16 vercel signup.redacted astro-v7; do "$domcast" inspect "$out/$f.dcast" >"$out/$f.inspect.txt"; done  # "view source" links

# 7. The README GIF: a tiny local app, rendered from its recording by domcast itself.
python3 -m http.server 8731 --bind 127.0.0.1 --directory "$here/todo-app" >/dev/null 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
sleep 1
"$domcast" rec "$out/todo.dcast" "http://127.0.0.1:8731/" --viewport 1000x640 --opt --force --json -- node "$here/drive.cjs" todo >/dev/null
"$domcast" export "$out/todo.dcast" -o "$root/docs/media/demo.gif" --fps 12 --size 800x512 --force --json >/dev/null

# Every shipped file replays cleanly with the player the site ships.
for f in "$out"/*.dcast; do
  "$domcast" verify "$f" --browser --player "$assets/player.min.js" --json >/dev/null || { echo "verify failed: $f" >&2; exit 1; }
done
ls -la "$out"
