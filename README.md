<div align="center">

# ✦ Rustxia Island

### Ultra-Lightweight Wayland Dynamic Island & Caelestia Dashboard in Pure Rust

<p>
  <a href="https://github.com/elyxified/rustxia-island/releases">
    <img src="https://img.shields.io/badge/version-0.8.0-ff8fa3?style=for-the-badge" alt="Version 0.8.0" />
  </a>
  <img src="https://img.shields.io/badge/Rust-2021-dea584?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Wayland-Layer--Shell-ffbc00?style=for-the-badge&logo=wayland&logoColor=black" alt="Wayland Layer-Shell" />
  <img src="https://img.shields.io/badge/Idle%20RAM-~15--22%20MB-a6e3a1?style=for-the-badge" alt="Idle RAM ~15-22 MB" />
  <img src="https://img.shields.io/badge/Idle%20CPU-0%25-89b4fa?style=for-the-badge" alt="Idle CPU 0%" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-cba6f7?style=for-the-badge" alt="MIT License" />
  </a>
</p>

<p>
  <strong>Dual-mode floating iOS Dynamic Island &amp; Caelestia SDF Dashboard</strong> featuring<br/>
  character-synced glowing lyrics, a native drag-and-drop session file shelf, live in-island settings,<br/>
  63% frosted glass transparency, and automatic Noctalia Material 3 theme syncing.
</p>

<p>
  <a href="#-features">Features</a> •
  <a href="#-modes">Dual Modes</a> •
  <a href="#-installation">Installation</a> •
  <a href="#-hyprland-backdrop-blur">Backdrop Blur</a> •
  <a href="#-noctalia-theme-sync">Noctalia Sync</a> •
  <a href="#-cli--keybinds">CLI &amp; Keybinds</a> •
  <a href="#-configuration">Config</a>
</p>

<!--
  📸 PREVIEW SHOWCASE
  Drop your screenshots into `assets/` and uncomment the lines below!
  <img src="assets/preview-ios.png" alt="iOS Dynamic Island Mode" width="48%" />
  <img src="assets/preview-caelestia.png" alt="Caelestia Dashboard & Glowing Lyrics" width="48%" />
-->

</div>

---

## ✨ Features

| Category | What You Get |
| :--- | :--- |
| **🫧 Liquid SDF Engine** | Pure-Rust analytical SDF renderer (`wl_shm`) porting Caelestia's circular `smin` fillets and iOS metaball pill splitting — zero Mesa/EGL driver bloat (**~15–22 MB RSS**, **0.0% idle CPU**). |
| **🎵 Glowing Char-Sync Lyrics** | Multi-provider cascade (**BetterLyrics TTML** → **LyricsPlus** 5 mirrors → **QQ Karaoke** → **LRCLIB**) with word-wrapped multi-line rendering (zero `…` truncation), pre-blurred Gaussian glow halos, active-character lift, and click-to-seek. |
| **📂 Session File Shelf** | Native Wayland Drag-and-Drop (`wl_data_device` / `wl_data_source`): drag files from Dolphin or your browser onto the top pill to hold them for the session, then drag them right back **out** into Discord, editors, or browsers — plus `+ Clipboard` & `Copy All`. |
| **🎛️ Live In-Island Settings (`⚙`)** | Tune transparency (`25%–100%`, defaults to **63%**), Frosted Glass cards, global corner rounding (`0px` crisp rectangles → `36px` pills), iOS top-edge offset (`0–48px`), MPRIS source & browser filter, and mode switching live with zero restarts. |
| **🎧 Smart MPRIS Source Control** | Lock to **Spotify** / **RustWave** / **mpv**, cycle sources with one click, or enable **Ignore Browser (YT)** so YouTube tabs never hijack your album art, lyrics, or Play/Pause controls. |
| **🎨 Automatic Noctalia Sync** | Auto-discovers and live-watches Noctalia v5 templates, v4 `colors.json`, GTK/Hyprland/Spicetify generated palettes, and cross-fades Material 3 color tokens smoothly when your wallpaper changes. |
| **📊 Hardware Telemetry & Tools** | CPU & zero-wake iGPU HeroCards, 270° Memory & Storage rings, 45-sample dual-line Network sparkline graph, liquid-fill BatteryTank, Pomodoro Focus Timer, Region Screenshot, Color Picker, Keep Awake, and Screen Recorder. |

---

## 🌓 Modes

Switch anytime via **Settings (`⚙`)** or `rustxia-island mode toggle`:

### 1. iOS Dynamic Island Mode (`dynamic_island`)
* **Compact Floating Pill:** Sits cleanly below the top screen edge (adjustable `0–48px` offset) displaying album art + live 5-bar waveform while music plays, or a minimal clock when idle.
* **Liquid Metaball Split Bubble:** When a secondary activity is running (**File Shelf**, **Pomodoro Timer**, **Screen Recording**, or **Keep Awake**), a detached bubble splits off the right side via circular SDF `smin` bridging.
* **Expanded Hub:** Hover or click to reveal **Media + Glowing Lyrics**, **Session File Shelf**, **Pomodoro Timer & Capture Tools**, and **Live Settings** — plus a one-click expand button (`⤢`) to jump into the full Caelestia Dashboard.

### 2. Caelestia Dashboard Mode (`caelestia`)
* **Dashboard:** User card (`Gem` OS badge, `~/.face` `Pill` avatar, WM speech bubble, `ClamShell` uptime), stacked `HH / ••• / MM` clock, interactive `Calendar` with `Sunny` today badge, animated CPU/RAM/Disk progress rings, and mini MPRIS player.
* **Media:** 48-bar 360° radial `cava` visualiser around `Cookie9Sided` album art, drifting Material shapes, animated wavy seekbar, clickable MPRIS source pill, and full glowing character-synced lyrics.
* **Performance:** CPU & integrated-GPU `HeroCard`s (never wakes sleeping NVIDIA dGPUs), `MemoryCard`, `StorageCard`, live filled-area `NetworkCard` sparklines, and rising liquid `BatteryTank`.
* **Utilities:** Quick Toggles (Wi-Fi, Bluetooth, Mic, Game Mode, DND), PipeWire Volume & Brightness sliders, Keep Awake (`systemd-inhibit`), and Screen Recorder (`gpu-screen-recorder` / `wl-screenrec` / `wf-recorder` / KDE `spectacle`).

---

## 📦 Installation

### Arch Linux (Hyprland / Niri / Sway / KDE Wayland)

1. Install build & optional helper dependencies:
   ```bash
   sudo pacman -S --needed rust wayland libxkbcommon fontconfig \
     cava playerctl brightnessctl wl-clipboard grim slurp hyprpicker
   ```
2. Clone, build, and install:
   ```bash
   git clone https://github.com/elyxified/rustxia-island.git
   cd rustxia-island
   cargo build --release
   install -Dm755 target/release/rustxia-island ~/.local/bin/rustxia-island
   ```
3. Sync Noctalia colors and launch:
   ```bash
   rustxia-island sync-noctalia
   rustxia-island daemon &
   ```

<details>
<summary><strong>Fedora (Hyprland / Niri / KDE Plasma 6 Wayland) — 1-Step Script</strong></summary>

```bash
git clone https://github.com/elyxified/rustxia-island.git
cd rustxia-island
chmod +x install-fedora.sh uninstall-fedora.sh
./install-fedora.sh
```

> [!NOTE]
> On **KDE Plasma 6**, the installer automatically uses KDE's built-in **Spectacle** for screen recording/screenshots and skips wlroots-only tools. If hovering the top edge opens KDE Overview instead of the island, go to **System Settings → Mouse & Touchpad → Screen Edges** and set **Top-Center** to **No Action**.

</details>

<details>
<summary><strong>Auto-Start on Login (systemd user service)</strong></summary>

```bash
mkdir -p ~/.config/systemd/user
install -Dm644 systemd/rustxia-island.service ~/.config/systemd/user/rustxia-island.service
systemctl --user daemon-reload
systemctl --user enable --now rustxia-island.service
```

</details>

---

## 🪟 Hyprland Backdrop Blur

To pair the default **63% glass opacity** with smooth compositor blur (without blurring transparent regions outside rounded corners):

**Lua (`hyprland.lua`):**
```lua
hl.layer_rule({
    name = "rustxia-island",
    match = { namespace = "^rustxia-island$" },
    blur = true,
    ignore_alpha = 0.45,
    no_anim = true,
})
```

**Classic (`hyprland.conf`):**
```ini
layerrule = blur on, ignore_alpha 0.45, no_anim on, match:namespace ^rustxia-island$
```

---

## 🎨 Noctalia Theme Sync

Run once to register the Noctalia template hook and trigger an instant color sync:

```bash
rustxia-island sync-noctalia
```

> [!TIP]
> Want to see which palette file is active and inspect the resolved hex values? Run:
> ```bash
> rustxia-island debug-theme
> ```

---

## ⌨️ CLI & Keybinds

Bind any subcommand in Hyprland, Niri, Sway, or KDE Shortcuts:

| Command | Action |
| :--- | :--- |
| `rustxia-island daemon` | Start the Wayland Layer-Shell daemon |
| `rustxia-island toggle` | Expand / collapse the island |
| `rustxia-island open [tab]` | Open directly to `dash`, `media`, `performance`, `utilities`, `shelf`, `tools`, or `settings` |
| `rustxia-island close` | Collapse / close on all monitors |
| `rustxia-island toggle-hide` | Toggle manual hide/show of the iOS Dynamic Island (also `hide` / `show`) |
| `rustxia-island mode <ios\|caelestia\|toggle>` | Switch live between iOS Dynamic Island and Caelestia Dashboard |
| `rustxia-island settings` | Open the live in-island Settings panel |
| `rustxia-island opacity <25..100>` | Set transparency live (e.g. `rustxia-island opacity 63`) |
| `rustxia-island low-profile <on\|off\|toggle>` | Toggle Low-Profile 0% GPU eco mode |
| `rustxia-island lyrics <provider\|auto\|clear-cache>` | Switch lyrics provider or wipe disk cache |
| `rustxia-island top-offset <0..48>` | Set iOS top-edge gap in pixels |
| `rustxia-island player list` | List detected MPRIS players and show active selection |
| `rustxia-island player set <name\|auto\|next>` | Lock to a player (e.g. `spotify`, `rustwave`) or cycle |
| `rustxia-island player ignore-browsers <on\|off>` | Ignore Zen / Firefox / Chromium YouTube tabs in `auto` mode |
| `rustxia-island shelf add <paths...>` | Add files directly to the Session File Shelf |
| `rustxia-island shelf list \| clear` | Inspect or clear the Session File Shelf |
| `rustxia-island timer <25m\|toggle\|reset>` | Start or control the built-in Focus / Pomodoro Timer |
| `rustxia-island sync-noctalia` | Install Noctalia templates & refresh palette |
| `rustxia-island reload-config` | Hot-reload `~/.config/rustxia-island/config.toml` |

---

## ⚙️ Configuration

All settings live in `~/.config/rustxia-island/config.toml` and update automatically whenever you change sliders or toggles inside the **Settings (`⚙`)** panel.

<details>
<summary><strong>View Default <code>config.toml</code></strong></summary>

```toml
[mode]
style = "dynamic_island" # "dynamic_island" | "caelestia"

[monitor]
mode = "all"             # "all" | "focused" | "primary" | "connector"
connector = "eDP-1"

[trigger]
show_on_hover = true
drag_threshold = 40.0
hover_strip_height = 4
horizontal_padding = 28.0

[appearance]
smoothing = 24.0
rounding = 28.0          # 0.0 = sharp rectangles everywhere, 28.0 = default curves
border_thickness = 0.0
anim_scale = 1.0
opacity = 0.63           # 63% Noctalia frosted glass
translucent_cards = true
ios_top_offset = 8.0     # 0.0..48.0 px from top edge in iOS mode
twelve_hour_clock = false
show_clock_seconds = false

[tabs]
order = ["dash", "media", "performance", "utilities"]
default_tab = "dash"

[theme]
palette_path = "palette.toml"
transition_ms = 200

[media]
preferred_player = "auto"
ignore_browsers = false
```

</details>

---

## 🧠 Architecture & Performance

* **Why pure CPU `wl_shm` instead of EGL/Vulkan?** Initializing an OpenGL/Vulkan driver on Linux pulls ~120–140 MB of Mesa/LLVM swapchain overhead per daemon. Using an analytical subpixel SDF rasterizer with solid-interior scanline fast paths keeps total memory at **~15–22 MB RSS** while rendering frames in **< 1 ms**.
* **Zero-CPU Idle:** Frame pacing is driven strictly by Wayland `wl_surface::frame` callbacks and `calloop`. When idle, zero frames are rendered and `cava` is automatically stopped.
* **Non-Blocking Telemetry:** Subprocess queries (`playerctl`, `df`) execute on a background thread so 60 FPS animations and glowing lyrics never stutter.

---

<div align="center">

Inspired by **[Caelestia Shell](https://github.com/caelestia-dots/shell)** &amp; built for **[Noctalia](https://github.com/noctalia-dev/noctalia-shell)**

Licensed under the **[MIT License](LICENSE)** · Crafted by **[@elyxified](https://github.com/elyxified)**

</div>
