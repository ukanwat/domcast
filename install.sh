#!/bin/sh
# Installs the domcast binary from the latest GitHub release.
#   curl -fsSL https://utkarshkanwat.com/domcast/install.sh | sh
# Options (env): DOMCAST_VERSION=v1.0.1  DOMCAST_INSTALL_DIR=/usr/local/bin  DOMCAST_NOVIEWER=1
set -eu

repo="ukanwat/domcast"
dir="${DOMCAST_INSTALL_DIR:-$HOME/.local/bin}"

say() { printf '%s\n' "$*" >&2; }
die() { say "domcast install: $*"; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "needs $1"; }
need curl; need tar; need uname
# A dead download mirror should cost seconds, not minutes: give up on a connect quickly and try again.
CURL_OPTS="--connect-timeout 8 --retry 3 --retry-delay 1"

case "$(uname -s)" in
  Darwin) os=macos ;;
  Linux) os=linux ;;
  *) die "no prebuilt binary for $(uname -s) yet; build from source: cargo install --git https://github.com/$repo domcast-cli" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=arm64 ;;
  *) die "no prebuilt binary for $(uname -m)" ;;
esac

variant=""
if [ "$os" = linux ]; then
  # The default Linux build opens a native viewer window and links WebKitGTK 4.1.
  # Without it (servers, containers) use the build that plays in the browser instead.
  if [ "${DOMCAST_NOVIEWER:-}" = 1 ] || ! { ldconfig -p 2>/dev/null | grep -q 'libwebkit2gtk-4.1'; }; then
    variant="-noviewer"
  fi
fi

tag="${DOMCAST_VERSION:-}"
if [ -z "$tag" ]; then
  tag=$(curl $CURL_OPTS -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest" | sed 's#.*/tag/##')
  [ -n "$tag" ] || die "couldn't find the latest release"
fi

name="domcast-$tag-$os-$arch$variant"
base="https://github.com/$repo/releases/download/$tag"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

say "Downloading $name"
curl $CURL_OPTS -fsSL "$base/$name.tar.gz" -o "$tmp/$name.tar.gz" || die "download failed: $base/$name.tar.gz"
curl $CURL_OPTS -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" || die "couldn't fetch SHA256SUMS"

want=$(grep " $name.tar.gz\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)
[ -n "$want" ] || die "$name.tar.gz is not in SHA256SUMS"
if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum "$tmp/$name.tar.gz" | cut -d' ' -f1)
else got=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d' ' -f1); fi
[ "$want" = "$got" ] || die "checksum mismatch for $name.tar.gz"

tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
bin=$(find "$tmp" -type f -name domcast | head -n 1)
[ -n "$bin" ] || die "no domcast binary in the archive"

mkdir -p "$dir"
if [ -w "$dir" ]; then install -m 755 "$bin" "$dir/domcast"
else say "Installing to $dir needs sudo"; sudo install -m 755 "$bin" "$dir/domcast"; fi

say "Installed $("$dir/domcast" --version 2>/dev/null || echo domcast) to $dir/domcast"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) say "Add it to your PATH: export PATH=\"$dir:\$PATH\"" ;;
esac
