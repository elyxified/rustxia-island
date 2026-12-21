#!/usr/bin/env bash
set -euo pipefail

REPO="elyxified/rustxia-island"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) echo "Unsupported architecture: $ARCH"; exit 1 ;;
esac

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

URL="https://github.com/${REPO}/releases/latest/download/rustxia-island-linux-${ARCH}.tar.gz"
echo "Downloading ${URL}..."
curl -fsSL "$URL" -o "$TMP/pkg.tar.gz"
tar -xzf "$TMP/pkg.tar.gz" -C "$TMP"

SRC="$TMP/rustxia-island-linux-${ARCH}"
install -Dm755 "$SRC/rustxia-island" "$HOME/.local/bin/rustxia-island"
install -Dm644 "$SRC/systemd/rustxia-island.service" "$HOME/.config/systemd/user/rustxia-island.service"

"$HOME/.local/bin/rustxia-island" sync-noctalia || true
systemctl --user daemon-reload 2>/dev/null || true

echo ""
echo "Installed rustxia-island to ~/.local/bin/rustxia-island!"
echo "Make sure ~/.local/bin is in your PATH, then launch:"
echo "  rustxia-island daemon &"
echo "Or auto-start on login:"
echo "  systemctl --user enable --now rustxia-island.service"
