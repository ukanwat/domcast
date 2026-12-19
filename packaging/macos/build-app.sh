#!/usr/bin/env bash
# Assemble Domcast.app from the release viewer binary. Unsigned (the linker's ad-hoc
# signature on the executable is all it has); Gatekeeper will ask on first open of a
# downloaded copy. Locally built copies open directly.
#
#   packaging/macos/build-app.sh [out_dir]          -> <out_dir>/Domcast.app (default: target/release)
#   packaging/macos/build-app.sh --register         also register it with Launch Services
#
# The executable is `domcast-viewer`; once `domcast play` calls domcast_viewer::run,
# the bundle can ship the `domcast` CLI instead (see crates/domcast-viewer/README.md).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
register=0
out="$root/target/release"
for a in "$@"; do
  case "$a" in
    --register) register=1 ;;
    *) out="$a" ;;
  esac
done

cd "$root"
cargo build --release -p domcast-viewer --bin domcast-viewer
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

app="$out/Domcast.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/domcast-viewer "$app/Contents/MacOS/domcast-viewer"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist" >/dev/null
echo "built $app ($(du -sh "$app" | cut -f1))"

if [[ $register == 1 ]]; then
  lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
  "$lsregister" -f "$app"
  echo "registered with Launch Services; undo with: $lsregister -u \"$app\""
fi
