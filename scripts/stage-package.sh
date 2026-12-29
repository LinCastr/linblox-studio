#!/usr/bin/env bash
# Copies the built program and its files into the folder layout of a Linux package.
# Usage: scripts/stage-package.sh <program> <destination>
set -euo pipefail

PROGRAM="$1"
DEST="$2"
PACKAGING="$(cd "$(dirname "${BASH_SOURCE[0]}")/../packaging" && pwd)"
ID="io.github.lincastr.LinbloxStudio"

put() { install -Dm644 "$PACKAGING/$1" "$DEST/usr/share/$2"; }

install -Dm755 "$PROGRAM" "$DEST/usr/bin/linblox-studio"
strip --strip-unneeded "$DEST/usr/bin/linblox-studio" 2>/dev/null || true
put linblox-studio.desktop applications/linblox-studio.desktop
sed -i '/^X-AppImage-Version=/d' "$DEST/usr/share/applications/linblox-studio.desktop"
put linblox-studio.svg icons/hicolor/scalable/apps/linblox-studio.svg
put linblox-studio.png icons/hicolor/256x256/apps/linblox-studio.png
put linblox-studio-mime.xml mime/packages/linblox-studio.xml
put "$ID.appdata.xml" "metainfo/$ID.metainfo.xml"
install -Dm644 "$PACKAGING/../LICENSE" "$DEST/usr/share/licenses/linblox-studio/LICENSE"
