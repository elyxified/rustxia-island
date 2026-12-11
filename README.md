# Rustxia Island

An ultra-lightweight (~15–22 MB RSS, 0% idle CPU) Rust Wayland Layer-Shell **iOS Dynamic Island** & **Caelestia Dashboard** with **character-synced glowing lyrics**, a **session drag-and-drop File Shelf**, **live in-island Settings**, and **automatic Noctalia theme syncing**.

## Features

* **Dual Modes (Live Switchable in Settings):**
  * **iOS Dynamic Island Mode:** Floating pill at the top edge with liquid circular-SDF metaball splitting (a detached circular bubble pops out when your File Shelf, Pomodoro Timer, Screen Recorder, or Keep Awake is active alongside music). Hover or click to expand into the interactive hub.
  * **Caelestia Dashboard Mode:** Top-edge concave SDF blob drawer with **Dashboard**, **Media** (48-bar radial Cava visualiser + lyrics), **Performance** (CPU/iGPU HeroCards, 270° Memory/Storage gauges, live Network sparkline graph, liquid-fill BatteryTank), and **Utilities**.
* **Character-Synced Glowing Lyrics (RustWave Cascade):**
  * Multi-provider cascade prioritizing syllable/word sync (**BetterLyrics TTML**, **LyricsPlus** 5-mirror failover, **QQ Karaoke**) with **LRCLIB** fallback.
  * Word-wrapped multi-line rendering (zero `...` truncation), pre-blurred Gaussian bloom halos, smooth lift animation on active characters, and click-any-line to seek.
* **Session Drag-and-Drop File Shelf:**
  * Drag files/folders straight from Dolphin, browsers, or your desktop onto the Dynamic Island pill to hold them for the session.
  * Drag held files back **out** onto Discord, Zen Browser, editors, or file managers via native Wayland `wl_data_device` / `wl_data_source` D&D — plus `+ Clipboard` (`wl-paste`), `Copy All` (`wl-copy`), and `xdg-open`.
* **Built-In Dynamic Island Utilities:**
  * **Pomodoro / Focus Timer** (`5m`, `15m`, `25m`, `45m`, live countdown ring in the split metaball bubble + notification on completion).
  * **One-Click Capture Tools:** Region Screenshot (`grim`+`slurp` / KDE `spectacle`), Color Picker (`hyprpicker`), Screen Recorder (`gpu-screen-recorder` / `wl-screenrec` / `wf-recorder` / `spectacle`), Keep Awake (`systemd-inhibit`), Quick Toggles (Wi-Fi, Bluetooth, Mic, DND), and Volume/Brightness sliders.
* **Live In-Island Settings (`⚙`):**
  * Adjust shell transparency (`25%–100%`, defaults to **63% Noctalia glass**), frosted glass cards, mode switching (`iOS Island` ↔ `Caelestia Dash`), corner rounding, clock format, and Noctalia theme sync live without restarting.
* **Non-Blocking 60 FPS Architecture:**
  * Pure CPU `wl_shm` analytical SDF rasterizer (eliminates ~130 MB of Mesa/EGL driver RAM) with background-thread telemetry polling so animations and glowing lyrics stay silky smooth.

---

## Build & Install

### Arch Linux
```bash
sudo pacman -S --needed rust wayland libxkbcommon fontconfig cava playerctl brightnessctl wl-clipboard grim slurp hyprpicker
cargo build --release
install -Dm755 target/release/rustxia-island ~/.local/bin/rustxia-island
rustxia-island sync-noctalia
rustxia-island daemon &
```

### Fedora (Hyprland / Niri / KDE Plasma 6 Wayland)
```bash
chmod +x install-fedora.sh uninstall-fedora.sh
./install-fedora.sh
```

---

## Hyprland Backdrop Blur (for 63% Glass Opacity)

**`hyprland.lua`:**
```lua
hl.layer_rule({
    name = "rustxia-island",
    match = { namespace = "^rustxia-island$" },
    blur = true,
    ignore_alpha = 0.45,
    no_anim = true,
})
```

**`hyprland.conf`:**
```ini
layerrule = blur on, ignore_alpha 0.45, no_anim on, match:namespace ^rustxia-island$
```

---

## CLI & Keybind Controls

```bash
rustxia-island toggle               # Expand / collapse
rustxia-island mode toggle          # Switch iOS Dynamic Island <-> Caelestia Dashboard
rustxia-island settings             # Open live Settings panel
rustxia-island opacity 63           # Set transparency live
rustxia-island open shelf           # Jump directly to the File Shelf
rustxia-island shelf add ~/file.pdf # Add file to session shelf from terminal
rustxia-island timer 25m            # Start 25-minute Pomodoro timer
rustxia-island sync-noctalia        # Sync Noctalia theme templates
rustxia-island debug-theme          # Inspect active Noctalia palette source
```
