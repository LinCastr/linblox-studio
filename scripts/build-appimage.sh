#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "${1:-}" != "--skip-build" ]]; then
  echo "==> Building optimized release binary..."
  cargo build --release
fi

APPDIR="$ROOT_DIR/build/AppDir"
DIST_DIR="$ROOT_DIR/dist"
TOOLS_DIR="$ROOT_DIR/.cache/tools"
OUTPUT_APPIMAGE="$DIST_DIR/Linblox-Studio-x86_64.AppImage"

rm -rf "$APPDIR"
mkdir -p \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
  "$APPDIR/usr/share/metainfo" \
  "$DIST_DIR" \
  "$TOOLS_DIR"

echo "==> Staging AppDir layout..."
cp "$ROOT_DIR/target/release/linblox-studio" "$APPDIR/usr/bin/linblox-studio"
strip --strip-unneeded "$APPDIR/usr/bin/linblox-studio" || true
chmod +x "$APPDIR/usr/bin/linblox-studio"

cp "$ROOT_DIR/packaging/linblox-studio.desktop" "$APPDIR/linblox-studio.desktop"
cp "$ROOT_DIR/packaging/linblox-studio.desktop" "$APPDIR/usr/share/applications/linblox-studio.desktop"

cp "$ROOT_DIR/packaging/linblox-studio.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/linblox-studio.svg"
cp "$ROOT_DIR/packaging/linblox-studio.png" "$APPDIR/linblox-studio.png"
ln -sf "linblox-studio.png" "$APPDIR/.DirIcon"

cp "$ROOT_DIR/packaging/io.github.lincastr.LinbloxStudio.appdata.xml" \
  "$APPDIR/usr/share/metainfo/io.github.lincastr.LinbloxStudio.appdata.xml"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
set -e
HERE="$(dirname "$(readlink -f "${0}")")"
export PATH="${HERE}/usr/bin:${PATH}"
exec "${HERE}/usr/bin/linblox-studio" "$@"
EOF
chmod +x "$APPDIR/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
  APPIMAGETOOL="$(command -v appimagetool)"
else
  APPIMAGETOOL="$TOOLS_DIR/appimagetool-x86_64.AppImage"
  if [[ ! -x "$APPIMAGETOOL" ]]; then
    echo "==> Downloading official appimagetool-x86_64.AppImage..."
    curl -fSL "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" \
      -o "$APPIMAGETOOL"
    chmod +x "$APPIMAGETOOL"
  fi
fi

echo "==> Packaging $OUTPUT_APPIMAGE..."
# An AppImage that is running cannot be overwritten, but it can be replaced.
NEW_APPIMAGE="$OUTPUT_APPIMAGE.new"
if [[ "$APPIMAGETOOL" == *.AppImage ]]; then
  ARCH=x86_64 "$APPIMAGETOOL" --appimage-extract-and-run --no-appstream "$APPDIR" "$NEW_APPIMAGE"
else
  ARCH=x86_64 "$APPIMAGETOOL" --no-appstream "$APPDIR" "$NEW_APPIMAGE"
fi
chmod +x "$NEW_APPIMAGE"
mv -f "$NEW_APPIMAGE" "$OUTPUT_APPIMAGE"

echo "==> AppImage ready:"
ls -lh "$OUTPUT_APPIMAGE"
sha256sum "$OUTPUT_APPIMAGE"
