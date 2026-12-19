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
out="$site/public/rec"
domcast="${DOMCAST:-$root/target/release/domcast}"
mkdir -p "$out" "$site/public/assets" "$root/docs/media"

if [ ! -x "$domcast" ]; then
  (cd "$root" && cargo build --release -p domcast-cli)
fi

# Player: the same standalone bundle `domcast export -o x.html` inlines.
(cd "$root/packages/player" && pnpm build >/dev/null)
cp "$root/packages/player/dist/player.min.js" "$site/public/assets/player.min.js"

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
rec npr "https://text.npr.org/" 1000x640
rec danluu "https://danluu.com/" 1000x640

# The edit demo: one file-level patch of the todo recording.
# TODO(patch): show --redact here once it also covers nodes added by later mutations
# (today `--redact "#list label"` misses the re-rendered list after ~4s).
"$domcast" patch "$out/todo.dcast" -o "$out/todo.patched.dcast" --force \
  --set-text "h1=my list" --remove ".tag" --replace "Record a real site=Record Hacker News" --json >/dev/null
for gone in "Record a real site" "docs"; do
  "$domcast" inspect "$out/todo.patched.dcast" --search "$gone" --json | grep -q '^\[\]$' || { echo "patch left '$gone' in the file" >&2; exit 1; }
done

# The landing page shows these verbatim (inspect and diff demos).
"$domcast" inspect "$out/todo.dcast" --json >"$out/todo.inspect.json"
"$domcast" inspect "$out/todo.dcast" --at 7.0s >"$out/todo.at-7s.txt"
"$domcast" inspect "$out/todo.dcast" --search "review" --json >"$out/todo.search.json"
"$domcast" inspect "$out/todo.dcast" --diff 6.0s..8.0s --json >"$out/todo.diff.json"

for f in todo todo.patched hn npr danluu; do
  "$domcast" verify "$out/$f.dcast" --browser --json >/dev/null || { echo "verify failed: $f" >&2; exit 1; }
done

# README GIF, rendered from the recording by domcast itself.
"$domcast" export "$out/todo.dcast" -o "$root/docs/media/demo.gif" --fps 12 --size 800x512 --force --json >/dev/null

rm -f "$out"/*.rec.json
ls -la "$out"
