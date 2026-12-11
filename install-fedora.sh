#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IS_KDE=0
[[ "${XDG_CURRENT_DESKTOP:-}" == *"KDE"* ]] && IS_KDE=1

PKGS=(rust cargo gcc wayland-devel libxkbcommon-devel fontconfig cava playerctl brightnessctl wl-clipboard curl libnotify)
if [[ "$IS_KDE" -eq 1 ]]; then
    PKGS+=(spectacle)
else
    PKGS+=(wf-recorder slurp grim)
fi

sudo dnf install -y "${PKGS[@]}"
cd "$SCRIPT_DIR"
CARGO_HTTP_MULTIPLEXING=false cargo build --release
install -Dm755 target/release/rustxia-island "$HOME/.local/bin/rustxia-island"
"$HOME/.local/bin/rustxia-island" sync-noctalia || true
mkdir -p "$HOME/.config/systemd/user"
install -Dm644 "$SCRIPT_DIR/systemd/rustxia-island.service" "$HOME/.config/systemd/user/rustxia-island.service"
pkill -f "rustxia-island daemon" 2>/dev/null || true
systemctl --user daemon-reload
systemctl --user enable --now rustxia-island.service
echo "Rustxia Island installed and running!"
