#!/usr/bin/env bash
# Packs target/release/linblox-studio for Arch or Fedora into dist/.
# Usage: scripts/build-package.sh arch|fedora
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROGRAM="$ROOT/target/release/linblox-studio"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$ROOT/dist"

case "${1:-}" in
  arch)
    cp "$ROOT/packaging/arch/PKGBUILD" "$WORK/"
    cd "$WORK"
    LINBLOX_ROOT="$ROOT" LINBLOX_PROGRAM="$PROGRAM" LINBLOX_VERSION="$VERSION" \
      PKGDEST="$WORK/out" PKGEXT=.pkg.tar.zst makepkg --nodeps --force
    mv "$WORK"/out/*.pkg.tar.zst "$ROOT/dist/linblox-studio-x86_64.pkg.tar.zst"
    ;;
  fedora)
    # rpmbuild splits its macros at spaces, so it gets paths without any.
    ln -s "$ROOT" "$WORK/root"
    rpmbuild -bb "$ROOT/packaging/fedora/linblox-studio.spec" \
      --define "_topdir $WORK/rpm" \
      --define "linblox_version $VERSION" \
      --define "linblox_root $WORK/root" \
      --define "linblox_program $WORK/root/target/release/linblox-studio"
    mv "$WORK"/rpm/RPMS/x86_64/*.rpm "$ROOT/dist/linblox-studio-x86_64.rpm"
    ;;
  *)
    echo "Usage: $0 arch|fedora" >&2
    exit 2
    ;;
esac
