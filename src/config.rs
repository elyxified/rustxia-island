//! Configuration schema (`~/.config/rustxia-island/config.toml`) with live save & migration.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::tokens::rounding;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PerfLayout {
    Layered,
    #[default]
    Split,
    Docked,
}

fn default_perf_graph_secs() -> u16 {
    30
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandMode {
    DynamicIsland,
    Caelestia,
}

impl Default for IslandMode {
    fn default() -> Self {
        Self::DynamicIsland
    }
}

impl IslandMode {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "dynamic_island" | "dynamic-island" | "ios" | "island" | "pill" => {
                Some(Self::DynamicIsland)
            }
            "caelestia" | "dashboard" | "dash" | "classic" => Some(Self::Caelestia),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DynamicIsland => "iOS Dynamic Island",
            Self::Caelestia => "Caelestia Dashboard",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModeConfig {
    pub style: IslandMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorMode {
    All,
    Focused,
    Primary,
    Connector,
}

impl Default for MonitorMode {
    fn default() -> Self {
        Self::All
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabId {
    Dash,
    Media,
    Performance,
    Utilities,
}

impl TabId {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "dash" | "dashboard" => Some(Self::Dash),
            "media" | "music" | "lyrics" => Some(Self::Media),
            "performance" | "perf" | "system" => Some(Self::Performance),
            "utilities" | "utils" | "quick" | "settings" => Some(Self::Utilities),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dash => "Dashboard",
            Self::Media => "Media",
            Self::Performance => "Performance",
            Self::Utilities => "Utilities",
        }
    }

    pub fn content_size(self) -> (f32, f32) {
        use crate::tokens::spacing;
        match self {
            Self::Dash => (376.0 + 74.0 + 224.0 + spacing::MEDIUM * 2.0, 366.0),
            Self::Media => (1020.0, 356.0),
            Self::Performance => (920.0, 372.0),
            Self::Utilities => (760.0, 326.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    pub mode: MonitorMode,
    pub connector: String,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            mode: MonitorMode::All,
            connector: "eDP-1".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerConfig {
    pub show_on_hover: bool,
    pub drag_threshold: f32,
    pub hover_strip_height: i32,
    pub horizontal_padding: f32,
    /// Seamlessly hide the iOS pill when no activity (media/timer/rec/shelf/OSD) is running
    pub smart_auto_hide: bool,
    /// Automatically tuck away the island when a fullscreen window is active (Hyprland / Niri)
    pub hide_in_fullscreen: bool,
    #[serde(default)]
    pub overview_follow_moved: bool,
    /// Seconds of inactivity before smart_auto_hide glides the island away
    pub auto_hide_delay_secs: f32,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            show_on_hover: true,
            drag_threshold: 40.0,
            hover_strip_height: 4,
            horizontal_padding: rounding::EXTRA_LARGE,
            smart_auto_hide: true,
            hide_in_fullscreen: true,
            overview_follow_moved: false,
            auto_hide_delay_secs: 3.5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub smoothing: f32,
    pub rounding: f32,
    pub border_thickness: f32,
    pub anim_scale: f32,
    pub opacity: f32,
    pub translucent_cards: bool,
    /// Low-Profile / Eco mode: disables 60 FPS animations, Cava, and glow bloom for ~0% GPU load
    pub low_profile: bool,
    #[serde(default)]
    pub bg_shapes: bool,
    #[serde(default)]
    pub perf_layout: PerfLayout,
    #[serde(default = "default_perf_graph_secs")]
    pub perf_graph_secs: u16,
    /// Distance in logical pixels from the top screen edge in iOS Dynamic Island mode (0..=48)
    pub ios_top_offset: f32,
    pub twelve_hour_clock: bool,
    pub show_clock_seconds: bool,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            smoothing: 24.0,
            rounding: rounding::EXTRA_LARGE,
            border_thickness: 0.0,
            anim_scale: 1.0,
            opacity: 0.63,
            translucent_cards: true,
            low_profile: false,
            bg_shapes: false,
            perf_layout: PerfLayout::Split,
            perf_graph_secs: 30,
            ios_top_offset: 8.0,
            twelve_hour_clock: false,
            show_clock_seconds: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TabsConfig {
    pub order: Vec<TabId>,
    pub default_tab: TabId,
}

impl Default for TabsConfig {
    fn default() -> Self {
        Self {
            order: vec![TabId::Dash, TabId::Media, TabId::Performance, TabId::Utilities],
            default_tab: TabId::Dash,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub palette_path: String,
    pub transition_ms: u64,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            palette_path: "palette.toml".into(),
            transition_ms: 200,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    /// "auto" or an MPRIS player prefix/name (e.g. "spotify", "mpv", "vlc")
    pub preferred_player: String,
    /// When true, "auto" skips browser MPRIS players (Firefox, Zen, Chromium, Chrome, Brave)
    pub ignore_browsers: bool,
    /// Lyrics provider: "auto" (parallel wave race) or specific provider name
    pub lyrics_provider: String,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            preferred_player: "auto".into(),
            ignore_browsers: false,
            lyrics_provider: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: ModeConfig,
    pub monitor: MonitorConfig,
    pub trigger: TriggerConfig,
    pub appearance: AppearanceConfig,
    pub tabs: TabsConfig,
    pub theme: ThemeConfig,
    pub media: MediaConfig,
}

impl Config {
    pub fn config_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rustxia-island")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn resolved_palette_path(&self) -> PathBuf {
        let p = Path::new(&self.theme.palette_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            Self::config_dir().join(p)
        }
    }

    /// Effective animation scale: `0.0` in Low-Profile mode (single-frame instant snaps, 0% GPU animation load).
    #[inline]
    pub fn effective_anim_scale(&self) -> f32 {
        if self.appearance.low_profile {
            0.0
        } else {
            self.appearance.anim_scale
        }
    }

    /// Global corner-rounding multiplier derived from `appearance.rounding`:
    /// `0.0` -> `0.0` (every card, button, pill, slider, switch becomes a crisp rectangle),
    /// `28.0` -> `1.0` (default Caelestia / iOS curves), `36.0` -> `1.285`.
    #[inline]
    pub fn round_scale(&self) -> f32 {
        if self.appearance.rounding <= 0.1 {
            0.0
        } else {
            (self.appearance.rounding / 28.0).clamp(0.0, 1.5)
        }
    }

    #[inline]
    pub fn card_alpha(&self, base_boost: f32) -> f32 {
        if self.appearance.translucent_cards {
            (self.appearance.opacity * base_boost).clamp(0.18, 0.96)
        } else {
            1.0
        }
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::config_dir();
        fs::create_dir_all(&dir)?;
        let serialized = toml::to_string_pretty(self)?;
        fs::write(Self::config_path(), serialized)?;
        Ok(())
    }

    pub fn load_or_create() -> Result<Self> {
        let dir = Self::config_dir();
        let path = Self::config_path();

        if !path.exists() {
            fs::create_dir_all(&dir)
                .with_context(|| format!("Failed to create config dir {}", dir.display()))?;
            let default_cfg = Self::default();
            let serialized = toml::to_string_pretty(&default_cfg)?;
            fs::write(&path, serialized)
                .with_context(|| format!("Failed to write default config {}", path.display()))?;
            return Ok(default_cfg);
        }

        let raw = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read config {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse config {}", path.display()))?;
        if cfg.tabs.order.is_empty() {
            cfg.tabs.order = vec![TabId::Dash, TabId::Media, TabId::Performance, TabId::Utilities];
        }
        cfg.appearance.opacity = cfg.appearance.opacity.clamp(0.20, 1.0);
        cfg.appearance.rounding = cfg.appearance.rounding.clamp(0.0, 36.0);
        cfg.appearance.ios_top_offset = cfg.appearance.ios_top_offset.clamp(0.0, 48.0);
        Ok(cfg)
    }

    pub fn default_tab_index(&self) -> usize {
        self.tabs
            .order
            .iter()
            .position(|&t| t == self.tabs.default_tab)
            .unwrap_or(0)
    }
}
