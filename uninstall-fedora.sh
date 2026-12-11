#!/usr/bin/env bash
set -euo pipefail
systemctl --user disable --now rustxia-island.service 2>/dev/null || true
pkill -f "rustxia-island daemon" 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/rustxia-island.service" "$HOME/.local/bin/rustxia-island"
systemctl --user daemon-reload 2>/dev/null || true
echo "Rustxia Island removed."
