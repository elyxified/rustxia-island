<div align="center">

# ✦ Rustxia Island

### Ultra-Lightweight Wayland Dynamic Island & Caelestia Dashboard in Pure Rust

<p>
  <a href="https://github.com/elyxified/rustxia-island/releases">
    <img src="https://img.shields.io/badge/version-0.8.18-ff8fa3?style=for-the-badge" alt="Version 0.8.18" />
  </a>
  <img src="https://img.shields.io/badge/Rust-2021-dea584?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Wayland-Layer--Shell-ffbc00?style=for-the-badge&logo=wayland&logoColor=black" alt="Wayland Layer-Shell" />
  <img src="https://img.shields.io/badge/Idle%20RAM-~9--18%20MB-a6e3a1?style=for-the-badge" alt="Idle RAM ~9-18 MB" />
  <img src="https://img.shields.io/badge/Fullscreen%20Freeze-0%25%20CPU%2FGPU-89b4fa?style=for-the-badge" alt="Fullscreen Freeze 0% CPU/GPU" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-cba6f7?style=for-the-badge" alt="MIT License" />
  </a>
</p>

<p>
  <strong>Dual-mode iOS Dynamic Island &amp; Caelestia SDF Dashboard</strong> featuring<br/>
  0px top-edge concave screen blending, 16-provider glowing character-synced lyrics,<br/>
  customizable rolling Perf graphs (<code>Layered</code> / <code>Split</code> / <code>Docked</code>), a native drag-and-drop scrollable File Shelf,<br/>
  Hyprland Workspace Overview (classic + Lua IPC), Fullscreen Gaming Freeze, and live Noctalia Material 3 theme sync.
</p>

<p>
  <a href="#-installation">1-Line Install</a> •
  <a href="#-features">Features</a> •
  <a href="#-modes--gestures">Modes &amp; Gestures</a> •
  <a href="#-hyprland-backdrop-blur">Backdrop Blur</a> •
  <a href="#-noctalia-theme-sync">Noctalia Sync</a> •
  <a href="#-cli--keybinds">CLI &amp; Keybinds</a> •
  <a href="#-configuration">Config</a>
</p>

</div>

---

## 📦 Installation

### Prebuilt Binary (1-Line Install — No Rust Needed)

Downloads the latest prebuilt `x86_64` / `aarch64` binary from [GitHub Releases](https://github.com/elyxified/rustxia-island/releases), installs the systemd user service, and runs `sync-noctalia`:

**Arch Linux / CachyOS / EndeavourOS:**
```bash
sudo pacman -S --needed wayland libxkbcommon fontconfig curl playerctl brightnessctl wl-clipboard && curl -fsSL https://raw.githubusercontent.com/elyxified/rustxia-island/main/install.sh | bash
```

**Fedora / Nobara:**
```bash
sudo dnf install -y wayland-devel libxkbcommon fontconfig curl playerctl brightnessctl wl-clipboard && curl -fsSL https://raw.githubusercontent.com/elyxified/rustxia-island/main/install.sh | bash
```

**Ubuntu / Debian / Pop!_OS:**
```bash
sudo apt update && sudo apt install -y libwayland-client0 libxkbcommon0 fontconfig curl playerctl brightnessctl wl-clipboard && curl -fsSL https://raw.githubusercontent.com/elyxified/rustxia-island/main/install.sh | bash
```

**openSUSE (Tumbleweed / Leap):**
```bash
sudo zypper install -y libwayland-client0 libxkbcommon0 fontconfig curl playerctl brightnessctl wl-clipboard && curl -fsSL https://raw.githubusercontent.com/elyxified/rustxia-island/main/install.sh | bash
```

**Universal (Any Linux Distro — binary + systemd service only):**
```bash
curl -fsSL https://raw.githubusercontent.com/elyxified/rustxia-island/main/install.sh | bash
```

> [!TIP]
> Optional extras for audio visualiser, screenshots, color picker, and screen recording: `cava`, `grim`, `slurp`, `hyprpicker`, and `gpu-screen-recorder` / `wl-screenrec` / `wf-recorder`.

<details>
<summary><strong>Build From Source (Arch / Fedora / Any Distro)</strong></summary>

1. Install build tools (`rust`, `wayland`, `libxkbcommon`, `fontconfig`, `pkg-config`).
2. Clone, compile, and install:
   ```bash
   git clone https://github.com/elyxified/rustxia-island.git
   cd rustxia-island
   cargo build --release
   install -Dm755 target/release/rustxia-island ~/.local/bin/rustxia-island
   rustxia-island sync-noctalia
   rustxia-island daemon &
   ```
   On **Fedora / KDE Plasma 6**, you can also run `./install-fedora.sh`.

</details>

<details>
<summary><strong>Auto-Start on Login (systemd user service)</strong></summary>

```bash
systemctl --user daemon-reload
systemctl --user enable --now rustxia-island.service
```

</details>

---

## ✨ Features

| Category | What You Get |
| :--- | :--- |
| **🫧 Liquid SDF Engine & 0px Edge Blend** | Pure-Rust analytical SDF renderer (`wl_shm`) with circular `smin` fillets, iOS metaball pill splitting, **0 px Edge Offset concave screen-edge blending** (seamless top-edge notch ears in both compact and expanded states), `wp_cursor_shape_v1` automatic cursor reset, tight dynamic layer sizing, lazy-loaded idle font unloading, and `glibc` heap trimming (**~9–18 MB RSS**, **0.0% idle CPU**). |
| **📊 Live Rolling Perf Monitor (3 Styles)** | Continuous `550 ms` Catmull-Rom area graphs for **CPU**, **GPU**, **RAM**, and **Network** (0% polling when closed), paired with Storage rings and a liquid-fill BatteryTank. Switch live in Settings between **`Layered`**, **`Split`**, and **`Docked`** card layouts, and customize the **Graph Time Window (`10 s` – `600 s`)** via `−`/`+` 10 s stepper buttons, scroll wheel, or direct keyboard typing (`wl_keyboard`). |
| **🪟 Workspace Overview (`WS`)** | Static one-shot window snapshots when opened (**0% capture CPU/GPU** while sitting in the tab), smooth drag-to-move, drag-to-swap, and close actions supporting both classic Hyprland IPC and **Hyprland Lua IPC (`hl.dsp.*`)**, cursor-position preservation, and a **`WS Follow Move`** toggle (silent move by default). |
| **🎵 16-Provider Parallel Glowing Lyrics** | Parallel wave-racing across **BetterLyrics TTML**, **Kugou KRC** (built-in pure-Rust decryptor), **LyricsPlus**, **Apple Music**, **Syllable-Sync**, **LRCLIB**, **QQ Karaoke**, **Musixmatch**, **lrc.red**, **Unison**, **LastWave**, **YouTube Music / Captions**, **Megalobiz**, and **Genius** — with instant progressive display, disk caching (`~/.cache/rustxia-island/lyrics/`), background prefetch, click-to-seek, and an in-island provider selector. |
| **📂 Scrollable Session File Shelf** | Native Wayland Drag-and-Drop (`wl_data_device` / `wl_data_source`): drag files onto the pill to hold them for your session, scroll cleanly through 4+ held items with a vertical scrollbar indicator (independent from top tab-bar wheel navigation), and drag files right back **out** into Discord, editors, or browsers — plus `+ Clipboard` & `Copy All`. |
| **🎛️ 3-Column Bento Settings (`⚙`)** | Organized into **Appearance** (Mode, Opacity + presets, Rounding, `Edge Offset` with `0px · Blend`, Sync Noctalia), **Performance & Media** (`Layered`/`Split`/`Docked` switcher, editable Graph Time Window, Lyrics Provider, MPRIS Player, Ignore Browsers), and **Behavior** (Low-Profile, Gaming Freeze, Smart Auto-Hide, `WS Follow Move`, `BG Shapes`, Translucent Cards) — plus a live version badge (`v0.8.18`). |
| **🎮 Fullscreen Gaming Freeze & Low-Profile** | Native Hyprland `.socket2.sock` watcher unmaps the Wayland layer surface, drops SHM buffers & fonts, and pauses all polling while gaming (**0% CPU / 0% GPU**). Toggle **Low-Profile (0% GPU)** in Settings to disable blur (`rustxia-island-eco` namespace) and switch lyrics to event-driven line-change updates. |
| **🎨 Automatic Noctalia Sync** | Auto-discovers and live-watches Noctalia templates, `colors.json`, and generated palettes, cross-fading Material 3 color tokens smoothly whenever your wallpaper changes. |

---

## 🌓 Modes & Gestures

Switch anytime via **Settings (`⚙`)** or `rustxia-island mode toggle`:

### 1. iOS Dynamic Island Mode (`dynamic_island`)
* **Scroll Wheel (1 notch on compact pill):** Toggles **One-Line Glowing Lyrics Mode** with character-by-character sweep and inline `[⏮] [⏯] [⏭]` controls on hover.
* **Scroll Wheel (on top tab bar):** Cycles across `[Media] [Perf] [Shelf] [Tools] [WS] [Settings]`. Inside **Shelf**, scrolling below the tab bar scrolls your held file list independently.
* **Right-Click:** Expands or collapses the full hub.
* **Middle-Click:** Opens or closes the **Workspace Overview (`WS`)** directly.
* **Left-Click:** Triggers compact hover smart buttons directly without accidentally blowing open the full hub.
* **Left-Drag across Detached Bubble / Pill:** Cycles cleanly between simultaneous live activities (e.g., **Pomodoro Timer** ↔ **Screen Recorder** ↔ **File Shelf** ↔ **Keep Awake**).
* **Smart OSD Peek:** Volume and Brightness changes glide briefly into the top pill.

### 2. Caelestia Dashboard Mode (`caelestia`)
* **Dashboard:** User card (`~/.face` avatar, WM badge, uptime), stacked clock, interactive calendar, animated CPU/RAM/Disk rings, and mini MPRIS player.
* **Media:** 48-bar 360° radial `cava` visualiser around `Cookie9Sided` album art, animated wavy seekbar, clickable MPRIS source pill, and full glowing character-synced lyrics.
* **Performance:** CPU & iGPU cards (`Layered` / `Split` / `Docked`), Memory & Storage cards, live filled-area Network sparklines, and rising liquid `BatteryTank`.
* **Utilities:** Wi-Fi, Bluetooth, Mic, Game Mode, DND, PipeWire Volume & Brightness sliders, Keep Awake, and Screen Recorder.

---

## 🪟 Hyprland Backdrop Blur

To pair the default **63% glass opacity** with smooth compositor blur while keeping integrated GPU usage low (`xray = true` samples the cached blurred wallpaper instead of re-blurring live windows underneath every frame):

**Lua (`hyprland.lua`):**
```lua
hl.layer_rule({
    name = "rustxia-island",
    match = { namespace = "^rustxia-island$" },
    blur = true,
    xray = true,
    ignore_alpha = 0.45,
    no_anim = true,
})
```

**Classic (`hyprland.conf`):**
```ini
layerrule = blur on, xray on, ignore_alpha 0.45, no_anim on, match:namespace ^rustxia-island$
```

*(When **Low-Profile (0% GPU)** is toggled ON, the daemon automatically switches to namespace `rustxia-island-eco` to bypass blur with zero config changes.)*

---

## 🎨 Noctalia Theme Sync

Run once to register the Noctalia template hook and trigger an instant color sync:

```bash
rustxia-island sync-noctalia
```

> [!TIP]
> Inspect which palette file is active and print resolved hex colors anytime with `rustxia-island debug-theme`.

---

## ⌨️ CLI & Keybinds

Bind any subcommand in Hyprland, Niri, Sway, or KDE Shortcuts:

| Command | Action |
| :--- | :--- |
| `rustxia-island daemon` | Start the Wayland Layer-Shell daemon |
| `rustxia-island toggle` | Expand / collapse the island |
| `rustxia-island open [tab]` | Open directly to `dash`, `media`, `performance`, `utilities`, `shelf`, `tools`, `overview`, or `settings` |
| `rustxia-island close` | Collapse / close on all monitors |
| `rustxia-island toggle-hide` | Toggle manual hide/show of the iOS Dynamic Island (also `hide` / `show`) |
| `rustxia-island mode <ios\|caelestia\|toggle>` | Switch live between iOS Dynamic Island and Caelestia Dashboard |
| `rustxia-island media` | Toggle the **Media & Glowing Lyrics** tab directly |
| `rustxia-island performance` (`perf`) | Toggle the **Performance** telemetry tab (live rolling CPU, GPU, RAM, Disk, Network, Battery) |
| `rustxia-island files` | Toggle the scrollable **Session File Shelf** tab |
| `rustxia-island tools` | Toggle the **Pomodoro & Capture Tools** tab |
| `rustxia-island overview` (`ws`) | Toggle the **Workspace Overview** tab (WS 1–10 with Hyprland classic & Lua IPC; also **middle-click** pill) |
| `rustxia-island settings` | Toggle the 3-column bento **Settings** panel |
| `rustxia-island dash` / `utilities` | Toggle **Dashboard** or **Utilities** (Caelestia mode) |
| `rustxia-island opacity <25..100>` | Set transparency live (e.g. `rustxia-island opacity 63`) |
| `rustxia-island low-profile <on\|off\|toggle>` | Toggle Low-Profile 0% GPU eco mode |
| `rustxia-island lyrics <provider\|auto\|clear-cache>` | Switch lyrics provider or wipe disk cache |
| `rustxia-island top-offset <0..40>` | Set iOS top-edge gap in pixels (`0` enables concave screen-edge blend) |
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

All settings live in `~/.config/rustxia-island/config.toml` and save automatically whenever you adjust controls inside **Settings (`⚙`)**.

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
smart_auto_hide = true
hide_in_fullscreen = true
overview_follow_moved = false
auto_hide_delay_secs = 3.5

[appearance]
smoothing = 24.0
rounding = 28.0          # 0.0 = sharp rectangles everywhere, 28.0 = default curves
border_thickness = 0.0
anim_scale = 1.0
opacity = 0.63           # 63% Noctalia frosted glass
translucent_cards = true
low_profile = false      # true = 0% GPU eco mode (disables blur & continuous anims)
bg_shapes = false        # true = drifting decorative shapes behind Media tab
perf_layout = "split"    # "layered" | "split" | "docked"
perf_graph_secs = 30     # 10..600 seconds rolling history window
ios_top_offset = 8.0     # 0.0 = concave screen-edge blend, 1.0..40.0 = floating gap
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
lyrics_provider = "auto"
```

</details>

---

## 🧠 Architecture & Performance

* **Pure CPU `wl_shm` + Pre-Baked Assets:** Initializing OpenGL/Vulkan per desktop widget pulls ~120–140 MB of Mesa/LLVM overhead. Using an analytical SDF rasterizer with pre-baked cover sprites, partial dirty-rect clearing, and tight dynamic layer-surface resizing keeps rendering under **1 ms** without touching GPU driver RAM.
* **~9–18 MB RSS via Idle Font Unloading & Pool Reclaim:** `fontdue` outline tables load lazily and drop after 3 seconds idle alongside `glibc` `mallopt` / `malloc_trim(0)` heap trimming; oversized expanded SHM `SlotPool`s are freed immediately when collapsing back to the compact pill.
* **Static Overview Snapshots & True 0% Gaming Overhead:** `WS` captures a single snapshot per window and destroys its capture sessions immediately afterward. Entering fullscreen unmaps the Wayland surface (`attach(None)`), frees SHM pools and font tables, stops `cava`, and sleeps on Hyprland's native event socket until you exit fullscreen.

---

<div align="center">

Inspired by **[Caelestia Shell](https://github.com/caelestia-dots/shell)** &amp; built for **[Noctalia](https://github.com/noctalia-dev/noctalia-shell)**

Licensed under the **[MIT License](LICENSE)** · Crafted by **[@elyxified](https://github.com/elyxified)**

</div>
