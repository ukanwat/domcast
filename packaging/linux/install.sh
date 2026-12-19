#!/usr/bin/env sh
# UNTESTED on Linux (written against the freedesktop specs; only syntax-checked).
#
# Per-user install of the .dcast file association: shared-mime-info type
# application/x-dcast, a desktop entry running `domcast play %f`, and makes it the
# default handler. `domcast` must already be on PATH (e.g. ~/.local/bin).
# Runtime needs WebKitGTK 4.1 + GTK 3 (Debian/Ubuntu: libwebkit2gtk-4.1-0 libgtk-3-0).
#
#   packaging/linux/install.sh            install
#   packaging/linux/install.sh --uninstall
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"

refresh() {
  command -v update-mime-database >/dev/null 2>&1 && update-mime-database "$data/mime" || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" || true
}

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$data/mime/packages/domcast-mime.xml" "$data/applications/domcast.desktop"
  refresh
  echo "removed the .dcast association"
  exit 0
fi

if ! command -v domcast >/dev/null 2>&1; then
  echo "warning: 'domcast' is not on PATH; the association will not launch until it is" >&2
fi

mkdir -p "$data/mime/packages" "$data/applications"
install -m 644 "$here/domcast-mime.xml" "$data/mime/packages/domcast-mime.xml"
install -m 644 "$here/domcast.desktop" "$data/applications/domcast.desktop"
refresh
if command -v xdg-mime >/dev/null 2>&1; then
  xdg-mime default domcast.desktop application/x-dcast
fi
echo "installed: .dcast -> domcast play (check: xdg-mime query default application/x-dcast)"
