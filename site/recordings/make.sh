#!/usr/bin/env bash
# Rebuilds everything the site shows: the player bundle, the recordings, the
# inspect output next to them, and the README GIF. Every file here is made by
# the domcast CLI from this repo; nothing is hand-edited.
#
#   site/recordings/make.sh            # needs Chrome, network (HN, Wikipedia), node + pnpm install
#
# Inside a sandbox where Chrome's own sandbox can't start, run with CHROME_NO_SANDBOX=1.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
site="$root/site"
out="$site/rec"
domcast="${DOMCAST:-$root/target/release/domcast}"
mkdir -p "$out" "$site/assets" "$root/docs/media"

if [ ! -x "$domcast" ]; then
  (cd "$root" && cargo build --release -p domcast-cli)
fi

# Player: the same standalone bundle `domcast export -o x.html` inlines.
(cd "$root/packages/player" && pnpm build >/dev/null)
cp "$root/packages/player/dist/player.min.js" "$site/assets/player.min.js"

# A tiny local app to record. Served on a fixed port so recorded URLs are stable.
port=8731
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$site/recordings/todo-app" >/dev/null 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
sleep 1

drive="$site/recordings/drive.cjs"
rec() { # rec <name> <url> <viewport>
  "$domcast" rec "$out/$1.dcast" "$2" --viewport "$3" --opt --force --json -- node "$drive" "$1" >"$out/$1.rec.json"
}

rec todo "http://127.0.0.1:$port/" 1000x640
rec hn "https://news.ycombinator.com/" 1100x720
# TODO(site): third real recording. Wikipedia fails `verify --browser` as recorded
# (head icon links blocked by the player CSP). Candidates that pass unpatched today:
# info.cern.ch/hypertext/WWW/TheProject.html, danluu.com, text.npr.org.

# The "edit it" section: one file-level patch of the todo recording.
"$domcast" patch "$out/todo.dcast" -o "$out/todo.patched.dcast" --force \
  --redact "#list label" --set-text "h1=my list" --json >/dev/null

# The "inspect it" section shows these verbatim.
"$domcast" inspect "$out/todo.dcast" --json >"$out/todo.inspect.json"
"$domcast" inspect "$out/todo.dcast" --at 7.0s >"$out/todo.at-7s.txt"
"$domcast" inspect "$out/todo.dcast" --search "review" --json >"$out/todo.search.json"

for f in todo todo.patched hn; do
  "$domcast" verify "$out/$f.dcast" --browser --json >/dev/null
done

# README GIF, rendered from the recording by domcast itself.
"$domcast" export "$out/todo.dcast" -o "$root/docs/media/demo.gif" --fps 12 --size 800x512 --force --json >/dev/null

rm -f "$out"/*.rec.json
ls -la "$out"
