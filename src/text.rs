//! Lightweight font rendering engine using `fontdue` + pre-blurred Gaussian glow cache.
//!
//! - Auto-discovers Google Sans Flex, Arch, Fedora, & `fc-match` system fonts.
//! - Caches sharp rasterized glyphs AND separable Gaussian-blurred bloom halos on demand
//!   (< 2 MB total RAM) so glowing character-synced lyrics run effortlessly at 60 FPS.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fontdue::{Font, FontSettings};

use crate::renderer::Canvas;
use crate::theme::Rgba;

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct GlyphKey {
    ch: char,
    px_tenths: u32,
    bold: bool,
}

#[derive(Clone)]
struct CachedGlyph {
    width: usize,
    height: usize,
    xmin: i32,
    ymin: i32,
    advance: f32,
    bitmap: Vec<u8>,
}

struct CachedGlow {
    width: usize,
    height: usize,
    pad: i32,
    bitmap: Vec<u8>,
}

pub struct FontEngine {
    regular_path: Option<PathBuf>,
    bold_path: Option<PathBuf>,
    regular: Option<Font>,
    bold: Option<Font>,
    last_font_use: Option<Instant>,
    cache: HashMap<GlyphKey, CachedGlyph>,
    glow_cache: HashMap<GlyphKey, CachedGlow>,
}

impl FontEngine {
    pub fn new() -> Self {
        let regular_path = find_first_existing_font(&[
            dirs::home_dir().map(|h| h.join(".local/share/fonts/GoogleSansFlex.ttf")),
            dirs::home_dir().map(|h| h.join(".local/share/fonts/GoogleSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/GoogleSansFlex.ttf")),
            // Arch Linux paths
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation/LiberationSans-Regular.ttf")),
            // Fedora / RHEL paths
            Some(PathBuf::from("/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto/NotoSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf")),
            Some(PathBuf::from("/usr/share/fonts/rsms-inter-fonts/Inter-Regular.otf")),
            Some(PathBuf::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf")),
            Some(PathBuf::from("/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Regular.otf")),
            Some(PathBuf::from("/usr/share/fonts/gnu-free/FreeSans.ttf")),
            fc_match_font("sans-serif:style=Regular"),
            fc_match_font("sans-serif"),
        ]);

        let bold_path = find_first_existing_font(&[
            dirs::home_dir().map(|h| h.join(".local/share/fonts/GoogleSans-Bold.ttf")),
            // Arch Linux paths
            Some(PathBuf::from("/usr/share/fonts/noto/NotoSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation/LiberationSans-Bold.ttf")),
            // Fedora / RHEL paths
            Some(PathBuf::from("/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/google-noto/NotoSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/rsms-inter-fonts/Inter-Bold.otf")),
            Some(PathBuf::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf")),
            Some(PathBuf::from("/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Bold.otf")),
            Some(PathBuf::from("/usr/share/fonts/gnu-free/FreeSansBold.ttf")),
            fc_match_font("sans-serif:bold"),
        ]);

        Self {
            regular_path,
            bold_path,
            regular: None,
            bold: None,
            last_font_use: None,
            cache: HashMap::with_capacity(128),
            glow_cache: HashMap::with_capacity(64),
        }
    }

    /// Drops parsed `fontdue::Font` outline tables (~15-22 MB) after 3s without new glyph misses,
    /// keeping all rasterized glyph bitmaps cached (~150 KB) for full-speed rendering.
    pub fn unload_idle_fonts(&mut self, now: Instant) -> bool {
        if self.regular.is_none() && self.bold.is_none() {
            return false;
        }
        let idle = self
            .last_font_use
            .map(|t| now.saturating_duration_since(t) >= Duration::from_secs(3))
            .unwrap_or(true);
        if idle {
            self.regular = None;
            self.bold = None;
            self.last_font_use = None;
            crate::trim_heap();
            return true;
        }
        false
    }

    fn load_font_if_needed(&mut self, bold: bool) -> Option<&Font> {
        self.last_font_use = Some(Instant::now());
        if bold {
            if self.bold.is_none() {
                if let Some(ref p) = self.bold_path {
                    self.bold = load_font_path(p);
                }
            }
            if self.bold.is_some() {
                return self.bold.as_ref();
            }
        }
        if self.regular.is_none() {
            if let Some(ref p) = self.regular_path {
                self.regular = load_font_path(p);
            }
        }
        self.regular.as_ref().or(self.bold.as_ref())
    }

    fn glyph_key(ch: char, px_size: f32, bold: bool) -> GlyphKey {
        GlyphKey {
            ch,
            px_tenths: (px_size.max(6.0) * 10.0).round() as u32,
            bold,
        }
    }

    fn ensure_glyph(&mut self, ch: char, px_size: f32, bold: bool) -> Option<GlyphKey> {
        let px = px_size.max(6.0);
        let key = Self::glyph_key(ch, px, bold);
        if !self.cache.contains_key(&key) {
            if self.cache.len() >= 512 {
                self.cache.clear();
                self.glow_cache.clear();
            }
            let (metrics, bitmap) = {
                let font = self.load_font_if_needed(bold)?;
                font.rasterize(ch, px)
            };
            self.cache.insert(
                key,
                CachedGlyph {
                    width: metrics.width,
                    height: metrics.height,
                    xmin: metrics.xmin,
                    ymin: metrics.ymin,
                    advance: metrics.advance_width,
                    bitmap,
                },
            );
        }
        Some(key)
    }

    fn ensure_glow(&mut self, key: GlyphKey, blur_radius: usize) -> Option<()> {
        if self.glow_cache.contains_key(&key) {
            return Some(());
        }
        if self.glow_cache.len() >= 192 {
            self.glow_cache.clear();
        }
        let g = self.cache.get(&key)?;
        let r = blur_radius.clamp(2, 8);
        let gw = g.width + r * 2;
        let gh = g.height + r * 2;
        let mut src = vec![0.0_f32; gw * gh];
        for y in 0..g.height {
            for x in 0..g.width {
                src[(y + r) * gw + (x + r)] = g.bitmap[y * g.width + x] as f32 / 255.0;
            }
        }

        // Separable Gaussian blur kernel (sigma = r * 0.48)
        let sigma = (r as f32 * 0.48).max(1.0);
        let mut kernel = vec![0.0_f32; r * 2 + 1];
        let mut ksum = 0.0_f32;
        for (idx, val) in kernel.iter_mut().enumerate() {
            let d = idx as f32 - r as f32;
            let w = (-d * d / (2.0 * sigma * sigma)).exp();
            *val = w;
            ksum += w;
        }
        for val in &mut kernel {
            *val /= ksum;
        }

        // Horizontal pass
        let mut tmp = vec![0.0_f32; gw * gh];
        for y in 0..gh {
            let row = y * gw;
            for x in 0..gw {
                let mut acc = 0.0_f32;
                for (ki, &kw) in kernel.iter().enumerate() {
                    let sx = (x as isize + ki as isize - r as isize).clamp(0, (gw - 1) as isize) as usize;
                    acc += src[row + sx] * kw;
                }
                tmp[row + x] = acc;
            }
        }

        // Vertical pass + slight boost so soft bloom pops vividly
        let mut out = vec![0u8; gw * gh];
        for y in 0..gh {
            for x in 0..gw {
                let mut acc = 0.0_f32;
                for (ki, &kw) in kernel.iter().enumerate() {
                    let sy = (y as isize + ki as isize - r as isize).clamp(0, (gh - 1) as isize) as usize;
                    acc += tmp[sy * gw + x] * kw;
                }
                let boosted = (acc * 1.65).clamp(0.0, 1.0);
                out[y * gw + x] = (boosted * 255.0 + 0.5) as u8;
            }
        }

        self.glow_cache.insert(
            key,
            CachedGlow {
                width: gw,
                height: gh,
                pad: r as i32,
                bitmap: out,
            },
        );
        Some(())
    }

    pub fn char_advance(&mut self, ch: char, size_px: f32, bold: bool) -> f32 {
        if let Some(key) = self.ensure_glyph(ch, size_px, bold) {
            if let Some(g) = self.cache.get(&key) {
                return g.advance;
            }
        }
        size_px * 0.55
    }

    pub fn measure_width(&mut self, text: &str, size_px: f32, bold: bool) -> f32 {
        let mut w = 0.0;
        for ch in text.chars() {
            w += self.char_advance(ch, size_px, bold);
        }
        w
    }

    /// Draws a single character at exact logical `(pen_x, baseline_y)` with optional luminous
    /// Gaussian glow bloom AND continuous vertical viewport clip/fade `(clip_top..clip_bot)`.
    /// Returns the logical advance width.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glowing_char(
        &mut self,
        canvas: &mut Canvas<'_>,
        ch: char,
        pen_x_logical: f32,
        baseline_y_logical: f32,
        size_px: f32,
        bold: bool,
        text_color: Rgba,
        text_opacity: f32,
        glow_color: Rgba,
        glow_intensity: f32,
        clip_top: f32,
        clip_bot: f32,
        fade_band: f32,
    ) -> f32 {
        let scale = canvas.scale as f32;
        let phys_size = size_px * scale;
        let Some(key) = self.ensure_glyph(ch, phys_size, bold) else {
            return size_px * 0.55;
        };

        let do_glow = glow_intensity > 0.01 && ch != ' ';
        let blur_r = (5 * canvas.scale as usize).clamp(4, 8);
        if do_glow {
            let _ = self.ensure_glow(key, blur_r);
        }

        let Some(g) = self.cache.get(&key) else {
            return size_px * 0.55;
        };
        let advance_logical = g.advance / scale;

        let pen_x = pen_x_logical * scale;
        let baseline_y = baseline_y_logical * scale;
        let gx = (pen_x + g.xmin as f32).round() as i32;
        let gy = (baseline_y - g.height as f32 - g.ymin as f32).round() as i32;

        let clip_top_px = (clip_top * scale).floor() as i32;
        let clip_bot_px = (clip_bot * scale).ceil() as i32;
        let fade_px = (fade_band * scale).max(1.0);

        let vfade = |py: i32| -> f32 {
            if py < clip_top_px || py >= clip_bot_px {
                return 0.0;
            }
            let d_top = (py - clip_top_px) as f32 / fade_px;
            let d_bot = (clip_bot_px - py) as f32 / fade_px;
            let t = d_top.min(d_bot).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };

        // 1. Soft luminous glow halo behind the character
        if do_glow {
            if let Some(glow) = self.glow_cache.get(&key) {
                let ox = gx - glow.pad;
                let oy = gy - glow.pad;
                for row in 0..glow.height {
                    let py = oy + row as i32;
                    if py < 0 || py >= canvas.height {
                        continue;
                    }
                    let vf = vfade(py);
                    if vf <= 0.002 {
                        continue;
                    }
                    let row_off = row * glow.width;
                    for col in 0..glow.width {
                        let cov = glow.bitmap[row_off + col];
                        if cov == 0 {
                            continue;
                        }
                        let px = ox + col as i32;
                        if px < 0 || px >= canvas.width {
                            continue;
                        }
                        let a = (cov as f32 / 255.0) * glow_intensity * vf;
                        canvas.blend_glow_pixel(px, py, glow_color.r, glow_color.g, glow_color.b, a);
                    }
                }
            }
        }

        // 2. Crisp foreground glyph on top
        if text_opacity > 0.002 {
            for row in 0..g.height {
                let py = gy + row as i32;
                if py < 0 || py >= canvas.height {
                    continue;
                }
                let vf = vfade(py);
                if vf <= 0.002 {
                    continue;
                }
                let row_off = row * g.width;
                for col in 0..g.width {
                    let cov = g.bitmap[row_off + col];
                    if cov == 0 {
                        continue;
                    }
                    let px = gx + col as i32;
                    if px < 0 || px >= canvas.width {
                        continue;
                    }
                    let a = (cov as f32 / 255.0) * text_color.a * text_opacity * vf;
                    canvas.blend_rgba_pixel(px, py, text_color.r, text_color.g, text_color.b, a);
                }
            }
        }

        advance_logical
    }


    /// Draws a single glowing character clipped & smoothly faded along BOTH X (`clip_l..clip_r`)
    /// and Y (`clip_t..clip_b`) — used by the iOS One-Line Glowing Lyrics pill!
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glowing_char_xy(
        &mut self,
        canvas: &mut Canvas<'_>,
        ch: char,
        pen_x_logical: f32,
        baseline_y_logical: f32,
        size_px: f32,
        bold: bool,
        text_color: Rgba,
        text_opacity: f32,
        glow_color: Rgba,
        glow_intensity: f32,
        clip_l: f32,
        clip_r: f32,
        h_fade: f32,
    ) -> f32 {
        let scale = canvas.scale as f32;
        let phys_size = size_px * scale;
        let Some(key) = self.ensure_glyph(ch, phys_size, bold) else {
            return size_px * 0.55;
        };

        let do_glow = glow_intensity > 0.01 && ch != ' ';
        let blur_r = (4 * canvas.scale as usize).clamp(3, 7);
        if do_glow {
            let _ = self.ensure_glow(key, blur_r);
        }

        let Some(g) = self.cache.get(&key) else {
            return size_px * 0.55;
        };
        let advance_logical = g.advance / scale;

        // Early horizontal cull: skip rasterization completely if outside clip bounds
        if pen_x_logical + advance_logical < clip_l - 8.0 || pen_x_logical > clip_r + 8.0 {
            return advance_logical;
        }

        let pen_x = pen_x_logical * scale;
        let baseline_y = baseline_y_logical * scale;
        let gx = (pen_x + g.xmin as f32).round() as i32;
        let gy = (baseline_y - g.height as f32 - g.ymin as f32).round() as i32;

        let cl_px = (clip_l * scale).floor() as i32;
        let cr_px = (clip_r * scale).ceil() as i32;
        let hf_px = (h_fade * scale).max(1.0);

        let hfade = |px: i32| -> f32 {
            if px < cl_px || px >= cr_px {
                return 0.0;
            }
            let d_l = (px - cl_px) as f32 / hf_px;
            let d_r = (cr_px - px) as f32 / hf_px;
            let t = d_l.min(d_r).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };

        if do_glow {
            if let Some(glow) = self.glow_cache.get(&key) {
                let ox = gx - glow.pad;
                let oy = gy - glow.pad;
                for row in 0..glow.height {
                    let py = oy + row as i32;
                    if py < 0 || py >= canvas.height {
                        continue;
                    }
                    let row_off = row * glow.width;
                    for col in 0..glow.width {
                        let cov = glow.bitmap[row_off + col];
                        if cov == 0 {
                            continue;
                        }
                        let px = ox + col as i32;
                        if px < cl_px || px >= cr_px || px < 0 || px >= canvas.width {
                            continue;
                        }
                        let a = (cov as f32 / 255.0) * glow_intensity * hfade(px);
                        canvas.blend_glow_pixel(px, py, glow_color.r, glow_color.g, glow_color.b, a);
                    }
                }
            }
        }

        if text_opacity > 0.002 {
            for row in 0..g.height {
                let py = gy + row as i32;
                if py < 0 || py >= canvas.height {
                    continue;
                }
                let row_off = row * g.width;
                for col in 0..g.width {
                    let cov = g.bitmap[row_off + col];
                    if cov == 0 {
                        continue;
                    }
                    let px = gx + col as i32;
                    if px < cl_px || px >= cr_px || px < 0 || px >= canvas.width {
                        continue;
                    }
                    let a = (cov as f32 / 255.0) * text_color.a * text_opacity * hfade(px);
                    canvas.blend_rgba_pixel(px, py, text_color.r, text_color.g, text_color.b, a);
                }
            }
        }

        advance_logical
    }

    /// Draws single-line text anchored at `(x, y)` where `y` is the top of the text box
    /// of height `line_height`. `align`: 0.0 = left, 0.5 = center, 1.0 = right.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        canvas: &mut Canvas<'_>,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        line_height: f32,
        size_px: f32,
        bold: bool,
        color: Rgba,
        opacity: f32,
        align: f32,
    ) {
        if text.is_empty() || opacity <= 0.001 || max_w <= 2.0 {
            return;
        }
        let scale = canvas.scale as f32;
        let phys_size = size_px * scale;

        let max_phys_w = max_w * scale;
        let mut full_phys_w = 0.0_f32;
        for ch in text.chars() {
            full_phys_w += self
                .ensure_glyph(ch, phys_size, bold)
                .and_then(|k| self.cache.get(&k))
                .map_or(phys_size * 0.55, |g| g.advance);
        }

        let (draw_str, total_phys_w): (std::borrow::Cow<'_, str>, f32) = if full_phys_w <= max_phys_w {
            (std::borrow::Cow::Borrowed(text), full_phys_w)
        } else {
            let ellipsis_w = self
                .ensure_glyph('…', phys_size, bold)
                .and_then(|k| self.cache.get(&k))
                .map_or(phys_size * 0.6, |g| g.advance);
            let mut rendered = String::with_capacity(text.len());
            let mut w = 0.0_f32;
            for ch in text.chars() {
                let adv = self
                    .ensure_glyph(ch, phys_size, bold)
                    .and_then(|k| self.cache.get(&k))
                    .map_or(phys_size * 0.55, |g| g.advance);
                if w + adv + ellipsis_w > max_phys_w && !rendered.is_empty() {
                    rendered.push('…');
                    w += ellipsis_w;
                    break;
                }
                rendered.push(ch);
                w += adv;
            }
            (std::borrow::Cow::Owned(rendered), w)
        };

        let start_x = x * scale + ((max_phys_w - total_phys_w).max(0.0)) * align.clamp(0.0, 1.0);
        let baseline_y = y * scale + line_height * scale * 0.5 + phys_size * 0.34;

        let mut pen_x = start_x;
        for ch in draw_str.chars() {
            let Some(key) = self.ensure_glyph(ch, phys_size, bold) else {
                pen_x += phys_size * 0.55;
                continue;
            };
            let Some(g) = self.cache.get(&key) else {
                pen_x += phys_size * 0.55;
                continue;
            };
            let gx = (pen_x + g.xmin as f32).round() as i32;
            let gy = (baseline_y - g.height as f32 - g.ymin as f32).round() as i32;

            for row in 0..g.height {
                let py = gy + row as i32;
                if py < 0 || py >= canvas.height {
                    continue;
                }
                let row_off = row * g.width;
                for col in 0..g.width {
                    let cov = g.bitmap[row_off + col];
                    if cov == 0 {
                        continue;
                    }
                    let px = gx + col as i32;
                    if px < 0 || px >= canvas.width {
                        continue;
                    }
                    let alpha = (cov as f32 / 255.0) * color.a * opacity;
                    canvas.blend_rgba_pixel(px, py, color.r, color.g, color.b, alpha);
                }
            }
            pen_x += g.advance;
        }
    }
}

fn find_first_existing_font(candidates: &[Option<PathBuf>]) -> Option<PathBuf> {
    for path in candidates.iter().flatten() {
        if path.is_file() {
            return Some(path.clone());
        }
    }
    None
}

fn load_font_path(path: &Path) -> Option<Font> {
    let bytes = fs::read(path).ok()?;
    let settings = FontSettings {
        scale: 24.0,
        ..FontSettings::default()
    };
    Font::from_bytes(bytes, settings).ok()
}

fn fc_match_font(pattern: &str) -> Option<PathBuf> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", pattern])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}
