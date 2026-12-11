//! Automatic Noctalia v5 & v4 palette syncing with smooth animated cross-fade.
//!
//! Resilient to Noctalia reinstalls:
//! - Validates that candidate files actually contain valid hex colors (never unrendered `{{...}}`).
//! - Picks the **most recently modified** valid Noctalia palette file so a stale `palette.toml`
//!   from before a reinstall can never shadow freshly updated `colors.json` or generated app themes.
//! - Supports flat Noctalia JSON (`mSurface`/`mPrimary`), nested Matugen JSON
//!   (`colors.primary.dark` / `colors.primary.default.hex`), TOML, GTK CSS, Hyprland conf,
//!   Qt6ct conf, and Spicetify `color.ini`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use log::info;

use crate::tokens::{BezierSpline, CurveKind};

#[derive(Debug, Clone, Copy)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()? as f32 / 255.0;
                let g = u8::from_str_radix(&s[2..4], 16).ok()? as f32 / 255.0;
                let b = u8::from_str_radix(&s[4..6], 16).ok()? as f32 / 255.0;
                Some(Self::new(r, g, b, 1.0))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()? as f32 / 255.0;
                let g = u8::from_str_radix(&s[2..4], 16).ok()? as f32 / 255.0;
                let b = u8::from_str_radix(&s[4..6], 16).ok()? as f32 / 255.0;
                let a = u8::from_str_radix(&s[6..8], 16).ok()? as f32 / 255.0;
                Some(Self::new(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn with_alpha(mut self, a: f32) -> Self {
        self.a = a;
        self
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub fn luminance(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    pub fn to_hex(self) -> String {
        format!(
            "#{:02x}{:02x}{:02x}",
            (self.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct Palette {
    pub surface: Rgba,
    pub surface_container_low: Rgba,
    pub surface_container: Rgba,
    pub surface_container_high: Rgba,
    pub surface_container_highest: Rgba,
    pub on_surface: Rgba,
    pub on_surface_variant: Rgba,
    pub primary: Rgba,
    pub on_primary: Rgba,
    pub primary_container: Rgba,
    pub on_primary_container: Rgba,
    pub secondary: Rgba,
    pub secondary_container: Rgba,
    pub tertiary: Rgba,
    pub outline: Rgba,
    pub outline_variant: Rgba,
    pub error: Rgba,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            surface: Rgba::from_hex("#141218").unwrap(),
            surface_container_low: Rgba::from_hex("#1d1b20").unwrap(),
            surface_container: Rgba::from_hex("#211f26").unwrap(),
            surface_container_high: Rgba::from_hex("#2b2930").unwrap(),
            surface_container_highest: Rgba::from_hex("#36343b").unwrap(),
            on_surface: Rgba::from_hex("#e6e0e9").unwrap(),
            on_surface_variant: Rgba::from_hex("#cac4d0").unwrap(),
            primary: Rgba::from_hex("#d0bcff").unwrap(),
            on_primary: Rgba::from_hex("#381e72").unwrap(),
            primary_container: Rgba::from_hex("#4f378b").unwrap(),
            on_primary_container: Rgba::from_hex("#eaddff").unwrap(),
            secondary: Rgba::from_hex("#ccc2dc").unwrap(),
            secondary_container: Rgba::from_hex("#4a4458").unwrap(),
            tertiary: Rgba::from_hex("#efb8c8").unwrap(),
            outline: Rgba::from_hex("#938f99").unwrap(),
            outline_variant: Rgba::from_hex("#49454f").unwrap(),
            error: Rgba::from_hex("#f2b8b5").unwrap(),
        }
    }
}

/// Candidate palette source with priority tier:
/// Tier 2 = First-class Noctalia palette files (`colors.json`, `palette.toml`, `palette.json`)
/// Tier 1 = Noctalia-generated app color files (`noctalia.css`, `noctalia-colors.conf`, etc.)
/// Tier 0 = Generic desktop fallbacks (`gtk.css`, Spicetify `color.ini`, Caelestia `scheme.json`)
fn collect_candidate_paths(configured_path: &Path) -> Vec<(PathBuf, u8)> {
    let config_dir = dirs::config_dir();
    let cache_dir = dirs::cache_dir();
    let state_dir = dirs::state_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/state")));

    let mut list: Vec<(PathBuf, u8)> = Vec::new();
    let mut push = |p: Option<PathBuf>, tier: u8| {
        if let Some(path) = p {
            if !list.iter().any(|(existing, _)| existing == &path) {
                list.push((path, tier));
            }
        }
    };

    // Tier 2: Direct Noctalia palette outputs (we compare mtime among all valid Tier 2 files!)
    push(Some(configured_path.to_path_buf()), 2);
    push(config_dir.as_ref().map(|d| d.join("noctalia/colors.json")), 2);
    push(cache_dir.as_ref().map(|d| d.join("noctalia/colors.json")), 2);
    push(state_dir.as_ref().map(|d| d.join("noctalia/colors.json")), 2);
    push(config_dir.as_ref().map(|d| d.join("noctalia/palette.json")), 2);
    push(cache_dir.as_ref().map(|d| d.join("noctalia/palette.json")), 2);
    push(state_dir.as_ref().map(|d| d.join("noctalia/palette.json")), 2);
    push(config_dir.as_ref().map(|d| d.join("noctalia/theme/colors.json")), 2);
    push(cache_dir.as_ref().map(|d| d.join("noctalia-shell/colors.json")), 2);
    push(config_dir.as_ref().map(|d| d.join("noctalia-shell/colors.json")), 2);

    // Tier 1: Noctalia-generated app color templates
    push(config_dir.as_ref().map(|d| d.join("gtk-4.0/noctalia.css")), 1);
    push(config_dir.as_ref().map(|d| d.join("gtk-3.0/noctalia.css")), 1);
    push(config_dir.as_ref().map(|d| d.join("hypr/noctalia/noctalia-colors.conf")), 1);
    push(config_dir.as_ref().map(|d| d.join("hypr/noctalia-colors.conf")), 1);
    push(config_dir.as_ref().map(|d| d.join("niri/noctalia.kdl")), 1);
    push(config_dir.as_ref().map(|d| d.join("qt6ct/colors/noctalia.conf")), 1);
    push(config_dir.as_ref().map(|d| d.join("spicetify/Themes/Noctalia/color.ini")), 1);

    // Tier 0: Generic desktop theme fallbacks
    push(config_dir.as_ref().map(|d| d.join("gtk-4.0/gtk.css")), 0);
    push(config_dir.as_ref().map(|d| d.join("gtk-3.0/gtk.css")), 0);
    push(cache_dir.as_ref().map(|d| d.join("caelestia/scheme.json")), 0);
    if let Some(sp_themes) = config_dir.as_ref().map(|d| d.join("spicetify/Themes")) {
        if let Ok(entries) = fs::read_dir(sp_themes) {
            for e in entries.flatten() {
                let ini = e.path().join("color.ini");
                if ini.exists() {
                    push(Some(ini), 0);
                }
            }
        }
    }

    list
}

/// Discovers the best active Noctalia palette file:
/// - Must exist AND parse at least 2 valid hex colors (ignores unrendered templates / empty files).
/// - Picks the highest tier that has valid files; within the same tier, picks the **newest mtime**
///   so a freshly reinstalled Noctalia writing `colors.json` beats any stale `palette.toml`!
pub fn discover_palette_path(configured_path: &Path) -> Option<PathBuf> {
    let candidates = collect_candidate_paths(configured_path);
    let mut best: Option<(PathBuf, u8, SystemTime)> = None;

    for (path, tier) in candidates {
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let map = parse_color_map(&raw);
        if map.len() < 2 {
            continue;
        }
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(UNIX_EPOCH);

        let replace = match &best {
            None => true,
            Some((_, best_tier, best_mtime)) => {
                tier > *best_tier || (tier == *best_tier && mtime > *best_mtime)
            }
        };
        if replace {
            best = Some((path, tier, mtime));
        }
    }

    best.map(|(p, _, _)| p)
}

/// Diagnostic helper for `rustxia-island debug-theme`.
pub fn debug_theme_discovery(configured_path: &Path) -> String {
    let mut out = String::new();
    let winner = discover_palette_path(configured_path);
    out.push_str("=== Noctalia Theme Auto-Discovery ===\n");
    for (path, tier) in collect_candidate_paths(configured_path) {
        if !path.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&path).unwrap_or_default();
        let count = parse_color_map(&raw).len();
        let age = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|d| format!("{}s ago", d.as_secs()))
            .unwrap_or_else(|| "unknown".into());
        let mark = if winner.as_ref() == Some(&path) {
            " <-- ACTIVE"
        } else {
            ""
        };
        out.push_str(&format!(
            "  [tier {tier}] {} ({count} colors, modified {age}){mark}\n",
            path.display()
        ));
    }
    if let Some(ref p) = winner {
        let pal = Palette::load_from_file(p);
        out.push_str(&format!(
            "\nActive source: {}\n  surface   = {}\n  container = {}\n  primary   = {}\n  secondary = {}\n  tertiary  = {}\n  on_surface= {}\n",
            p.display(),
            pal.surface.to_hex(),
            pal.surface_container.to_hex(),
            pal.primary.to_hex(),
            pal.secondary.to_hex(),
            pal.tertiary.to_hex(),
            pal.on_surface.to_hex(),
        ));
    } else {
        out.push_str("\nNo valid Noctalia palette file found (using default dark M3 palette).\n");
        out.push_str("Tip: run `find ~/.config/noctalia ~/.cache/noctalia ~/.local/state/noctalia -maxdepth 3 2>/dev/null`\n");
    }
    out
}

/// Installs Noctalia v5 (`templates.toml`) & v4 (`user-templates.toml`) templates
/// and refreshes immediately.
pub fn install_noctalia_template() -> Result<String> {
    let config_dir = dirs::config_dir().context("XDG_CONFIG_HOME / ~/.config not found")?;
    let noctalia_dir = config_dir.join("noctalia");
    let templates_dir = noctalia_dir.join("templates");
    let template_file = templates_dir.join("rustxia-island.toml");
    let templates_toml = noctalia_dir.join("templates.toml");
    let user_templates_toml = noctalia_dir.join("user-templates.toml");

    fs::create_dir_all(&templates_dir)?;

    let tpl_body = r#"# Auto-generated by Noctalia theme engine for rustxia-island
surface = "{{colors.surface.default.hex}}"
surface_container_low = "{{colors.surface_container_low.default.hex}}"
surface_container = "{{colors.surface_container.default.hex}}"
surface_container_high = "{{colors.surface_container_high.default.hex}}"
surface_container_highest = "{{colors.surface_container_highest.default.hex}}"
on_surface = "{{colors.on_surface.default.hex}}"
on_surface_variant = "{{colors.on_surface_variant.default.hex}}"
primary = "{{colors.primary.default.hex}}"
on_primary = "{{colors.on_primary.default.hex}}"
primary_container = "{{colors.primary_container.default.hex}}"
on_primary_container = "{{colors.on_primary_container.default.hex}}"
secondary = "{{colors.secondary.default.hex}}"
secondary_container = "{{colors.secondary_container.default.hex}}"
tertiary = "{{colors.tertiary.default.hex}}"
outline = "{{colors.outline.default.hex}}"
outline_variant = "{{colors.outline_variant.default.hex}}"
error = "{{colors.error.default.hex}}"
"#;
    fs::write(&template_file, tpl_body)?;

    // 1. Register in Noctalia v5 `templates.toml`
    let existing_v5 = fs::read_to_string(&templates_toml).unwrap_or_default();
    if !existing_v5.contains("[theme.templates.user.rustxia_island]") {
        let mut updated = existing_v5;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(
            r#"
[theme.templates.user.rustxia_island]
input_path = "$XDG_CONFIG_HOME/noctalia/templates/rustxia-island.toml"
output_path = "$XDG_CONFIG_HOME/rustxia-island/palette.toml"
post_hook = "rustxia-island reload-theme"
"#,
        );
        fs::write(&templates_toml, updated)?;
    }

    // 2. Also register in Noctalia v4 `user-templates.toml` if user is on v4/Quickshell
    let existing_v4 = fs::read_to_string(&user_templates_toml).unwrap_or_default();
    if !existing_v4.contains("[templates.rustxia_island]") {
        let mut updated = existing_v4;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(
            r#"
[templates.rustxia_island]
input_path = "~/.config/noctalia/templates/rustxia-island.toml"
output_path = "~/.config/rustxia-island/palette.toml"
post_hook = "rustxia-island reload-theme"
"#,
        );
        fs::write(&user_templates_toml, updated)?;
    }

    // Trigger Noctalia v5 or v4 template regeneration if CLI is available
    let applied_v5 = Command::new("noctalia")
        .args(["msg", "templates-apply"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if !applied_v5 {
        let _ = Command::new("qs")
            .args(["-c", "noctalia-shell", "ipc", "call", "colorScheme", "reload"])
            .status();
    }

    let palette_out = config_dir.join("rustxia-island/palette.toml");
    // If stale/unrendered palette.toml exists, remove it so live `colors.json` wins immediately
    if palette_out.is_file() {
        if let Ok(raw) = fs::read_to_string(&palette_out) {
            if parse_color_map(&raw).len() < 2 {
                let _ = fs::remove_file(&palette_out);
            }
        }
    }

    let active = discover_palette_path(&palette_out);
    match active {
        Some(p) => Ok(format!(
            "Noctalia templates installed! Active live palette: {}",
            p.display()
        )),
        None => Ok(format!(
            "Installed Noctalia templates at {}. Change your wallpaper or theme in Noctalia once to generate colors.",
            template_file.display()
        )),
    }
}

impl Palette {
    pub fn load_auto(configured_path: &Path) -> (Self, Option<PathBuf>) {
        if let Some(path) = discover_palette_path(configured_path) {
            let pal = Self::load_from_file(&path);
            info!(
                "Loaded live palette from {} (surface={}, primary={})",
                path.display(),
                pal.surface.to_hex(),
                pal.primary.to_hex()
            );
            return (pal, Some(path));
        }
        info!("No Noctalia palette file found; using default dark M3 palette (run `rustxia-island debug-theme`)");
        (Self::default(), None)
    }

    pub fn load_from_file(path: &Path) -> Self {
        let mut palette = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return palette;
        };

        let map = parse_color_map(&raw);
        if map.is_empty() {
            return palette;
        }

        let lookup = |keys: &[&str]| -> Option<Rgba> {
            for &k in keys {
                if let Some(hex) = map.get(k) {
                    if let Some(c) = Rgba::from_hex(hex) {
                        return Some(c);
                    }
                }
            }
            None
        };

        let surface = lookup(&[
            "surface",
            "mSurface",
            "surface_dim",
            "surfaceDim",
            "window_bg_color",
            "view_bg_color",
            "main",
            "sidebar",
            "background",
        ])
        .unwrap_or(palette.surface);

        let on_surface = lookup(&[
            "on_surface",
            "mOnSurface",
            "onSurface",
            "window_fg_color",
            "view_fg_color",
            "text",
            "foreground",
        ])
        .unwrap_or(palette.on_surface);

        let surface_variant = lookup(&[
            "surface_variant",
            "mSurfaceVariant",
            "surfaceVariant",
            "surface_container",
            "surfaceContainer",
            "headerbar_bg_color",
            "card_bg_color",
            "card",
            "player",
        ]);

        let on_surface_variant = lookup(&[
            "on_surface_variant",
            "mOnSurfaceVariant",
            "onSurfaceVariant",
            "subtext",
        ])
        .unwrap_or_else(|| on_surface.lerp(surface, 0.28));

        let primary = lookup(&[
            "primary",
            "mPrimary",
            "accent_bg_color",
            "accent_color",
            "button",
            "button-active",
        ])
        .unwrap_or(palette.primary);

        let on_primary = lookup(&["on_primary", "mOnPrimary", "onPrimary", "accent_fg_color"])
            .unwrap_or_else(|| {
                if primary.luminance() > 0.45 {
                    surface
                } else {
                    Rgba::new(0.98, 0.98, 0.98, 1.0)
                }
            });

        let secondary = lookup(&["secondary", "mSecondary", "tab-active"])
            .unwrap_or_else(|| primary.lerp(on_surface, 0.35));
        let tertiary = lookup(&["tertiary", "mTertiary", "notification"])
            .unwrap_or_else(|| primary.lerp(Rgba::new(0.95, 0.72, 0.80, 1.0), 0.35));
        let outline = lookup(&["outline", "mOutline", "misc"])
            .unwrap_or_else(|| on_surface_variant.lerp(surface, 0.45));
        let error = lookup(&[
            "error",
            "mError",
            "error_bg_color",
            "destructive_bg_color",
            "notification-error",
        ])
        .unwrap_or(palette.error);

        let sc_base = surface_variant.unwrap_or_else(|| surface.lerp(on_surface, 0.08));
        let surface_container_low = lookup(&["surface_container_low", "surfaceContainerLow"])
            .unwrap_or_else(|| surface.lerp(sc_base, 0.55));
        let surface_container = lookup(&["surface_container", "surfaceContainer"]).unwrap_or(sc_base);
        let surface_container_high = lookup(&["surface_container_high", "surfaceContainerHigh"])
            .unwrap_or_else(|| sc_base.lerp(on_surface, 0.07));
        let surface_container_highest =
            lookup(&["surface_container_highest", "surfaceContainerHighest"])
                .unwrap_or_else(|| sc_base.lerp(on_surface, 0.14));

        let primary_container = lookup(&["primary_container", "primaryContainer"])
            .unwrap_or_else(|| surface_container_high.lerp(primary, 0.30));
        let on_primary_container = lookup(&["on_primary_container", "onPrimaryContainer"])
            .unwrap_or_else(|| on_surface.lerp(primary, 0.25));
        let secondary_container = lookup(&["secondary_container", "secondaryContainer"])
            .unwrap_or_else(|| surface_container_high.lerp(secondary, 0.26));
        let outline_variant = lookup(&["outline_variant", "outlineVariant"])
            .unwrap_or_else(|| outline.lerp(surface, 0.50));

        palette.surface = surface;
        palette.surface_container_low = surface_container_low;
        palette.surface_container = surface_container;
        palette.surface_container_high = surface_container_high;
        palette.surface_container_highest = surface_container_highest;
        palette.on_surface = on_surface;
        palette.on_surface_variant = on_surface_variant;
        palette.primary = primary;
        palette.on_primary = on_primary;
        palette.primary_container = primary_container;
        palette.on_primary_container = on_primary_container;
        palette.secondary = secondary;
        palette.secondary_container = secondary_container;
        palette.tertiary = tertiary;
        palette.outline = outline;
        palette.outline_variant = outline_variant;
        palette.error = error;

        palette
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        Self {
            surface: self.surface.lerp(other.surface, t),
            surface_container_low: self
                .surface_container_low
                .lerp(other.surface_container_low, t),
            surface_container: self.surface_container.lerp(other.surface_container, t),
            surface_container_high: self
                .surface_container_high
                .lerp(other.surface_container_high, t),
            surface_container_highest: self
                .surface_container_highest
                .lerp(other.surface_container_highest, t),
            on_surface: self.on_surface.lerp(other.on_surface, t),
            on_surface_variant: self.on_surface_variant.lerp(other.on_surface_variant, t),
            primary: self.primary.lerp(other.primary, t),
            on_primary: self.on_primary.lerp(other.on_primary, t),
            primary_container: self.primary_container.lerp(other.primary_container, t),
            on_primary_container: self
                .on_primary_container
                .lerp(other.on_primary_container, t),
            secondary: self.secondary.lerp(other.secondary, t),
            secondary_container: self.secondary_container.lerp(other.secondary_container, t),
            tertiary: self.tertiary.lerp(other.tertiary, t),
            outline: self.outline.lerp(other.outline, t),
            outline_variant: self.outline_variant.lerp(other.outline_variant, t),
            error: self.error.lerp(other.error, t),
        }
    }
}

fn extract_json_colors(obj: &serde_json::Map<String, serde_json::Value>, out: &mut HashMap<String, String>) {
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            if Rgba::from_hex(s).is_some() {
                out.insert(k.clone(), s.to_string());
            }
        } else if let Some(sub) = v.as_object() {
            // Matugen / Noctalia nested format: `primary: { dark: "#...", default: { hex: "#..." } }`
            for sub_key in ["default", "dark", "hex"] {
                if let Some(inner) = sub.get(sub_key) {
                    if let Some(s) = inner.as_str() {
                        if Rgba::from_hex(s).is_some() {
                            out.insert(k.clone(), s.to_string());
                            break;
                        }
                    } else if let Some(hex_s) = inner.get("hex").and_then(|h| h.as_str()) {
                        if Rgba::from_hex(hex_s).is_some() {
                            out.insert(k.clone(), hex_s.to_string());
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Parses TOML, JSON (Noctalia v4/v5, Matugen, Caelestia), GTK CSS (`@define-color`),
/// Hyprland conf (`$primary = rgb(...)`), Niri KDL, and Spicetify `color.ini`.
fn parse_color_map(raw: &str) -> HashMap<String, String> {
    let trimmed = raw.trim_start();
    let mut out = HashMap::new();

    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(obj) = val.as_object() {
                extract_json_colors(obj, &mut out);
                for sub_key in ["colours", "colors", "dark", "palette"] {
                    if let Some(sub) = obj.get(sub_key).and_then(|v| v.as_object()) {
                        extract_json_colors(sub, &mut out);
                        if let Some(dark_sub) = sub.get("dark").and_then(|v| v.as_object()) {
                            extract_json_colors(dark_sub, &mut out);
                        }
                    }
                }
            }
        }
        return out;
    }

    if let Ok(toml_map) = toml::from_str::<HashMap<String, String>>(trimmed) {
        for (k, v) in toml_map {
            if Rgba::from_hex(&v).is_some() {
                out.insert(k, v);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') || l.starts_with('[') {
            continue;
        }

        if let Some(rest) = l.strip_prefix("@define-color ") {
            let mut parts = rest.split_whitespace();
            if let (Some(name), Some(val)) = (parts.next(), parts.next()) {
                let clean = val.trim_end_matches(';');
                if Rgba::from_hex(clean).is_some() {
                    out.insert(name.to_string(), clean.to_string());
                }
            }
            continue;
        }

        if let Some((lhs, rhs)) = l.split_once('=') {
            let key = lhs.trim().trim_start_matches('$').to_string();
            let val_raw = rhs.split(';').next().unwrap_or(rhs).trim().trim_matches('"');
            let hex = if let Some(inner) = val_raw
                .strip_prefix("rgb(")
                .or_else(|| val_raw.strip_prefix("rgba("))
                .and_then(|s| s.strip_suffix(')'))
            {
                let inner = inner.trim();
                if inner.len() >= 6 && inner.chars().take(6).all(|c| c.is_ascii_hexdigit()) {
                    format!("#{}", &inner[..6])
                } else {
                    continue;
                }
            } else if val_raw.starts_with('#') {
                val_raw.to_string()
            } else if val_raw.len() == 6 && val_raw.chars().all(|c| c.is_ascii_hexdigit()) {
                format!("#{val_raw}")
            } else {
                continue;
            };
            if Rgba::from_hex(&hex).is_some() {
                out.insert(key, hex);
            }
        }
    }

    out
}

pub struct ThemeState {
    current: Palette,
    start: Palette,
    target: Palette,
    started_at: Option<Instant>,
    duration: Duration,
    spline: BezierSpline,
    watched_path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
}

impl ThemeState {
    pub fn new(initial: Palette, watched_path: Option<PathBuf>, transition_ms: u64) -> Self {
        let last_mtime = watched_path
            .as_ref()
            .and_then(|p| fs::metadata(p).ok()?.modified().ok());
        Self {
            current: initial,
            start: initial,
            target: initial,
            started_at: None,
            duration: Duration::from_millis(transition_ms),
            spline: CurveKind::ExpressiveDefaultEffects.spline(),
            watched_path,
            last_mtime,
        }
    }

    pub fn transition_to(&mut self, next: Palette, now: Instant) {
        self.start = self.current;
        self.target = next;
        if self.duration.is_zero() {
            self.current = next;
            self.started_at = None;
        } else {
            self.started_at = Some(now);
        }
    }

    pub fn check_file_changed(&mut self, configured_path: &Path, now: Instant) -> bool {
        let active_path = discover_palette_path(configured_path);
        let Some(path) = active_path else {
            return false;
        };
        let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        let path_changed = self.watched_path.as_ref() != Some(&path);
        let mtime_changed = mtime.is_some() && mtime != self.last_mtime;

        if path_changed || mtime_changed {
            self.watched_path = Some(path.clone());
            self.last_mtime = mtime;
            let next = Palette::load_from_file(&path);
            info!(
                "Palette updated ({} -> primary={}), cross-fading theme",
                path.display(),
                next.primary.to_hex()
            );
            self.transition_to(next, now);
            return true;
        }
        false
    }

    pub fn update(&mut self, now: Instant) -> bool {
        let Some(started_at) = self.started_at else {
            return false;
        };
        let elapsed = now.saturating_duration_since(started_at);
        if elapsed >= self.duration {
            self.current = self.target;
            self.started_at = None;
            return true;
        }
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        self.current = self.start.lerp(&self.target, self.spline.sample(t));
        true
    }

    pub fn palette(&self) -> &Palette {
        &self.current
    }

    pub fn is_animating(&self) -> bool {
        self.started_at.is_some()
    }
}
