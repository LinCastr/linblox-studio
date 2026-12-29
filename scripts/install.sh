#!/usr/bin/env bash
set -euo pipefail

REPO="LinCastr/linblox-studio"
BIN_NAME="linblox-studio"
INSTALL_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
INSTALL_PATH="$INSTALL_DIR/$BIN_NAME"
ASSET_NAME="linblox-studio-linux-x86_64.tar.gz"
CHECKSUMS_NAME="SHA256SUMS"

info()  { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
ok()    { printf '\033[1;32m✓\033[0m %s\n' "$*"; }
warn()  { printf '\033[1;33m!\033[0m %s\n' "$*"; }
err()   { printf '\033[1;31m✗\033[0m %s\n' "$*" >&2; exit 1; }

uninstall_app() {
  info "Removing Linblox Studio binary and desktop integration..."
  rm -f "$INSTALL_PATH"
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/linblox-studio.desktop"
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/linblox-studio.svg"
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps/linblox-studio.png"
  rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/mime/packages/linblox-studio.xml"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${XDG_DATA_HOME:-$HOME/.local/share}/applications" 2>/dev/null || true
  fi
  if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database "${XDG_DATA_HOME:-$HOME/.local/share}/mime" 2>/dev/null || true
  fi
  ok "Linblox Studio removed. Your projects, Wine prefix, and config in ~/.config/linblox-studio were preserved."
  exit 0
}

if [[ "${1:-}" == "--uninstall" || "${1:-}" == "uninstall" ]]; then
  uninstall_app
fi

ARCH="$(uname -m)"
if [[ "$ARCH" != "x86_64" ]]; then
  err "Unsupported architecture: $ARCH (currently only x86_64 Linux is supported)."
fi

for cmd in curl tar; do
  command -v "$cmd" >/dev/null 2>&1 || err "Required tool '$cmd' is not installed."
done

VERSION="${LINBLOX_VERSION:-latest}"
if [[ "$VERSION" == "latest" ]]; then
  DOWNLOAD_BASE="https://github.com/${REPO}/releases/latest/download"
else
  DOWNLOAD_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

info "Downloading Linblox Studio (${VERSION}) from GitHub..."
curl -fL --progress-bar "${DOWNLOAD_BASE}/${ASSET_NAME}" -o "${TMP_DIR}/${ASSET_NAME}"

command -v sha256sum >/dev/null 2>&1 || err "Required tool 'sha256sum' is not installed."
curl -fsSL "${DOWNLOAD_BASE}/${CHECKSUMS_NAME}" -o "${TMP_DIR}/${CHECKSUMS_NAME}" \
  || err "Could not download ${CHECKSUMS_NAME}; refusing to install an unverified binary."
info "Verifying SHA256 checksum..."
(cd "$TMP_DIR" && grep " ${ASSET_NAME}$" "$CHECKSUMS_NAME" | sha256sum -c - >/dev/null) \
  || err "SHA256 verification failed for ${ASSET_NAME}!"
ok "Checksum verified."

info "Installing to ${INSTALL_PATH}..."
mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ASSET_NAME}" -C "$TMP_DIR"

if [[ ! -f "${TMP_DIR}/${BIN_NAME}" ]]; then
  err "Archive did not contain '${BIN_NAME}'."
fi

install -m 0755 "${TMP_DIR}/${BIN_NAME}" "$INSTALL_PATH"
ok "Installed binary to ${INSTALL_PATH}"

info "Registering desktop entry, icon, and roblox-studio-auth:// login handler..."
"$INSTALL_PATH" desktop-install

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    warn "${INSTALL_DIR} is not in your PATH."
    echo "    Add this line to your shell profile (~/.bashrc, ~/.zshrc, or ~/.config/fish/config.fish):"
    echo "      export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac

echo ""
ok "Linblox Studio is ready! Launch it from your app menu or run: linblox-studio"
