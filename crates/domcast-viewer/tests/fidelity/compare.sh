#!/usr/bin/env bash
# WebKit (WKWebView, via the viewer's hidden --snapshot) vs headless Chrome, same
# recording, same window size, same seek time. macOS only. Look at the PNG pairs.
#
#   crates/domcast-viewer/tests/fidelity/compare.sh <out_dir>
# env: CHROME_NO_SANDBOX=1 inside sandboxes
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
out="$(mkdir -p "${1:-fidelity-out}" && cd "${1:-fidelity-out}" && pwd)"
cd "$root"
cargo build -q -p domcast-viewer --example make_samples --bin domcast-viewer
cargo run -q -p domcast-viewer --example make_samples -- "$out/samples" >/dev/null
viewer="$root/target/debug/domcast-viewer"

# name  file  width height  start_ms
cases=(
  "components-0500 components 900 561 500"
  "components-2000 components 900 561 2000"
  "assets          assets     900 641 0"
  "css-0500        css-timeline 800 441 500"
  "css-1500        css-timeline 800 441 1500"
  "css-2500        css-timeline 800 441 2500"
  "css-3500        css-timeline 800 441 3500"
  "dashboard-2000  dashboard  1100 681 2000"
)
for c in "${cases[@]}"; do
  read -r name file w h start <<<"$c"
  "$viewer" "$out/samples/$file.dcast" --size "${w}x${h}" --start "$start" --snapshot "$out/wk-$name.png"
  node "$here/chrome-shot.mjs" "$out/samples/$file.dcast" "$out/cr-$name.png" "$w" "$h" "$start" >/dev/null
  echo "$name: $out/wk-$name.png  $out/cr-$name.png"
done
