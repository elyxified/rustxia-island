//! Analytical SDF & subpixel Canvas renderer for Caelestia Island (Phase 2 & 3).
//!
//! Renders:
//! - Caelestia's living SDF Blob shell (`blob.frag` / `blobshape.cpp` 1:1 port)
//! - `StateLayer.qml` hover stateOpacity (0.08) + expanding radial press ripples
//! - `Tabs.qml` with Material Symbols, labels, sliding `m3primary` pill indicator & `1px` separator
//! - Full **Dash** tab: `User.qml` (Gem OS badge, Pill avatar, speech-bubble WM pill, ClamShell uptime),
//!   `DateTime.qml` (stacked HH / ••• / MM clock), `Calendar.qml` (month switcher + Sunny today badge),
//!   `Resources.qml` (animated CPU / RAM / Disk circular progress rings), and compact MPRIS Media card
//! - Full **Utilities / Quick Settings** tab: `Toggles.qml` (Wi-Fi, Bluetooth, Mic, GameMode, DND),
//!   `IdleInhibit.qml` (`Keep awake` switch + `Active since` primary chip), `Record.qml` (`wf-recorder`
//!   + `REC` badge + elapsed timer + Region/Audio chips), and Volume/Brightness `FilledSlider`s.

use std::collections::VecDeque;
use std::time::Instant;

use chrono::{Local, Timelike};

use crate::blob::math::cpu_smoothstep;
use crate::blob::{
    eval_docked_pill_metaball_sdf, eval_floating_pill_metaball_sdf, eval_frame_sdf, eval_notch_sdf, prepare_rect,
    sd_rounded_box4, BlobRect, InvertedFrame,
};
use crate::config::{Config, IslandMode, PerfLayout, TabId};
use crate::icons::{draw_icon, Icon};
use crate::hypr_ipc::OverviewBackend;
use crate::island::{CachedWrappedRow, CachedWrappedRun, HitTarget, InteractiveId, IosTab, IslandState, LyricsWrapCache, Rect, SecondaryActivity};
use crate::shelf::FileShelf;
use crate::timer::FocusTimer;
use crate::cava::{CavaEngine, CAVA_BARS};
use crate::lyrics::{split_syllable_chars, LyricLine, LyricsProvider, LyricsStatus};
use crate::media_assets::{BakedMaskKind, BakedSprite, MediaAssets, RgbaImage};
use crate::shapes::{draw_m3_shape, M3ShapeKind};
use crate::system::{format_mmss, format_throughput, OsdKind, SystemBackend, NET_HISTORY_LEN};
use crate::text::FontEngine;
use crate::theme::{Palette, Rgba};
use crate::tokens::{dashboard, font_size, padding, rounding, spacing};

pub struct Canvas<'a> {
    data: &'a mut [u8],
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub round_scale: f32,
}

impl<'a> Canvas<'a> {
    pub fn new(data: &'a mut [u8], width: i32, height: i32, scale: i32, round_scale: f32) -> Self {
        Self {
            data,
            width,
            height,
            scale: scale.max(1),
            round_scale: round_scale.clamp(0.0, 1.5),
        }
    }

    #[inline]
    pub fn clear_transparent(&mut self) {
        self.data.fill(0);
    }

    /// Zeroes only a physical bounding rectangle `(x0, y0, x1, y1)` — ~95% less memory traffic
    /// than clearing the entire surface on compact pill / one-line lyrics frames!
    pub fn clear_rect_phys(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let sx0 = x0.clamp(0, self.width) as usize;
        let sx1 = x1.clamp(0, self.width) as usize;
        let sy0 = y0.clamp(0, self.height) as usize;
        let sy1 = y1.clamp(0, self.height) as usize;
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }
        let w = self.width as usize;
        let span_bytes = (sx1 - sx0) * 4;
        for y in sy0..sy1 {
            let start = (y * w + sx0) * 4;
            self.data[start..start + span_bytes].fill(0);
        }
    }

    /// Ultra-fast integer blit for pre-baked premultiplied ARGB8888 cover sprites
    /// (zero `atan2`, `cos`, or bilinear float sampling per frame!).
    pub fn blit_baked_sprite(&mut self, sprite: &BakedSprite, cx: f32, cy: f32, opacity: f32) {
        if opacity <= 0.002 {
            return;
        }
        let s = self.scale as f32;
        let n = sprite.size as i32;
        let ox = (cx * s - n as f32 * 0.5).round() as i32;
        let oy = (cy * s - n as f32 * 0.5).round() as i32;
        let op_u32 = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let full_op = op_u32 >= 254;

        let y_start = 0.max(-oy);
        let y_end = n.min(self.height - oy);
        let x_start = 0.max(-ox);
        let x_end = n.min(self.width - ox);
        if x_start >= x_end || y_start >= y_end {
            return;
        }

        let n_u = sprite.size as usize;
        for row in y_start..y_end {
            let py = oy + row;
            let src_row = row as usize * n_u;
            for col in x_start..x_end {
                let mut src = sprite.argb[src_row + col as usize];
                if src == 0 {
                    continue;
                }
                if !full_op {
                    let a = (((src >> 24) & 0xff) * op_u32 + 127) / 255;
                    let r = (((src >> 16) & 0xff) * op_u32 + 127) / 255;
                    let g = (((src >> 8) & 0xff) * op_u32 + 127) / 255;
                    let b = ((src & 0xff) * op_u32 + 127) / 255;
                    src = (a << 24) | (r << 16) | (g << 8) | b;
                }
                self.blend_pixel(ox + col, py, src);
            }
        }
    }

    #[inline(always)]
    fn write_pixel(&mut self, x: i32, y: i32, argb: u32) {
        let idx = ((y * self.width + x) * 4) as usize;
        let bytes = argb.to_ne_bytes();
        self.data[idx] = bytes[0];
        self.data[idx + 1] = bytes[1];
        self.data[idx + 2] = bytes[2];
        self.data[idx + 3] = bytes[3];
    }

    #[inline(always)]
    pub fn blend_rgba_pixel(&mut self, x: i32, y: i32, r: f32, g: f32, b: f32, a: f32) {
        let sa = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        if sa == 0 {
            return;
        }
        let sr = ((r.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
        let sg = ((g.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
        let sb = ((b.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
        let src = (sa << 24) | (sr << 16) | (sg << 8) | sb;
        self.blend_pixel(x, y, src);
    }

    /// Additive-luminous bloom blend for glowing synced lyrics (adds light without darkening text).
    #[inline(always)]
    pub fn blend_glow_pixel(&mut self, x: i32, y: i32, r: f32, g: f32, b: f32, intensity: f32) {
        let a = intensity.clamp(0.0, 1.0);
        if a <= 0.002 {
            return;
        }
        let idx = ((y * self.width + x) * 4) as usize;
        let dst = u32::from_ne_bytes([
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]);
        let da = (dst >> 24) & 0xff;
        let dr = (dst >> 16) & 0xff;
        let dg = (dst >> 8) & 0xff;
        let db = dst & 0xff;

        let add_r = (r.clamp(0.0, 1.0) * a * 255.0) as u32;
        let add_g = (g.clamp(0.0, 1.0) * a * 255.0) as u32;
        let add_b = (b.clamp(0.0, 1.0) * a * 255.0) as u32;

        // Soft screen-additive mix preserving premultiplied alpha cap
        let oa = (da + (a * 160.0) as u32).min(255);
        let cap = oa.max(da);
        let or = (dr + add_r).min(cap);
        let og = (dg + add_g).min(cap);
        let ob = (db + add_b).min(cap);

        let out = ((oa << 24) | (or << 16) | (og << 8) | ob).to_ne_bytes();
        self.data[idx] = out[0];
        self.data[idx + 1] = out[1];
        self.data[idx + 2] = out[2];
        self.data[idx + 3] = out[3];
    }

    #[inline(always)]
    fn blend_pixel(&mut self, x: i32, y: i32, src: u32) {
        let sa = (src >> 24) & 0xff;
        if sa == 0 {
            return;
        }
        let idx = ((y * self.width + x) * 4) as usize;
        if sa == 255 {
            let bytes = src.to_ne_bytes();
            self.data[idx] = bytes[0];
            self.data[idx + 1] = bytes[1];
            self.data[idx + 2] = bytes[2];
            self.data[idx + 3] = bytes[3];
            return;
        }
        let dst = u32::from_ne_bytes([
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]);
        let out = blend_over(dst, src).to_ne_bytes();
        self.data[idx] = out[0];
        self.data[idx + 1] = out[1];
        self.data[idx + 2] = out[2];
        self.data[idx + 3] = out[3];
    }

    #[inline]
    fn fill_span_opaque_or_blend(&mut self, y: i32, x0: i32, x1: i32, src: u32, overwrite: bool) {
        let sx0 = x0.clamp(0, self.width);
        let sx1 = x1.clamp(0, self.width);
        if sx0 >= sx1 || y < 0 || y >= self.height {
            return;
        }
        let sa = (src >> 24) & 0xff;
        if sa == 0 && !overwrite {
            return;
        }
        let row_offset = (y * self.width) as usize;
        let slice = &mut self.data[(row_offset + sx0 as usize) * 4..(row_offset + sx1 as usize) * 4];
        if overwrite || sa == 255 {
            let bytes = src.to_ne_bytes();
            for px in slice.chunks_exact_mut(4) {
                px[0] = bytes[0];
                px[1] = bytes[1];
                px[2] = bytes[2];
                px[3] = bytes[3];
            }
        } else {
            for px in slice.chunks_exact_mut(4) {
                let dst = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
                let out = blend_over(dst, src).to_ne_bytes();
                px[0] = out[0];
                px[1] = out[1];
                px[2] = out[2];
                px[3] = out[3];
            }
        }
    }

    pub fn draw_circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba, opacity: f32) {
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let x0 = ((cx - r - 1.0) * s).floor().max(0.0) as i32;
        let x1 = ((cx + r + 1.0) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((cy - r - 1.0) * s).floor().max(0.0) as i32;
        let y1 = ((cy + r + 1.0) * s).ceil().min(self.height as f32) as i32;
        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv - cy;
            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv - cx;
                let d = px.hypot(py) - r;
                if d < aa {
                    let cov = if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    };
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity * cov);
                }
            }
        }
    }

    pub fn draw_circle_ring(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        stroke: f32,
        color: Rgba,
        opacity: f32,
    ) {
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let hw = stroke * 0.5;
        let outer = r + hw + 1.0;
        let x0 = ((cx - outer) * s).floor().max(0.0) as i32;
        let x1 = ((cx + outer) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((cy - outer) * s).floor().max(0.0) as i32;
        let y1 = ((cy + outer) * s).ceil().min(self.height as f32) as i32;
        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv - cy;
            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv - cx;
                let d = (px.hypot(py) - r).abs() - hw;
                if d < aa {
                    let cov = if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    };
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity * cov);
                }
            }
        }
    }

    /// Draws an anti-aliased circular progress arc from `start_deg` to `end_deg` (0° = right, 90° = down).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_arc_ring(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        stroke: f32,
        start_deg: f32,
        end_deg: f32,
        color: Rgba,
        opacity: f32,
    ) {
        if (end_deg - start_deg).abs() < 0.5 {
            return;
        }
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let hw = stroke * 0.5;
        let outer = r + hw + 1.5;

        let a0 = start_deg.to_radians();
        let a1 = end_deg.to_radians();
        let span = a1 - a0;

        // Round endcaps
        let cap0 = (cx + r * a0.cos(), cy + r * a0.sin());
        let cap1 = (cx + r * a1.cos(), cy + r * a1.sin());

        let x0 = ((cx - outer) * s).floor().max(0.0) as i32;
        let x1 = ((cx + outer) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((cy - outer) * s).floor().max(0.0) as i32;
        let y1 = ((cy + outer) * s).ceil().min(self.height as f32) as i32;

        for iy in y0..y1 {
            let y = (iy as f32 + 0.5) * inv;
            let py = y - cy;
            for ix in x0..x1 {
                let x = (ix as f32 + 0.5) * inv;
                let px = x - cx;
                let ring_d = (px.hypot(py) - r).abs() - hw;
                if ring_d > aa + 2.0 {
                    continue;
                }
                let mut ang = py.atan2(px);
                while ang < a0 {
                    ang += std::f32::consts::TAU;
                }
                let d = if ang <= a1 {
                    ring_d
                } else {
                    let d0 = (x - cap0.0).hypot(y - cap0.1) - hw;
                    let d1 = (x - cap1.0).hypot(y - cap1.1) - hw;
                    if span >= std::f32::consts::TAU - 0.01 {
                        ring_d
                    } else {
                        d0.min(d1)
                    }
                };
                if d < aa {
                    let cov = if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    };
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity * cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_line(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stroke: f32,
        color: Rgba,
        opacity: f32,
    ) {
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let hw = stroke * 0.5;
        let min_x = ((x0.min(x1) - hw - 1.0) * s).floor().max(0.0) as i32;
        let max_x = ((x0.max(x1) + hw + 1.0) * s).ceil().min(self.width as f32) as i32;
        let min_y = ((y0.min(y1) - hw - 1.0) * s).floor().max(0.0) as i32;
        let max_y = ((y0.max(y1) + hw + 1.0) * s).ceil().min(self.height as f32) as i32;

        let vx = x1 - x0;
        let vy = y1 - y0;
        let len_sq = (vx * vx + vy * vy).max(1e-6);

        for iy in min_y..max_y {
            let py = (iy as f32 + 0.5) * inv;
            for ix in min_x..max_x {
                let px = (ix as f32 + 0.5) * inv;
                let t = (((px - x0) * vx + (py - y0) * vy) / len_sq).clamp(0.0, 1.0);
                let dist = (px - (x0 + vx * t)).hypot(py - (y0 + vy * t)) - hw;
                if dist < aa {
                    let cov = if dist <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, dist)
                    };
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity * cov);
                }
            }
        }
    }

    pub fn draw_triangle(
        &mut self,
        p0: (f32, f32),
        p1: (f32, f32),
        p2: (f32, f32),
        color: Rgba,
        opacity: f32,
    ) {
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let min_x = ((p0.0.min(p1.0).min(p2.0) - 1.0) * s).floor().max(0.0) as i32;
        let max_x = ((p0.0.max(p1.0).max(p2.0) + 1.0) * s)
            .ceil()
            .min(self.width as f32) as i32;
        let min_y = ((p0.1.min(p1.1).min(p2.1) - 1.0) * s).floor().max(0.0) as i32;
        let max_y = ((p0.1.max(p1.1).max(p2.1) + 1.0) * s)
            .ceil()
            .min(self.height as f32) as i32;

        let area = (p1.0 - p0.0) * (p2.1 - p0.1) - (p2.0 - p0.0) * (p1.1 - p0.1);
        if area.abs() < 1e-5 {
            return;
        }
        let sign = area.signum();

        for iy in min_y..max_y {
            let py = (iy as f32 + 0.5) * inv;
            for ix in min_x..max_x {
                let px = (ix as f32 + 0.5) * inv;
                let e0 = ((p1.0 - p0.0) * (py - p0.1) - (px - p0.0) * (p1.1 - p0.1)) * sign;
                let e1 = ((p2.0 - p1.0) * (py - p1.1) - (px - p1.0) * (p2.1 - p1.1)) * sign;
                let e2 = ((p0.0 - p2.0) * (py - p2.1) - (px - p2.0) * (p0.1 - p2.1)) * sign;
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity);
                }
            }
        }
    }

    /// Draws a square `RgbaImage` clipped cleanly to an analytical `M3ShapeKind` (or circle if `None`).
    #[allow(clippy::too_many_arguments)]
    /// Draws a square `RgbaImage` clipped to a rounded rectangle whose corner radius scales with `canvas.round_scale`.
    /// At `round_scale == 0.0`, renders a razor-sharp square!
    #[allow(clippy::too_many_arguments)]
    /// Draws a rectangular `RgbaImage` (e.g. live captured window thumbnail) clipped to a rounded rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_rect(
        &mut self,
        img: &RgbaImage,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        base_radius: f32,
        opacity: f32,
    ) {
        if w <= 1.0 || h <= 1.0 || opacity <= 0.001 {
            return;
        }
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hw = w * 0.5;
        let hh = h * 0.5;
        let rad = if self.round_scale <= 0.001 {
            0.0
        } else {
            (base_radius * self.round_scale).min(hw.min(hh))
        };
        let x0 = ((x - 1.0) * s).floor().max(0.0) as i32;
        let x1 = ((x + w + 1.0) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((y - 1.0) * s).floor().max(0.0) as i32;
        let y1 = ((y + h + 1.0) * s).ceil().min(self.height as f32) as i32;

        let iw = img.width as usize;
        let ih = img.height as usize;
        if iw == 0 || ih == 0 {
            return;
        }
        let inner_x0 = x + rad + aa;
        let inner_x1 = x + w - rad - aa;
        let inner_y0 = y + rad + aa;
        let inner_y1 = y + h - rad - aa;
        let inv_w = 1.0 / w;
        let inv_h = 1.0 / h;
        let iw_max = (iw - 1) as f32;
        let ih_max = (ih - 1) as f32;

        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv;
            let v = ((py - y) * inv_h).clamp(0.0, 1.0);
            let sy = (v * ih_max).round() as usize;
            let row_off = sy * iw * 4;
            let y_in_core = py >= inner_y0 && py <= inner_y1;

            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv;
                let cov = if y_in_core && px >= inner_x0 && px <= inner_x1 {
                    1.0
                } else {
                    let d = sd_rounded_box4(px, py, cx, cy, hw, hh, [rad; 4]);
                    if d >= aa {
                        continue;
                    }
                    if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    }
                };
                let u = ((px - x) * inv_w).clamp(0.0, 1.0);
                let sx = (u * iw_max) as usize;
                let off = row_off + sx * 4;
                let sr = img.pixels[off];
                let sg = img.pixels[off + 1];
                let sb = img.pixels[off + 2];
                let sa = img.pixels[off + 3];
                if cov >= 0.999 && opacity >= 0.99 && sa == 255 {
                    let di = (iy as usize * self.width as usize + ix as usize) * 4;
                    if di + 3 < self.data.len() {
                        self.data[di] = sb;
                        self.data[di + 1] = sg;
                        self.data[di + 2] = sr;
                        self.data[di + 3] = 255;
                    }
                } else {
                    self.blend_rgba_pixel(
                        ix,
                        iy,
                        sr as f32 * (1.0 / 255.0),
                        sg as f32 * (1.0 / 255.0),
                        sb as f32 * (1.0 / 255.0),
                        (sa as f32 * (1.0 / 255.0)) * opacity * cov,
                    );
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn draw_rounded_rect_image(
        &mut self,
        img: &RgbaImage,
        cx: f32,
        cy: f32,
        size: f32,
        base_radius: f32,
        opacity: f32,
    ) {
        if size <= 1.0 || opacity <= 0.001 {
            return;
        }
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let half = size * 0.5;
        let rad = if self.round_scale <= 0.001 {
            0.0
        } else {
            (base_radius * self.round_scale).min(half)
        };
        let x0 = ((cx - half - 1.0) * s).floor().max(0.0) as i32;
        let x1 = ((cx + half + 1.0) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((cy - half - 1.0) * s).floor().max(0.0) as i32;
        let y1 = ((cy + half + 1.0) * s).ceil().min(self.height as f32) as i32;

        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv;
            let v = (py - (cy - half)) / size;
            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv;
                let d = sd_rounded_box4(px, py, cx, cy, half, half, [rad; 4]);
                if d < aa {
                    let cov = if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    };
                    let u = (px - (cx - half)) / size;
                    let sample = img.sample_bilinear(u, v);
                    self.blend_rgba_pixel(
                        ix,
                        iy,
                        sample[0],
                        sample[1],
                        sample[2],
                        sample[3] * opacity * cov,
                    );
                }
            }
        }
    }

    pub fn draw_masked_image(
        &mut self,
        img: &RgbaImage,
        cx: f32,
        cy: f32,
        size: f32,
        shape: Option<M3ShapeKind>,
        opacity: f32,
    ) {
        if size <= 1.0 || opacity <= 0.001 {
            return;
        }
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let r = size * 0.5;
        let x0 = ((cx - r - 1.0) * s).floor().max(0.0) as i32;
        let x1 = ((cx + r + 1.0) * s).ceil().min(self.width as f32) as i32;
        let y0 = ((cy - r - 1.0) * s).floor().max(0.0) as i32;
        let y1 = ((cy + r + 1.0) * s).ceil().min(self.height as f32) as i32;

        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv - cy;
            let v = (py + r) / size;
            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv - cx;
                let d = match shape {
                    Some(k) => k.sdf(px, py, r),
                    None => px.hypot(py) - r,
                };
                if d < aa {
                    let cov = if d <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, d)
                    };
                    let u = (px + r) / size;
                    let sample = img.sample_bilinear(u, v);
                    self.blend_rgba_pixel(
                        ix,
                        iy,
                        sample[0],
                        sample[1],
                        sample[2],
                        sample[3] * opacity * cov,
                    );
                }
            }
        }
    }

    /// Draws an animated sinusoidal wavy progress line (`wavyline.cpp` parity).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_wavy_line(
        &mut self,
        x0: f32,
        y_center: f32,
        length: f32,
        stroke: f32,
        amplitude: f32,
        wavelength: f32,
        phase: f32,
        color: Rgba,
        opacity: f32,
    ) {
        if length <= 1.0 || opacity <= 0.001 {
            return;
        }
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let aa = 0.65 * inv;
        let hw = stroke * 0.5;
        let max_y_off = amplitude + hw + 1.5;

        let px0 = ((x0 - hw - 1.0) * s).floor().max(0.0) as i32;
        let px1 = ((x0 + length + hw + 1.0) * s)
            .ceil()
            .min(self.width as f32) as i32;
        let py0 = ((y_center - max_y_off) * s).floor().max(0.0) as i32;
        let py1 = ((y_center + max_y_off) * s)
            .ceil()
            .min(self.height as f32) as i32;

        let omega = std::f32::consts::TAU / wavelength.max(8.0);
        let x1 = x0 + length;

        for iy in py0..py1 {
            let py = (iy as f32 + 0.5) * inv;
            for ix in px0..px1 {
                let px = (ix as f32 + 0.5) * inv;
                let clamped_x = px.clamp(x0, x1);
                let wave_y = y_center + amplitude * ((clamped_x - x0) * omega - phase).sin();
                // Correct Euclidean distance using curve slope |dy/dx|
                let slope = amplitude * omega * ((clamped_x - x0) * omega - phase).cos();
                let dist = if px >= x0 && px <= x1 {
                    (py - wave_y).abs() / (1.0 + slope * slope).sqrt() - hw
                } else {
                    (px - clamped_x).hypot(py - wave_y) - hw
                };
                if dist < aa {
                    let cov = if dist <= -aa {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa, aa, dist)
                    };
                    self.blend_rgba_pixel(
                        ix,
                        iy,
                        color.r,
                        color.g,
                        color.b,
                        color.a * opacity * cov,
                    );
                }
            }
        }
    }

    /// Draws a smooth filled-area sparkline matching `sparklineitem.cpp`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_sparkline_deque(
        &mut self,
        rect: Rect,
        values: &VecDeque<f32>,
        history_len: usize,
        max_val: f32,
        stroke: f32,
        color: Rgba,
        fill_alpha: f32,
        opacity: f32,
    ) {
        if values.len() < 2 || history_len < 2 || rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let max_v = max_val.max(1.0);
        let step_x = rect.w / (history_len - 1) as f32;
        let len = values.len();
        let start_x = rect.x + rect.w - (len - 1) as f32 * step_x;

        // 1. Filled area under curve (fast column scan)
        let s = self.scale as f32;
        let inv = 1.0 / s;
        let bottom_py = ((rect.y + rect.h) * s).floor().min(self.height as f32) as i32;
        let x_start_px = (start_x.max(rect.x) * s).floor().max(0.0) as i32;
        let x_end_px = ((rect.x + rect.w) * s).ceil().min(self.width as f32) as i32;

        for ix in x_start_px..x_end_px {
            let lx = (ix as f32 + 0.5) * inv;
            let fidx = ((lx - start_x) / step_x).clamp(0.0, (len - 1) as f32);
            let i0 = fidx.floor() as usize;
            let i1 = (i0 + 1).min(len - 1);
            let frac = fidx - i0 as f32;
            let v = values[i0] + (values[i1] - values[i0]) * frac;
            let top_y = rect.y + rect.h - (v / max_v).clamp(0.0, 1.0) * (rect.h - 4.0) - 2.0;
            let top_py = (top_y * s).ceil().max(rect.y * s) as i32;
            for iy in top_py..bottom_py {
                if iy >= 0 && iy < self.height {
                    // Subtle vertical gradient from fill_alpha at top to 25% at bottom
                    let gy = ((iy as f32 * inv - top_y) / (rect.y + rect.h - top_y).max(1.0))
                        .clamp(0.0, 1.0);
                    let a = fill_alpha * (1.0 - gy * 0.72) * opacity;
                    self.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, a);
                }
            }
        }

        // 2. Anti-aliased line stroke
        let mut prev_x = start_x;
        let mut prev_y =
            rect.y + rect.h - (values[0] / max_v).clamp(0.0, 1.0) * (rect.h - 4.0) - 2.0;
        for (i, &val) in values.iter().enumerate().skip(1) {
            let x = start_x + i as f32 * step_x;
            let y = rect.y + rect.h - (val / max_v).clamp(0.0, 1.0) * (rect.h - 4.0) - 2.0;
            self.draw_line(prev_x, prev_y, x, y, stroke, color, opacity);
            prev_x = x;
            prev_y = y;
        }
    }
}


#[inline(always)]
fn pack_premul(c: Rgba, alpha_mult: f32) -> u32 {
    let a = (c.a * alpha_mult).clamp(0.0, 1.0);
    if a <= 0.001 {
        return 0;
    }
    let a8 = (a * 255.0 + 0.5) as u32;
    let r8 = ((c.r.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
    let g8 = ((c.g.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
    let b8 = ((c.b.clamp(0.0, 1.0) * a) * 255.0 + 0.5) as u32;
    (a8 << 24) | (r8 << 16) | (g8 << 8) | b8
}

#[inline(always)]
fn blend_over(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xff;
    let inv = 255 - sa;
    let da = (dst >> 24) & 0xff;
    let dr = (dst >> 16) & 0xff;
    let dg = (dst >> 8) & 0xff;
    let db = dst & 0xff;

    let sr = (src >> 16) & 0xff;
    let sg = (src >> 8) & 0xff;
    let sb = src & 0xff;

    let oa = (sa + ((da * inv + 127) / 255)).min(255);
    let or = (sr + ((dr * inv + 127) / 255)).min(255);
    let og = (sg + ((dg * inv + 127) / 255)).min(255);
    let ob = (sb + ((db * inv + 127) / 255)).min(255);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

/// Renders the entire island frame, updating interactive `hit_targets` along the way.
#[allow(clippy::too_many_arguments)]
/// Renders the island frame, clearing only `clear_rect` (or full surface if `None`),
/// and returns the physical pixel bounding rect `(x0, y0, x1, y1)` actually drawn this frame
/// so the Wayland runtime can submit minimal `damage_buffer` regions!
pub fn render_island(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    logical_h: f32,
    clear_rect: Option<(i32, i32, i32, i32)>,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    cava: &mut CavaEngine,
    lyrics: &LyricsProvider,
    shelf: &FileShelf,
    timer: &FocusTimer,
    ov: &OverviewBackend,
    now: Instant,
    elapsed_sec: f32,
) -> Option<(i32, i32, i32, i32)> {
    match clear_rect {
        Some((x0, y0, x1, y1)) => canvas.clear_rect_phys(x0, y0, x1, y1),
        None => canvas.clear_transparent(),
    }
    island.hit_targets.clear();

    let glass_pal = glass_palette(*palette, cfg);
    let palette = &glass_pal;
    let s = canvas.scale as f32;

    if cfg.mode.style == IslandMode::DynamicIsland {
        if island.ios_visibility.value() <= 0.01 {
            return None;
        }
        let pill = island.island_rect(logical_w, cfg);
        let ear_pad = if cfg.appearance.ios_top_offset <= 0.5 { 28.0 } else { 6.0 };
        let mut x0 = pill.x - ear_pad;
        let mut y0 = (pill.y - 6.0).min(0.0);
        let mut x1 = pill.x + pill.w + ear_pad;
        let mut y1 = pill.y + pill.h + 6.0;
        if let Some((bcx, bcy, bhw, bhh)) = island.ios_bubble_capsule(logical_w, cfg) {
            x0 = x0.min(bcx - bhw - 6.0);
            y0 = y0.min(bcy - bhh - 6.0);
            x1 = x1.max(bcx + bhw + 6.0);
            y1 = y1.max(bcy + bhh + 6.0);
        }
        draw_ios_dynamic_island(
            canvas,
            logical_w,
            logical_h,
            island,
            palette,
            cfg,
            fonts,
            sys,
            assets,
            cava,
            lyrics,
            shelf,
            timer,
            ov,
            elapsed_sec,
        );
        draw_active_ripples(canvas, island, palette, 1.0, now);
        return Some((
            (x0 * s).floor().max(0.0) as i32,
            (y0 * s).floor().max(0.0) as i32,
            (x1 * s).ceil().min(canvas.width as f32) as i32,
            (y1 * s).ceil().min(canvas.height as f32) as i32,
        ));
    }

    let border_mode = cfg.appearance.border_thickness > 0.5;
    if !island.is_visible(cfg) && !border_mode {
        return None;
    }

    // 1. Living Caelestia SDF Blob shell
    draw_island_blob(canvas, logical_w, logical_h, island, palette, cfg, border_mode);

    if !island.is_visible(cfg) {
        return Some((0, 0, canvas.width, ((cfg.appearance.border_thickness + cfg.appearance.smoothing + 4.0) * s).ceil().min(canvas.height as f32) as i32));
    }

    let ui_opacity = island.opacity(cfg);

    // 2. Exact Caelestia Tabs.qml + Settings Gear button
    draw_tab_bar(canvas, logical_w, island, palette, cfg, fonts, ui_opacity);

    // 3. Active Tab Content (or in-island Settings panel)
    if island.settings_open {
        let content = island.content_rect(logical_w, cfg);
        draw_settings_panel(canvas, island, content, palette, cfg, fonts, sys, ui_opacity);
    } else {
        let tab = cfg
            .tabs
            .order
            .get(island.active_tab)
            .copied()
            .unwrap_or(TabId::Dash);

        match tab {
            TabId::Dash => {
                draw_dash_tab(canvas, logical_w, island, palette, cfg, fonts, sys, assets, ui_opacity)
            }
            TabId::Utilities => {
                draw_utilities_tab(canvas, logical_w, island, palette, cfg, fonts, sys, ui_opacity)
            }
            TabId::Media => draw_media_tab(
                canvas,
                logical_w,
                island,
                palette,
                cfg,
                fonts,
                sys,
                assets,
                cava,
                lyrics,
                ui_opacity,
                elapsed_sec,
            ),
            TabId::Performance => {
                draw_performance_tab(canvas, logical_w, island, palette, cfg, fonts, sys, ui_opacity)
            }
        }
    }

    // 4. StateLayer.qml press ripples clipped cleanly to their widget bounds
    draw_active_ripples(canvas, island, palette, ui_opacity, now);

    if border_mode {
        Some((0, 0, canvas.width, canvas.height))
    } else {
        let ir = island.island_rect(logical_w, cfg);
        let pad = cfg.appearance.smoothing + 6.0;
        Some((
            ((ir.x - pad) * s).floor().max(0.0) as i32,
            0,
            ((ir.x + ir.w + pad) * s).ceil().min(canvas.width as f32) as i32,
            ((ir.y + ir.h + 8.0) * s).ceil().min(canvas.height as f32) as i32,
        ))
    }
}

fn register_hit(island: &mut IslandState, id: InteractiveId, rect: Rect, radius: f32) {
    island.hit_targets.push(HitTarget { id, rect, radius });
}

fn draw_state_layer_hover(
    canvas: &mut Canvas<'_>,
    island: &IslandState,
    id: InteractiveId,
    rect: Rect,
    radius: f32,
    tint: Rgba,
    opacity: f32,
) {
    if island.hovered_target == Some(id) {
        draw_sdf_rect(
            canvas,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            [radius; 4],
            tint.with_alpha(0.08),
            Rgba::new(0.0, 0.0, 0.0, 0.0),
            0.0,
            opacity,
        );
    }
}

fn draw_active_ripples(
    canvas: &mut Canvas<'_>,
    island: &IslandState,
    palette: &Palette,
    opacity: f32,
    now: Instant,
) {
    let scale = canvas.scale as f32;
    let inv = 1.0 / scale;
    let rs = canvas.round_scale;
    for ripple in &island.ripples {
        let Some((rad, alpha)) = ripple.sample(now) else {
            continue;
        };
        // Track the widget's LIVE current rect so resizing/switching tabs never leaves a ghost ripple!
        let Some(target) = island.hit_targets.iter().find(|t| t.id == ripple.target_id) else {
            continue;
        };
        let b = target.rect;
        let cx = b.x + b.w * 0.5;
        let cy = b.y + b.h * 0.5;
        let hw = b.w * 0.5;
        let hh = b.h * 0.5;
        let r = if rs <= 0.001 {
            0.0
        } else {
            (target.radius * rs).min(hw.min(hh))
        };
        let press_x = b.x + ripple.local_x.clamp(0.0, b.w);
        let press_y = b.y + ripple.local_y.clamp(0.0, b.h);

        let x0 = (b.x * scale).floor().max(0.0) as i32;
        let x1 = ((b.x + b.w) * scale).ceil().min(canvas.width as f32) as i32;
        let y0 = (b.y * scale).floor().max(0.0) as i32;
        let y1 = ((b.y + b.h) * scale).ceil().min(canvas.height as f32) as i32;

        for iy in y0..y1 {
            let py = (iy as f32 + 0.5) * inv;
            for ix in x0..x1 {
                let px = (ix as f32 + 0.5) * inv;
                let dist = (px - press_x).hypot(py - press_y);
                if dist > rad {
                    continue;
                }
                if sd_rounded_box4(px, py, cx, cy, hw, hh, [r; 4]) <= 0.0 {
                    let edge = 1.0 - cpu_smoothstep(rad * 0.78, rad, dist);
                    canvas.blend_rgba_pixel(
                        ix,
                        iy,
                        palette.on_surface.r,
                        palette.on_surface.g,
                        palette.on_surface.b,
                        alpha * edge * opacity,
                    );
                }
            }
        }
    }
}

// =============================================================================
// Exact Port of `Tabs.qml`
// =============================================================================

fn draw_tab_bar(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let tabs = island.tab_rects(logical_w, cfg);
    if tabs.is_empty() {
        return;
    }

    let first = tabs[0];
    let last = tabs[tabs.len() - 1];
    let bar_w = (last.x + last.w) - first.x;
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    for (i, r) in tabs.iter().enumerate() {
        let tab_id = cfg.tabs.order[i];
        let is_current = !island.settings_open && i == island.active_tab;
        let hit_id = InteractiveId::Tab(i);

        // StateLayer pill behind icon + label (matches Tabs.qml StateLayer)
        let label = tab_id.label();
        let text_w = fonts.measure_width(label, font_size::NORMAL, is_current);
        let pill_w = (text_w + padding::LARGE * 2.0).max(84.0).min(r.w - 8.0);
        let pill_h = r.h - 4.0;
        let pill_rect = Rect {
            x: r.x + (r.w - pill_w) * 0.5,
            y: r.y + 2.0,
            w: pill_w,
            h: pill_h,
        };

        register_hit(island, hit_id, pill_rect, rounding::MEDIUM);
        let tint = if is_current {
            palette.primary
        } else {
            palette.on_surface
        };
        draw_state_layer_hover(canvas, island, hit_id, pill_rect, rounding::MEDIUM, tint, opacity);

        let fg = if is_current {
            palette.primary
        } else {
            palette.on_surface_variant
        };
        let icon = match tab_id {
            TabId::Dash => Icon::Dashboard,
            TabId::Media => Icon::QueueMusic,
            TabId::Performance => Icon::Speed,
            TabId::Utilities => Icon::Tune,
        };

        draw_icon(
            canvas,
            icon,
            r.x + r.w * 0.5,
            r.y + 13.0,
            18.0,
            fg,
            opacity,
            is_current,
        );
        fonts.draw_text(
            canvas,
            label,
            r.x,
            r.y + 24.0,
            r.w,
            18.0,
            font_size::NORMAL,
            is_current,
            fg,
            opacity,
            0.5,
        );
    }

    // Sliding primary indicator pill (`Tabs.qml`: height 3, radius full)
    let slot_w = bar_w / tabs.len() as f32;
    let ind_w = island.indicator_width.value();
    let ind_cx = first.x + (island.indicator_pos.value() + 0.5) * slot_w;
    let ind_h = dashboard::TAB_INDICATOR_HEIGHT;
    let ind_y = first.y + first.h + 2.0;

    draw_sdf_rect(
        canvas,
        ind_cx - ind_w * 0.5,
        ind_y,
        ind_w,
        ind_h,
        [ind_h * 0.5; 4],
        palette.primary,
        transparent,
        0.0,
        opacity,
    );

    // Settings Gear button on right side of tab bar
    let gear_r = island.caelestia_settings_btn_rect(logical_w, cfg);
    register_hit(island, InteractiveId::ToggleSettings, gear_r, gear_r.h * 0.5);
    let gear_bg = if island.settings_open {
        palette.primary_container
    } else {
        palette.surface_container_high
    };
    let gear_fg = if island.settings_open {
        palette.primary
    } else {
        palette.on_surface_variant
    };
    draw_sdf_rect(
        canvas,
        gear_r.x,
        gear_r.y,
        gear_r.w,
        gear_r.h,
        [gear_r.h * 0.5; 4],
        gear_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(
        canvas,
        island,
        InteractiveId::ToggleSettings,
        gear_r,
        gear_r.h * 0.5,
        palette.primary,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::Settings,
        gear_r.x + gear_r.w * 0.5,
        gear_r.y + gear_r.h * 0.5,
        18.0,
        gear_fg,
        opacity,
        island.settings_open,
    );

    // 1px m3outlineVariant separator (`Tabs.qml`) spanning full island width
    let full_bar_w = (gear_r.x + gear_r.w) - first.x;
    draw_sdf_rect(
        canvas,
        first.x,
        ind_y + ind_h,
        full_bar_w,
        1.0,
        [0.0; 4],
        palette.outline_variant.with_alpha(0.55),
        transparent,
        0.0,
        opacity,
    );
}

// =============================================================================
// Exact Port of `Dash.qml` (User, DateTime, Calendar, Resources, Media)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_dash_tab(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    opacity: f32,
) {
    let content = island.content_rect(logical_w, cfg);
    let gap = spacing::MEDIUM;
    let card_bg = palette.surface_container;
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    let col_left_w = 376.0_f32.min(content.w * 0.56);
    let col_dt_w = dashboard::DATE_TIME_WIDTH;
    let col_res_w = 74.0;
    let col_media_w = (content.w - col_left_w - col_res_w - gap * 2.0).max(180.0);

    let top_row_h = 116.0;
    let bot_row_h = (content.h - top_row_h - gap).max(180.0);
    let bot_row_y = content.y + top_row_h + gap;

    // -------------------------------------------------------------------------
    // 1. User Card (`User.qml` — top-left, 340 x 116, radius extraLarge = 28)
    // -------------------------------------------------------------------------
    let user_rect = Rect {
        x: content.x,
        y: content.y,
        w: col_left_w,
        h: top_row_h,
    };
    draw_sdf_rect(
        canvas,
        user_rect.x,
        user_rect.y,
        user_rect.w,
        user_rect.h,
        [rounding::EXTRA_LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_user_card(canvas, user_rect, palette, fonts, sys, assets, opacity);

    // -------------------------------------------------------------------------
    // 2. DateTime Card (`DateTime.qml` — bottom-left col 0, 110 wide, radius large = 16)
    // -------------------------------------------------------------------------
    let dt_rect = Rect {
        x: content.x,
        y: bot_row_y,
        w: col_dt_w,
        h: bot_row_h,
    };
    draw_sdf_rect(
        canvas,
        dt_rect.x,
        dt_rect.y,
        dt_rect.w,
        dt_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_datetime_card(canvas, dt_rect, palette, cfg, fonts, opacity);

    // -------------------------------------------------------------------------
    // 3. Calendar Card (`Calendar.qml` — bottom-center, radius extraLarge = 28)
    // -------------------------------------------------------------------------
    let cal_x = content.x + col_dt_w + gap;
    let cal_w = (col_left_w - col_dt_w - gap).max(200.0);
    let cal_rect = Rect {
        x: cal_x,
        y: bot_row_y,
        w: cal_w,
        h: bot_row_h,
    };
    draw_sdf_rect(
        canvas,
        cal_rect.x,
        cal_rect.y,
        cal_rect.w,
        cal_rect.h,
        [rounding::EXTRA_LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_calendar_card(canvas, island, cal_rect, palette, fonts, sys, opacity);

    // -------------------------------------------------------------------------
    // 4. Resources Card (`Resources.qml` — top+bottom col 1, 74 wide, radius large = 16)
    // -------------------------------------------------------------------------
    let res_x = content.x + col_left_w + gap;
    let res_rect = Rect {
        x: res_x,
        y: content.y,
        w: col_res_w,
        h: content.h,
    };
    draw_sdf_rect(
        canvas,
        res_rect.x,
        res_rect.y,
        res_rect.w,
        res_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_resources_card(canvas, res_rect, island, palette, opacity);

    // -------------------------------------------------------------------------
    // 5. Compact Media Card (`dash/Media.qml` — full-height right col, radius extraLarge*2)
    // -------------------------------------------------------------------------
    let media_x = res_x + col_res_w + gap;
    let media_rect = Rect {
        x: media_x,
        y: content.y,
        w: col_media_w,
        h: content.h,
    };
    draw_sdf_rect(
        canvas,
        media_rect.x,
        media_rect.y,
        media_rect.w,
        media_rect.h,
        [rounding::EXTRA_LARGE * 1.6; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_dash_media_card(canvas, island, media_rect, palette, fonts, sys, assets, opacity);
}

fn draw_user_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    opacity: f32,
) {
    let pad = padding::LARGE;
    let inner_x = r.x + pad;
    let inner_y = r.y + pad;
    let inner_h = r.h - pad * 2.0;

    // Gem OS logo badge (`User.qml` logoShape)
    let logo_box = dashboard::LOGO_SIZE + padding::SMALL * 2.0;
    let logo_cx = inner_x + padding::EXTRA_SMALL + logo_box * 0.5;
    let logo_cy = inner_y + logo_box * 0.5;
    draw_m3_shape(
        canvas,
        M3ShapeKind::Gem,
        logo_cx,
        logo_cy,
        logo_box,
        palette.primary_container,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::Dashboard,
        logo_cx,
        logo_cy,
        18.0,
        palette.on_primary_container,
        opacity,
        true,
    );

    // Pill profile avatar (`User.qml` pfpContainer)
    let pfp_size = inner_h;
    let pfp_x = inner_x + logo_box - 12.0;
    let pfp_cx = pfp_x + pfp_size * 0.5;
    let pfp_cy = inner_y + pfp_size * 0.5;
    draw_m3_shape(
        canvas,
        M3ShapeKind::Pill,
        pfp_cx,
        pfp_cy,
        pfp_size,
        palette.surface_container_highest,
        opacity,
    );
    if let Some(face) = assets.face_image() {
        canvas.draw_masked_image(&face, pfp_cx, pfp_cy, pfp_size, Some(M3ShapeKind::Pill), opacity);
    } else {
        draw_icon(
            canvas,
            Icon::Person,
            pfp_cx,
            pfp_cy,
            pfp_size * 0.46,
            palette.on_surface_variant,
            opacity,
            true,
        );
    }

    // Speech-bubble WM pill (`User.qml` bubble1, bubble2, wmContainer)
    let pfp_right = pfp_x + pfp_size;
    let wm_text = format!("{}...", sys.dash.wm_name);
    let wm_w = (fonts.measure_width(&wm_text, font_size::SMALLER, false) + 46.0)
        .min((r.x + r.w - pfp_right - 22.0).max(80.0));
    let wm_h = 26.0;
    let wm_x = pfp_right + 14.0;
    let wm_y = inner_y + 2.0;

    canvas.draw_circle(pfp_right + 9.0, wm_y + wm_h + 7.0, 4.5, palette.secondary_container, opacity);
    canvas.draw_circle(pfp_right + 16.0, wm_y + wm_h, 7.0, palette.secondary_container, opacity);

    draw_sdf_rect(
        canvas,
        wm_x,
        wm_y,
        wm_w,
        wm_h,
        [rounding::LARGE_INCREASED; 4],
        palette.secondary_container,
        Rgba::new(0.0, 0.0, 0.0, 0.0),
        0.0,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::Window,
        wm_x + 14.0,
        wm_y + wm_h * 0.5,
        13.0,
        palette.on_primary_container,
        opacity,
        false,
    );
    fonts.draw_text(
        canvas,
        &wm_text,
        wm_x + 24.0,
        wm_y,
        wm_w - 30.0,
        wm_h,
        font_size::SMALLER,
        false,
        palette.on_primary_container,
        opacity,
        0.0,
    );

    // ClamShell uptime badge + `up X` label (`User.qml` uptimeShape)
    let up_size = dashboard::UPTIME_SIZE + padding::SMALL;
    let up_cx = pfp_right - 6.0 + up_size * 0.5;
    let up_cy = inner_y + inner_h - up_size * 0.5 + 2.0;
    draw_m3_shape(
        canvas,
        M3ShapeKind::ClamShell,
        up_cx,
        up_cy,
        up_size,
        palette.tertiary,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::Uptime,
        up_cx,
        up_cy,
        16.0,
        palette.surface,
        opacity,
        false,
    );

    let up_label = format!("up {}", sys.dash.uptime_short);
    let label_x = up_cx + up_size * 0.5 + spacing::SMALL;
    fonts.draw_text(
        canvas,
        &up_label,
        label_x,
        up_cy - 11.0,
        (r.x + r.w - label_x - pad).max(40.0),
        22.0,
        font_size::NORMAL,
        false,
        palette.on_surface,
        opacity,
        0.0,
    );
}

fn draw_datetime_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let now = Local::now();
    let hour_str = if cfg.appearance.twelve_hour_clock {
        now.format("%I").to_string()
    } else {
        now.format("%H").to_string()
    };
    let min_str = now.format("%M").to_string();

    let total_block_h = if cfg.appearance.show_clock_seconds || cfg.appearance.twelve_hour_clock {
        142.0
    } else {
        112.0
    };
    let mut y = r.y + (r.h - total_block_h) * 0.5;

    // Stacked Hour (`DateTime.qml`: size 28, weight DemiBold, m3secondary)
    fonts.draw_text(
        canvas,
        &hour_str,
        r.x,
        y,
        r.w,
        34.0,
        font_size::EXTRA_LARGE,
        true,
        palette.secondary,
        opacity,
        0.5,
    );
    y += 34.0;

    // Three primary dots (`•••`)
    let dot_r = 3.0;
    let mid_y = y + 12.0;
    for dx in [-11.0_f32, 0.0, 11.0] {
        canvas.draw_circle(r.x + r.w * 0.5 + dx, mid_y, dot_r, palette.primary, opacity);
    }
    y += 24.0;

    // Stacked Minute
    fonts.draw_text(
        canvas,
        &min_str,
        r.x,
        y,
        r.w,
        34.0,
        font_size::EXTRA_LARGE,
        true,
        palette.secondary,
        opacity,
        0.5,
    );
    y += 36.0;

    if cfg.appearance.show_clock_seconds {
        let sec_str = format!(":{:02}", now.second());
        fonts.draw_text(
            canvas,
            &sec_str,
            r.x,
            y,
            r.w,
            22.0,
            font_size::LARGE,
            true,
            palette.primary,
            opacity,
            0.5,
        );
    } else if cfg.appearance.twelve_hour_clock {
        let ampm = now.format("%p").to_string();
        fonts.draw_text(
            canvas,
            &ampm,
            r.x,
            y,
            r.w,
            22.0,
            font_size::LARGE,
            true,
            palette.primary,
            opacity,
            0.5,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_calendar_card(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let pad = padding::MEDIUM;
    let inner_x = r.x + pad;
    let inner_w = r.w - pad * 2.0;
    let mut y = r.y + pad;

    // Month header row (`chevron_left`, Month Year title, `chevron_right`)
    let nav_h = 26.0;
    let btn_w = 26.0;

    let prev_rect = Rect {
        x: inner_x,
        y,
        w: btn_w,
        h: nav_h,
    };
    let next_rect = Rect {
        x: inner_x + inner_w - btn_w,
        y,
        w: btn_w,
        h: nav_h,
    };
    let title_rect = Rect {
        x: inner_x + btn_w + 4.0,
        y,
        w: inner_w - (btn_w + 4.0) * 2.0,
        h: nav_h,
    };

    register_hit(island, InteractiveId::CalPrevMonth, prev_rect, nav_h * 0.5);
    register_hit(island, InteractiveId::CalNextMonth, next_rect, nav_h * 0.5);
    register_hit(island, InteractiveId::CalToday, title_rect, nav_h * 0.5);

    draw_state_layer_hover(canvas, island, InteractiveId::CalPrevMonth, prev_rect, nav_h * 0.5, palette.on_surface, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::CalNextMonth, next_rect, nav_h * 0.5, palette.on_surface, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::CalToday, title_rect, nav_h * 0.5, palette.primary, opacity);

    draw_icon(canvas, Icon::ChevronLeft, prev_rect.x + btn_w * 0.5, y + nav_h * 0.5, 14.0, palette.on_surface, opacity, false);
    draw_icon(canvas, Icon::ChevronRight, next_rect.x + btn_w * 0.5, y + nav_h * 0.5, 14.0, palette.on_surface, opacity, false);

    let title = sys.calendar_title();
    fonts.draw_text(
        canvas,
        &title,
        title_rect.x,
        y,
        title_rect.w,
        nav_h,
        font_size::LARGER,
        true,
        palette.primary,
        opacity,
        0.5,
    );
    y += nav_h + 4.0;

    // Day-of-week header (`DayOfWeekRow`)
    let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let cell_w = inner_w / 7.0;
    let dow_h = 18.0;
    for (i, d_label) in days.iter().enumerate() {
        let fg = if i == 0 || i == 6 {
            palette.tertiary
        } else {
            palette.on_surface
        };
        fonts.draw_text(
            canvas,
            d_label,
            inner_x + cell_w * i as f32,
            y,
            cell_w,
            dow_h,
            font_size::SMALL,
            true,
            fg,
            opacity,
            0.5,
        );
    }
    y += dow_h + 2.0;

    // 6x7 MonthGrid with `MaterialShape.Sunny` today indicator (`Calendar.qml`)
    let grid_h = (r.y + r.h - pad - y).max(120.0);
    let cell_h = grid_h / 6.0;
    let cells = sys.calendar_cells();

    for (idx, (day, is_curr, is_today, is_weekend)) in cells.iter().enumerate() {
        let row = idx / 7;
        let col = idx % 7;
        let cx = inner_x + cell_w * (col as f32 + 0.5);
        let cy = y + cell_h * (row as f32 + 0.5);

        if *is_today {
            let badge_size = cell_w.min(cell_h) * 0.94;
            draw_m3_shape(
                canvas,
                M3ShapeKind::Sunny,
                cx,
                cy,
                badge_size,
                palette.primary,
                opacity,
            );
        }

        let fg = if *is_today {
            palette.on_primary
        } else if *is_weekend {
            palette.tertiary
        } else {
            palette.on_surface_variant
        };
        let day_alpha = if *is_today || *is_curr { opacity } else { opacity * 0.4 };

        fonts.draw_text(
            canvas,
            &day.to_string(),
            inner_x + cell_w * col as f32,
            y + cell_h * row as f32,
            cell_w,
            cell_h,
            font_size::SMALL,
            *is_today,
            fg,
            day_alpha,
            0.5,
        );
    }
}

fn draw_resources_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    island: &IslandState,
    palette: &Palette,
    opacity: f32,
) {
    let pad = padding::LARGE;
    let inner_h = (r.h - pad * 2.0).max(150.0);
    let slot_h = (inner_h - spacing::MEDIUM * 2.0) / 3.0;
    let ring_r = ((r.w - pad * 2.0).min(slot_h) * 0.5).max(18.0);
    let stroke = dashboard::RESOURCE_PROGRESS_THICKNESS;
    let cx = r.x + r.w * 0.5;

    let items = [
        (Icon::Cpu, island.cpu_anim.value(), palette.primary),
        (Icon::Memory, island.mem_anim.value(), palette.tertiary),
        (Icon::Storage, island.storage_anim.value(), palette.secondary),
    ];

    for (i, (icon, val, fg)) in items.iter().enumerate() {
        let cy = r.y + pad + slot_h * 0.5 + i as f32 * (slot_h + spacing::MEDIUM);
        // Track ring
        canvas.draw_circle_ring(
            cx,
            cy,
            ring_r - stroke * 0.5,
            stroke,
            palette.surface_container_highest,
            opacity,
        );
        // Active progress arc starting at 12 o'clock (-90°)
        let sweep = val.clamp(0.0, 1.0) * 360.0;
        if sweep > 1.0 {
            canvas.draw_arc_ring(
                cx,
                cy,
                ring_r - stroke * 0.5,
                stroke,
                -90.0,
                -90.0 + sweep,
                *fg,
                opacity,
            );
        }
        draw_icon(canvas, *icon, cx, cy, 17.0, *fg, opacity, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dash_media_card(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    opacity: f32,
) {
    let pad = padding::LARGE;
    let inner_w = r.w - pad * 2.0;
    let cx = r.x + r.w * 0.5;

    // Exact `dash/Media.qml`: CoverArt circular thumbnail + 180° arc around top (`startAngle: -180`, `sweepAngle: 180`)
    let disc_r = (inner_w * 0.39).clamp(44.0, 62.0);
    let disc_cy = r.y + pad + disc_r + 10.0;
    let stroke = dashboard::MEDIA_PROGRESS_THICKNESS;
    let cover_diameter = (disc_r - stroke - 3.0) * 2.0;

    let phys_d = (cover_diameter * canvas.scale as f32).round().max(16.0) as u32;
    if let Some(sprite) = assets.baked_cover(phys_d, BakedMaskKind::Circle) {
        canvas.blit_baked_sprite(&sprite, cx, disc_cy, opacity);
    } else {
        canvas.draw_circle(cx, disc_cy, cover_diameter * 0.5, palette.primary_container, opacity);
        draw_icon(
            canvas,
            Icon::MusicNote,
            cx,
            disc_cy,
            disc_r * 0.62,
            palette.on_primary_container,
            opacity,
            true,
        );
    }

    let progress = sys.dash.live_media_progress();
    canvas.draw_arc_ring(
        cx,
        disc_cy,
        disc_r,
        stroke,
        -180.0,
        0.0,
        palette.surface_container_highest,
        opacity,
    );
    if progress > 0.005 {
        canvas.draw_arc_ring(
            cx,
            disc_cy,
            disc_r,
            stroke,
            -180.0,
            -180.0 + 180.0 * progress,
            palette.primary,
            opacity,
        );
    }

    // Track title & artist
    let text_y = disc_cy + disc_r + spacing::LARGE;
    fonts.draw_text(
        canvas,
        &sys.dash.media_title,
        r.x + pad,
        text_y,
        inner_w,
        22.0,
        font_size::LARGER,
        true,
        palette.on_surface,
        opacity,
        0.5,
    );
    fonts.draw_text(
        canvas,
        &sys.dash.media_artist,
        r.x + pad,
        text_y + 22.0,
        inner_w,
        18.0,
        font_size::SMALLER,
        false,
        palette.on_surface_variant,
        opacity,
        0.5,
    );

    // Transport buttons row: Prev | Play/Pause | Next
    let ctrl_y = r.y + r.h - pad - 44.0;
    let play_size = 44.0;
    let side_size = 34.0;

    let play_rect = Rect {
        x: cx - play_size * 0.5,
        y: ctrl_y,
        w: play_size,
        h: play_size,
    };
    let prev_rect = Rect {
        x: play_rect.x - spacing::SMALL - side_size,
        y: ctrl_y + (play_size - side_size) * 0.5,
        w: side_size,
        h: side_size,
    };
    let next_rect = Rect {
        x: play_rect.x + play_size + spacing::SMALL,
        y: ctrl_y + (play_size - side_size) * 0.5,
        w: side_size,
        h: side_size,
    };

    register_hit(island, InteractiveId::MediaPrev, prev_rect, side_size * 0.5);
    register_hit(island, InteractiveId::MediaPlayPause, play_rect, play_size * 0.5);
    register_hit(island, InteractiveId::MediaNext, next_rect, side_size * 0.5);

    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    draw_sdf_rect(
        canvas,
        prev_rect.x,
        prev_rect.y,
        prev_rect.w,
        prev_rect.h,
        [side_size * 0.5; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::MediaPrev, prev_rect, side_size * 0.5, palette.on_surface, opacity);
    draw_icon(canvas, Icon::SkipPrev, prev_rect.x + side_size * 0.5, prev_rect.y + side_size * 0.5, 16.0, palette.on_surface, opacity, true);

    draw_sdf_rect(
        canvas,
        play_rect.x,
        play_rect.y,
        play_rect.w,
        play_rect.h,
        [play_size * 0.5; 4],
        palette.primary,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::MediaPlayPause, play_rect, play_size * 0.5, palette.on_primary, opacity);
    draw_icon(
        canvas,
        if sys.dash.media_playing { Icon::Pause } else { Icon::Play },
        play_rect.x + play_size * 0.5,
        play_rect.y + play_size * 0.5,
        20.0,
        palette.on_primary,
        opacity,
        true,
    );

    draw_sdf_rect(
        canvas,
        next_rect.x,
        next_rect.y,
        next_rect.w,
        next_rect.h,
        [side_size * 0.5; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::MediaNext, next_rect, side_size * 0.5, palette.on_surface, opacity);
    draw_icon(canvas, Icon::SkipNext, next_rect.x + side_size * 0.5, next_rect.y + side_size * 0.5, 16.0, palette.on_surface, opacity, true);
}

// =============================================================================
// Exact Port of `Toggles.qml`, `IdleInhibit.qml`, `Record.qml` & Sliders
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_utilities_tab(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let content = island.content_rect(logical_w, cfg);
    let gap = spacing::MEDIUM;
    let card_bg = palette.surface_container;
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    let left_w = (content.w - gap) * 0.52;
    let right_w = content.w - left_w - gap;
    let right_x = content.x + left_w + gap;

    // -------------------------------------------------------------------------
    // Left Top: Quick Toggles Card (`Toggles.qml`)
    // -------------------------------------------------------------------------
    let toggles_h = 114.0;
    let toggles_rect = Rect {
        x: content.x,
        y: content.y,
        w: left_w,
        h: toggles_h,
    };
    draw_sdf_rect(
        canvas,
        toggles_rect.x,
        toggles_rect.y,
        toggles_rect.w,
        toggles_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    fonts.draw_text(
        canvas,
        "Quick toggles",
        toggles_rect.x + padding::LARGE,
        toggles_rect.y + padding::MEDIUM,
        toggles_rect.w - padding::LARGE * 2.0,
        20.0,
        font_size::NORMAL,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );

    let toggle_items = [
        (InteractiveId::ToggleWifi, Icon::Wifi, sys.utils.wifi_enabled),
        (InteractiveId::ToggleBluetooth, Icon::Bluetooth, sys.utils.bluetooth_enabled),
        (
            InteractiveId::ToggleMic,
            if sys.utils.mic_muted { Icon::MicOff } else { Icon::Mic },
            !sys.utils.mic_muted,
        ),
        (InteractiveId::ToggleGameMode, Icon::Gamepad, sys.utils.game_mode),
        (InteractiveId::ToggleDnd, Icon::Dnd, sys.utils.dnd),
    ];

    let row_y = toggles_rect.y + 42.0;
    let row_h = 54.0;
    let btn_gap = spacing::SMALL;
    let btn_w = ((toggles_rect.w - padding::LARGE * 2.0 - btn_gap * (toggle_items.len() as f32 - 1.0))
        / toggle_items.len() as f32)
        .max(36.0);

    for (i, (id, icon, active)) in toggle_items.iter().enumerate() {
        let bx = toggles_rect.x + padding::LARGE + (btn_w + btn_gap) * i as f32;
        let br = Rect {
            x: bx,
            y: row_y,
            w: btn_w,
            h: row_h,
        };
        let rad = if *active {
            row_h * 0.5
        } else {
            rounding::LARGE_INCREASED
        };
        register_hit(island, *id, br, rad);

        let bg = if *active {
            palette.primary
        } else {
            palette.surface_container_highest
        };
        let fg = if *active {
            palette.on_primary
        } else {
            palette.on_surface_variant
        };
        draw_sdf_rect(canvas, br.x, br.y, br.w, br.h, [rad; 4], bg, transparent, 0.0, opacity);
        draw_state_layer_hover(canvas, island, *id, br, rad, fg, opacity);
        draw_icon(canvas, *icon, br.x + br.w * 0.5, br.y + br.h * 0.5, 20.0, fg, opacity, *active);
    }

    // -------------------------------------------------------------------------
    // Left Bottom: Audio & Brightness Sliders (`FilledSlider.qml`)
    // -------------------------------------------------------------------------
    let sliders_y = content.y + toggles_h + gap;
    let sliders_h = content.h - toggles_h - gap;
    let sliders_rect = Rect {
        x: content.x,
        y: sliders_y,
        w: left_w,
        h: sliders_h,
    };
    draw_sdf_rect(
        canvas,
        sliders_rect.x,
        sliders_rect.y,
        sliders_rect.w,
        sliders_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );

    let bar_h = 46.0;
    let bar_w = sliders_rect.w - padding::LARGE * 2.0;
    let bar_x = sliders_rect.x + padding::LARGE;
    let total_bars_h = bar_h * 2.0 + spacing::MEDIUM;
    let bar1_y = sliders_rect.y + (sliders_rect.h - total_bars_h) * 0.5;
    let bar2_y = bar1_y + bar_h + spacing::MEDIUM;

    // Volume FilledSlider
    let vol_rect = Rect {
        x: bar_x,
        y: bar1_y,
        w: bar_w,
        h: bar_h,
    };
    register_hit(island, InteractiveId::SliderVolume, vol_rect, bar_h * 0.5);
    draw_filled_slider(
        canvas,
        vol_rect,
        if sys.utils.volume_muted { 0.0 } else { sys.utils.volume_pct },
        Icon::VolumeUp,
        &format!(
            "{}%",
            if sys.utils.volume_muted {
                0
            } else {
                (sys.utils.volume_pct * 100.0).round() as u32
            }
        ),
        palette,
        fonts,
        opacity,
    );

    // Brightness FilledSlider
    let bri_rect = Rect {
        x: bar_x,
        y: bar2_y,
        w: bar_w,
        h: bar_h,
    };
    register_hit(island, InteractiveId::SliderBrightness, bri_rect, bar_h * 0.5);
    draw_filled_slider(
        canvas,
        bri_rect,
        sys.utils.brightness_pct,
        Icon::Brightness,
        &format!("{}%", (sys.utils.brightness_pct * 100.0).round() as u32),
        palette,
        fonts,
        opacity,
    );

    // -------------------------------------------------------------------------
    // Right Top: Keep Awake (`IdleInhibit.qml`)
    // -------------------------------------------------------------------------
    let idle_h = if sys.utils.idle_inhibit { 126.0 } else { 90.0 };
    let idle_rect = Rect {
        x: right_x,
        y: content.y,
        w: right_w,
        h: idle_h,
    };
    register_hit(island, InteractiveId::ToggleIdleInhibit, idle_rect, rounding::LARGE);
    draw_sdf_rect(
        canvas,
        idle_rect.x,
        idle_rect.y,
        idle_rect.w,
        idle_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::ToggleIdleInhibit, idle_rect, rounding::LARGE, palette.on_surface, opacity);

    let icon_badge = 42.0;
    let badge_x = idle_rect.x + padding::LARGE;
    let badge_y = idle_rect.y + padding::LARGE;
    draw_sdf_rect(
        canvas,
        badge_x,
        badge_y,
        icon_badge,
        icon_badge,
        [icon_badge * 0.5; 4],
        if sys.utils.idle_inhibit {
            palette.secondary
        } else {
            palette.secondary_container
        },
        transparent,
        0.0,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::Coffee,
        badge_x + icon_badge * 0.5,
        badge_y + icon_badge * 0.5,
        20.0,
        if sys.utils.idle_inhibit {
            palette.surface
        } else {
            palette.on_primary_container
        },
        opacity,
        false,
    );

    let sw_w = 50.0;
    let sw_h = 28.0;
    let sw_x = idle_rect.x + idle_rect.w - padding::LARGE - sw_w;
    let sw_y = badge_y + (icon_badge - sw_h) * 0.5;
    let text_x = badge_x + icon_badge + spacing::MEDIUM;
    let text_w = (sw_x - text_x - spacing::SMALL).max(60.0);

    fonts.draw_text(
        canvas,
        "Keep awake",
        text_x,
        badge_y + 2.0,
        text_w,
        20.0,
        font_size::NORMAL,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );
    fonts.draw_text(
        canvas,
        if sys.utils.idle_inhibit {
            "Preventing sleep mode"
        } else {
            "Normal power management"
        },
        text_x,
        badge_y + 22.0,
        text_w,
        18.0,
        font_size::SMALLER,
        false,
        palette.on_surface_variant,
        opacity,
        0.0,
    );

    // StyledSwitch (`IdleInhibit.qml`)
    draw_sdf_rect(
        canvas,
        sw_x,
        sw_y,
        sw_w,
        sw_h,
        [sw_h * 0.5; 4],
        if sys.utils.idle_inhibit {
            palette.primary
        } else {
            palette.surface_container_highest
        },
        palette.outline,
        if sys.utils.idle_inhibit { 0.0 } else { 1.5 },
        opacity,
    );
    let thumb_r = if sys.utils.idle_inhibit { 10.0 } else { 8.0 };
    let thumb_cx = if sys.utils.idle_inhibit {
        sw_x + sw_w - 14.0
    } else {
        sw_x + 14.0
    };
    draw_sdf_rect(
        canvas,
        thumb_cx - thumb_r,
        sw_y + sw_h * 0.5 - thumb_r,
        thumb_r * 2.0,
        thumb_r * 2.0,
        [thumb_r; 4],
        if sys.utils.idle_inhibit {
            palette.on_primary
        } else {
            palette.outline
        },
        transparent,
        0.0,
        opacity,
    );

    if let Some(since) = &sys.utils.idle_since {
        let chip_txt = format!("Active since {since}");
        let chip_w = fonts.measure_width(&chip_txt, font_size::SMALL, true) + padding::MEDIUM * 2.0;
        let chip_h = 24.0;
        let chip_y = idle_rect.y + idle_rect.h - padding::LARGE - chip_h;
        draw_sdf_rect(
            canvas,
            badge_x,
            chip_y,
            chip_w,
            chip_h,
            [chip_h * 0.5; 4],
            palette.primary,
            transparent,
            0.0,
            opacity,
        );
        fonts.draw_text(
            canvas,
            &chip_txt,
            badge_x,
            chip_y,
            chip_w,
            chip_h,
            font_size::SMALL,
            true,
            palette.on_primary,
            opacity,
            0.5,
        );
    }

    // -------------------------------------------------------------------------
    // Right Bottom: Screen Recorder (`Record.qml`)
    // -------------------------------------------------------------------------
    let rec_y = content.y + idle_h + gap;
    let rec_h = content.h - idle_h - gap;
    let rec_rect = Rect {
        x: right_x,
        y: rec_y,
        w: right_w,
        h: rec_h,
    };
    draw_sdf_rect(
        canvas,
        rec_rect.x,
        rec_rect.y,
        rec_rect.w,
        rec_rect.h,
        [rounding::LARGE; 4],
        card_bg,
        transparent,
        0.0,
        opacity,
    );

    let r_badge_x = rec_rect.x + padding::LARGE;
    let r_badge_y = rec_rect.y + padding::LARGE;
    draw_sdf_rect(
        canvas,
        r_badge_x,
        r_badge_y,
        icon_badge,
        icon_badge,
        [icon_badge * 0.5; 4],
        if sys.utils.recording {
            palette.secondary
        } else {
            palette.secondary_container
        },
        transparent,
        0.0,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::ScreenRecord,
        r_badge_x + icon_badge * 0.5,
        r_badge_y + icon_badge * 0.5,
        20.0,
        if sys.utils.recording {
            palette.surface
        } else {
            palette.on_primary_container
        },
        opacity,
        false,
    );

    let start_btn_w = 88.0;
    let start_btn_h = 36.0;
    let start_rect = Rect {
        x: rec_rect.x + rec_rect.w - padding::LARGE - start_btn_w,
        y: r_badge_y + (icon_badge - start_btn_h) * 0.5,
        w: start_btn_w,
        h: start_btn_h,
    };
    register_hit(island, InteractiveId::ToggleRecord, start_rect, start_btn_h * 0.5);

    let r_text_x = r_badge_x + icon_badge + spacing::MEDIUM;
    let r_text_w = (start_rect.x - r_text_x - spacing::SMALL).max(60.0);
    fonts.draw_text(
        canvas,
        "Screen recorder",
        r_text_x,
        r_badge_y + 2.0,
        r_text_w,
        20.0,
        font_size::NORMAL,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );
    let rec_sub = if let Some(started) = sys.utils.record_started {
        let secs = started.elapsed().as_secs();
        format!("Recording {:02}:{:02}", secs / 60, secs % 60)
    } else {
        sys.utils.record_status.clone()
    };
    let rec_sub_col = if sys.utils.recorder_backend == crate::system::RecorderBackend::None {
        palette.error
    } else {
        palette.on_surface_variant
    };
    fonts.draw_text(
        canvas,
        &rec_sub,
        r_text_x,
        r_badge_y + 22.0,
        r_text_w,
        18.0,
        font_size::SMALLER,
        false,
        rec_sub_col,
        opacity,
        0.0,
    );

    draw_sdf_rect(
        canvas,
        start_rect.x,
        start_rect.y,
        start_rect.w,
        start_rect.h,
        [start_btn_h * 0.5; 4],
        if sys.utils.recording {
            palette.error
        } else {
            palette.primary
        },
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::ToggleRecord, start_rect, start_btn_h * 0.5, palette.on_primary, opacity);
    fonts.draw_text(
        canvas,
        if sys.utils.recording { "Stop" } else { "Start" },
        start_rect.x,
        start_rect.y,
        start_rect.w,
        start_rect.h,
        font_size::NORMAL,
        true,
        if sys.utils.recording {
            palette.surface
        } else {
            palette.on_primary
        },
        opacity,
        0.5,
    );

    // Bottom mode chips: Region | Audio (or live REC badge while recording)
    let chips_y = rec_rect.y + rec_rect.h - padding::LARGE - 28.0;
    if sys.utils.recording {
        draw_sdf_rect(
            canvas,
            r_badge_x,
            chips_y,
            56.0,
            26.0,
            [13.0; 4],
            palette.error,
            transparent,
            0.0,
            opacity,
        );
        fonts.draw_text(
            canvas,
            "REC",
            r_badge_x,
            chips_y,
            56.0,
            26.0,
            font_size::SMALL,
            true,
            palette.surface,
            opacity,
            0.5,
        );
    } else {
        let reg_rect = Rect {
            x: r_badge_x,
            y: chips_y,
            w: 84.0,
            h: 28.0,
        };
        let aud_rect = Rect {
            x: r_badge_x + 84.0 + spacing::SMALL,
            y: chips_y,
            w: 84.0,
            h: 28.0,
        };
        register_hit(island, InteractiveId::ToggleRecordRegion, reg_rect, 14.0);
        register_hit(island, InteractiveId::ToggleRecordAudio, aud_rect, 14.0);

        for (id, rect, label, active) in [
            (InteractiveId::ToggleRecordRegion, reg_rect, "Region", sys.utils.record_region),
            (InteractiveId::ToggleRecordAudio, aud_rect, "Audio", sys.utils.record_audio),
        ] {
            draw_sdf_rect(
                canvas,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                [14.0; 4],
                if active {
                    palette.secondary_container
                } else {
                    palette.surface_container_highest
                },
                transparent,
                0.0,
                opacity,
            );
            draw_state_layer_hover(canvas, island, id, rect, 14.0, palette.on_surface, opacity);
            fonts.draw_text(
                canvas,
                label,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                font_size::SMALLER,
                active,
                if active {
                    palette.on_primary_container
                } else {
                    palette.on_surface_variant
                },
                opacity,
                0.5,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_filled_slider(
    canvas: &mut Canvas<'_>,
    r: Rect,
    value: f32,
    icon: Icon,
    pct_label: &str,
    palette: &Palette,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let rad = r.h * 0.5;
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rad; 4],
        palette.surface_container_highest,
        transparent,
        0.0,
        opacity,
    );

    let fill_w = (r.w * value.clamp(0.0, 1.0)).max(r.h);
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        fill_w.min(r.w),
        r.h,
        [rad; 4],
        palette.primary,
        transparent,
        0.0,
        opacity,
    );

    draw_icon(
        canvas,
        icon,
        r.x + r.h * 0.5,
        r.y + r.h * 0.5,
        18.0,
        palette.on_primary,
        opacity,
        false,
    );

    let label_col = if value > 0.82 {
        palette.on_primary
    } else {
        palette.on_surface
    };
    fonts.draw_text(
        canvas,
        pct_label,
        r.x,
        r.y,
        r.w - 16.0,
        r.h,
        font_size::SMALLER,
        true,
        label_col,
        opacity,
        1.0,
    );
}

// =============================================================================
// Phase 4: Exact Port of `Media.qml` (BackgroundShapes + CoverVisualiser + Details + LyricList)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_media_tab(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    cava: &mut CavaEngine,
    lyrics: &LyricsProvider,
    opacity: f32,
    elapsed_sec: f32,
) {
    let content = island.content_rect(logical_w, cfg);
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    // 1. Subtle drifting `BackgroundShapes.qml` behind the Media tab (off by default; togglable in Settings)
    let drift_t = if sys.dash.media_playing && cfg.appearance.bg_shapes && !cfg.appearance.low_profile { elapsed_sec } else { 0.0 };
    if cfg.appearance.bg_shapes && !cfg.appearance.low_profile {
    let bg_shapes = [
        (0.08, 0.22, 74.0, M3ShapeKind::Cookie7Sided, palette.primary_container, 0.16, 4.5, 2.2),
        (0.30, 0.80, 92.0, M3ShapeKind::Sunny, palette.secondary_container, 0.13, -3.2, -2.0),
        (0.56, 0.18, 66.0, M3ShapeKind::Gem, palette.primary_container, 0.12, 2.8, 3.1),
        (0.84, 0.72, 108.0, M3ShapeKind::ClamShell, palette.secondary_container, 0.12, -4.0, 1.8),
        (0.45, 0.50, 56.0, M3ShapeKind::SoftBurst, palette.outline_variant, 0.10, 3.6, -2.6),
    ];
    for &(fx, fy, sz, kind, col, alpha, vx, vy) in &bg_shapes {
        let sx = content.x + ((fx * content.w + vx * drift_t).rem_euclid(content.w));
        let sy = content.y + ((fy * content.h + vy * drift_t).rem_euclid(content.h));
        draw_m3_shape(canvas, kind, sx, sy, sz, col, opacity * alpha);
    }
    }

    // 2. Left Section: `CoverVisualiser.qml` (48 radial Cava bars + Cookie9Sided CoverArt)
    let vis_w = 278.0_f32;
    let vis_cx = content.x + vis_w * 0.5;
    let vis_cy = content.y + content.h * 0.5;
    let cover_size = 182.0_f32.min(content.h - 56.0);
    let cover_r = cover_size * 0.5;
    let max_mag = ((vis_w - cover_size) * 0.5 - 12.0).max(24.0);

    if !cfg.appearance.low_profile {
    let bars = cava.sample_bars();
    let bar_stroke = 4.2_f32;
    let bar_gap = 6.0_f32;

    for (i, &mag) in bars.iter().enumerate() {
        let angle =
            (i as f32) * std::f32::consts::TAU / (CAVA_BARS as f32) - std::f32::consts::FRAC_PI_2;
        let base_dist = M3ShapeKind::Cookie9Sided.radius_at_angle(angle, cover_r) + bar_gap;
        let v = mag.clamp(0.03, 1.0);
        let end_dist = base_dist + v * max_mag;
        let (sin_a, cos_a) = angle.sin_cos();

        let x0 = vis_cx + base_dist * cos_a;
        let y0 = vis_cy + base_dist * sin_a;
        let x1 = vis_cx + end_dist * cos_a;
        let y1 = vis_cy + end_dist * sin_a;

        let bar_col = palette
            .primary
            .lerp(palette.tertiary, (v * 0.45).clamp(0.0, 0.45));
        canvas.draw_line(
            x0,
            y0,
            x1,
            y1,
            bar_stroke,
            bar_col,
            opacity * (0.55 + 0.45 * v),
        );
    }
    }

    let phys_sz = (cover_size * canvas.scale as f32).round().max(16.0) as u32;
    if let Some(sprite) = assets.baked_cover(phys_sz, BakedMaskKind::Shape(M3ShapeKind::Cookie9Sided)) {
        canvas.blit_baked_sprite(&sprite, vis_cx, vis_cy, opacity);
    } else {
        draw_m3_shape(
            canvas,
            M3ShapeKind::Cookie9Sided,
            vis_cx,
            vis_cy,
            cover_size,
            palette.primary_container,
            opacity,
        );
        draw_icon(
            canvas,
            Icon::QueueMusic,
            vis_cx,
            vis_cy,
            56.0,
            palette.on_primary_container,
            opacity,
            true,
        );
    }

    // 3. Center Section: `Details.qml` (Title, Artist, Album, Wavy Seekbar, Transport Controls)
    let gap = spacing::LARGE;
    let details_x = content.x + vis_w + gap;
    let details_w = 264.0_f32;

    // Clickable MPRIS Source Selector pill (`Source: Spotify` / `Auto`)
    let src_label = format!("Source: {}", sys.dash.mpris_badge_label(&cfg.media.preferred_player));
    let src_w = (fonts.measure_width(&src_label, 11.0, true) + 34.0).clamp(108.0, details_w);
    let src_r = Rect {
        x: details_x,
        y: content.y + 8.0,
        w: src_w,
        h: 24.0,
    };
    register_hit(island, InteractiveId::CycleMprisSource, src_r, 12.0);
    draw_sdf_rect(
        canvas,
        src_r.x,
        src_r.y,
        src_r.w,
        src_r.h,
        [12.0; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::CycleMprisSource, src_r, 12.0, palette.primary, opacity);
    draw_icon(canvas, Icon::MusicNote, src_r.x + 13.0, src_r.y + 12.0, 12.0, palette.primary, opacity, true);
    fonts.draw_text(
        canvas,
        &src_label,
        src_r.x + 24.0,
        src_r.y,
        src_r.w - 30.0,
        src_r.h,
        11.0,
        true,
        palette.on_surface_variant,
        opacity,
        0.0,
    );

    let mut y = content.y + 42.0;

    fonts.draw_text(
        canvas,
        &sys.dash.media_title,
        details_x,
        y,
        details_w,
        28.0,
        20.0,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );
    y += 30.0;

    fonts.draw_text(
        canvas,
        &sys.dash.media_artist,
        details_x,
        y,
        details_w,
        22.0,
        font_size::LARGER,
        false,
        palette.on_surface_variant,
        opacity,
        0.0,
    );
    y += 24.0;

    let album_label = if sys.dash.media_album.is_empty() {
        "Local / MPRIS Player"
    } else {
        &sys.dash.media_album
    };
    fonts.draw_text(
        canvas,
        album_label,
        details_x,
        y,
        details_w,
        20.0,
        font_size::NORMAL,
        false,
        palette.secondary,
        opacity,
        0.0,
    );

    let seek_y = content.y + content.h * 0.56;
    let time_w = 38.0;
    let slider_x = details_x + time_w + 6.0;
    let slider_w = (details_w - (time_w + 6.0) * 2.0).max(80.0);
    let pos_sec = sys.dash.live_media_pos_sec();
    let pos_ms = (pos_sec * 1000.0).round() as i64;
    let len_sec = sys.dash.media_len_sec;
    let progress = sys.dash.live_media_progress();

    fonts.draw_text(
        canvas,
        &format_mmss(pos_sec),
        details_x,
        seek_y - 10.0,
        time_w,
        20.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.5,
    );
    fonts.draw_text(
        canvas,
        &format_mmss(len_sec),
        slider_x + slider_w + 6.0,
        seek_y - 10.0,
        time_w,
        20.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.5,
    );

    let seek_hit = Rect {
        x: slider_x,
        y: seek_y - 14.0,
        w: slider_w,
        h: 28.0,
    };
    register_hit(island, InteractiveId::SliderMediaSeek, seek_hit, 14.0);

    let knob_x = slider_x + slider_w * progress;
    draw_sdf_rect(
        canvas,
        knob_x + 4.0,
        seek_y - 2.0,
        (slider_x + slider_w - knob_x - 4.0).max(0.0),
        4.0,
        [2.0; 4],
        palette.surface_container_highest,
        transparent,
        0.0,
        opacity,
    );

    let wave_amp = if sys.dash.media_playing && !cfg.appearance.low_profile { 3.2 } else { 0.0 };
    let wave_phase = if sys.dash.media_playing {
        elapsed_sec * 4.5
    } else {
        0.0
    };
    canvas.draw_wavy_line(
        slider_x,
        seek_y,
        (knob_x - slider_x).max(0.0),
        3.6,
        wave_amp,
        22.0,
        wave_phase,
        palette.primary,
        opacity,
    );

    draw_sdf_rect(
        canvas,
        knob_x - 2.5,
        seek_y - 10.0,
        5.0,
        20.0,
        [2.5; 4],
        palette.primary,
        transparent,
        0.0,
        opacity,
    );

    let ctrl_y = content.y + content.h - 76.0;
    let play_w = 88.0;
    let play_h = 48.0;
    let side_s = 44.0;
    let ctrl_cx = details_x + details_w * 0.5;

    let play_r = Rect {
        x: ctrl_cx - play_w * 0.5,
        y: ctrl_y,
        w: play_w,
        h: play_h,
    };
    let prev_r = Rect {
        x: play_r.x - spacing::MEDIUM - side_s,
        y: ctrl_y + (play_h - side_s) * 0.5,
        w: side_s,
        h: side_s,
    };
    let next_r = Rect {
        x: play_r.x + play_w + spacing::MEDIUM,
        y: ctrl_y + (play_h - side_s) * 0.5,
        w: side_s,
        h: side_s,
    };

    register_hit(island, InteractiveId::MediaPrev, prev_r, side_s * 0.5);
    register_hit(island, InteractiveId::MediaPlayPause, play_r, play_h * 0.5);
    register_hit(island, InteractiveId::MediaNext, next_r, side_s * 0.5);

    draw_sdf_rect(
        canvas,
        prev_r.x,
        prev_r.y,
        prev_r.w,
        prev_r.h,
        [side_s * 0.5; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(
        canvas,
        island,
        InteractiveId::MediaPrev,
        prev_r,
        side_s * 0.5,
        palette.on_surface,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::SkipPrev,
        prev_r.x + side_s * 0.5,
        prev_r.y + side_s * 0.5,
        18.0,
        palette.on_surface,
        opacity,
        true,
    );

    draw_sdf_rect(
        canvas,
        play_r.x,
        play_r.y,
        play_r.w,
        play_r.h,
        [play_h * 0.5; 4],
        palette.primary,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(
        canvas,
        island,
        InteractiveId::MediaPlayPause,
        play_r,
        play_h * 0.5,
        palette.on_primary,
        opacity,
    );
    draw_icon(
        canvas,
        if sys.dash.media_playing {
            Icon::Pause
        } else {
            Icon::Play
        },
        play_r.x + play_w * 0.5,
        play_r.y + play_h * 0.5,
        22.0,
        palette.on_primary,
        opacity,
        true,
    );

    draw_sdf_rect(
        canvas,
        next_r.x,
        next_r.y,
        next_r.w,
        next_r.h,
        [side_s * 0.5; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(
        canvas,
        island,
        InteractiveId::MediaNext,
        next_r,
        side_s * 0.5,
        palette.on_surface,
        opacity,
    );
    draw_icon(
        canvas,
        Icon::SkipNext,
        next_r.x + side_s * 0.5,
        next_r.y + side_s * 0.5,
        18.0,
        palette.on_surface,
        opacity,
        true,
    );

    // 4. Right Section: Multi-Line Word-Wrapped Character-Synced Glowing Lyrics Stage!
    let lyrics_x = details_x + details_w + gap;
    let lyrics_w = (content.x + content.w - lyrics_x).max(260.0);
    let lyrics_rect = Rect {
        x: lyrics_x,
        y: content.y + 2.0,
        w: lyrics_w,
        h: content.h - 4.0,
    };

    draw_glowing_lyrics_stage(
        canvas,
        island,
        lyrics_rect,
        palette,
        fonts,
        lyrics,
        pos_ms,
        progress,
        opacity,
        elapsed_sec,
        cfg.appearance.low_profile,
    );
}

fn wrap_lyric_line(
    line: &LyricLine,
    fonts: &mut FontEngine,
    max_w: f32,
    size_px: f32,
    bold: bool,
) -> Vec<CachedWrappedRow> {
    let mut words: Vec<Vec<CachedWrappedRun>> = Vec::new();
    let mut cur_word: Vec<CachedWrappedRun> = Vec::new();

    if !line.syllables.is_empty() {
        for (idx, syl) in line.syllables.iter().enumerate() {
            let mut piece = String::new();
            for ch in syl.text.chars() {
                piece.push(ch);
                if ch.is_whitespace() {
                    cur_word.push(CachedWrappedRun {
                        syl_idx: Some(idx),
                        is_background: syl.is_background,
                        text: std::mem::take(&mut piece),
                    });
                    words.push(std::mem::take(&mut cur_word));
                }
            }
            if !piece.is_empty() {
                cur_word.push(CachedWrappedRun {
                    syl_idx: Some(idx),
                    is_background: syl.is_background,
                    text: piece,
                });
            }
        }
        if !cur_word.is_empty() {
            words.push(cur_word);
        }
    } else {
        for token in line.text.split_inclusive(char::is_whitespace) {
            words.push(vec![CachedWrappedRun {
                syl_idx: None,
                is_background: false,
                text: token.to_string(),
            }]);
        }
    }

    if words.is_empty() {
        return vec![CachedWrappedRow {
            runs: vec![CachedWrappedRun {
                syl_idx: None,
                is_background: false,
                text: line.text.clone(),
            }],
        }];
    }

    let mut rows: Vec<CachedWrappedRow> = Vec::new();
    let mut cur_row: Vec<CachedWrappedRun> = Vec::new();
    let mut cur_w = 0.0_f32;

    for word_runs in words {
        let mut word_w = 0.0_f32;
        for run in &word_runs {
            let sz = if run.is_background { size_px * 0.82 } else { size_px };
            word_w += fonts.measure_width(&run.text, sz, bold);
        }

        if cur_w > 0.0 && cur_w + word_w > max_w {
            rows.push(CachedWrappedRow {
                runs: std::mem::take(&mut cur_row),
            });
            cur_w = 0.0;
        }

        cur_w += word_w;
        cur_row.extend(word_runs);
    }

    if !cur_row.is_empty() {
        rows.push(CachedWrappedRow { runs: cur_row });
    }

    rows
}

/// Computes light- vs dark-theme-aware glowing lyric colors so completed words
/// stay vivid and legible on BOTH light and dark Noctalia palettes!
#[inline]
fn lyric_glow_colors(palette: &Palette) -> (Rgba, Rgba, f32) {
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
    if palette.surface.luminance() > 0.45 {
        // Light theme: deep high-contrast primary/on_surface, subtle colored halo
        (
            palette.on_surface.lerp(palette.primary, 0.35),
            palette.primary,
            0.22,
        )
    } else {
        // Dark theme: luminous white-tinted core + vibrant primary bloom
        (
            palette.on_surface.lerp(white, 0.52),
            palette.primary.lerp(white, 0.22),
            1.0,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_glowing_lyrics_stage(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    lyrics: &LyricsProvider,
    pos_ms: i64,
    progress: f32,
    opacity: f32,
    elapsed_sec: f32,
    low_profile: bool,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::EXTRA_LARGE; 4],
        palette.surface_container.with_alpha(palette.surface_container.a * 0.84),
        palette.outline_variant.with_alpha(0.25),
        1.0,
        opacity,
    );

    let snap = lyrics.snapshot();
    match snap.status {
        LyricsStatus::Ready if !snap.lines.is_empty() => {
            let lines = &snap.lines;
            let active_idx = if snap.synced {
                let mut best: Option<usize> = None;
                for (i, line) in lines.iter().enumerate() {
                    if line.time_ms <= pos_ms + 80 {
                        best = Some(i);
                    } else {
                        break;
                    }
                }
                best.unwrap_or(0)
            } else {
                ((progress * (lines.len().saturating_sub(1)) as f32).round() as usize)
                    .min(lines.len() - 1)
            };

            let pad_x = 22.0_f32;
            let inner_x = r.x + pad_x;
            let inner_w = (r.w - pad_x * 2.0).max(120.0);
            let inner_w_px = inner_w.round() as i32;

            let active_font_sz = 19.0_f32;
            let inactive_font_sz = 15.0_f32;
            let active_row_h = 26.0_f32;
            let inactive_row_h = 21.5_f32;
            let line_gap = 15.0_f32;

            // Rebuild wrapped row layout ONLY when song, active line, or width changes (0 allocs per frame!)
            let cache_hit = island
                .lyrics_wrap_cache
                .as_ref()
                .map(|c| c.version == snap.version && c.active_idx == active_idx && c.inner_w_px == inner_w_px)
                .unwrap_or(false);

            if !cache_hit {
                let win_start = active_idx.saturating_sub(6);
                let win_end = (active_idx + 9).min(lines.len());
                let mut layouts = Vec::with_capacity(win_end - win_start);
                let mut cursor_y = 0.0_f32;
                let mut active_center_y = 0.0_f32;

                for i in win_start..win_end {
                    let is_curr = i == active_idx;
                    let sz = if is_curr { active_font_sz } else { inactive_font_sz };
                    let rh = if is_curr { active_row_h } else { inactive_row_h };
                    let rows = wrap_lyric_line(&lines[i], fonts, inner_w, sz, is_curr);
                    let block_h = (rows.len().max(1) as f32) * rh;
                    if is_curr {
                        active_center_y = cursor_y + block_h * 0.5;
                    }
                    layouts.push((i, rows, cursor_y, block_h));
                    cursor_y += block_h + line_gap;
                }

                island.lyrics_wrap_cache = Some(LyricsWrapCache {
                    version: snap.version,
                    active_idx,
                    inner_w_px,
                    layouts,
                    active_center_y,
                });
            }

            let active_center_y = island
                .lyrics_wrap_cache
                .as_ref()
                .map(|c| c.active_center_y)
                .unwrap_or(0.0);

            let anchor_y = r.y + r.h * 0.42;
            let target_scroll = active_center_y - (anchor_y - r.y);
            if !island.lyrics_scroll_initialized || low_profile {
                island.lyrics_scroll_y = target_scroll;
                island.lyrics_scroll_initialized = true;
            } else {
                let diff = target_scroll - island.lyrics_scroll_y;
                if diff.abs() > 260.0 {
                    island.lyrics_scroll_y = target_scroll;
                } else {
                    island.lyrics_scroll_y += diff * 0.16;
                }
            }

            let clip_top = r.y + 6.0;
            let clip_bot = r.y + r.h - 24.0;
            let fade_band = 44.0_f32;
            let (lit_core, glow_tint, raw_glow_mult) = lyric_glow_colors(palette);
            let glow_mult = if low_profile { 0.0 } else { raw_glow_mult };
            let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
            let scroll_y = island.lyrics_scroll_y;

            // Temporarily take cache out so we can borrow `island` mutably for `register_hit`
            if let Some(cache) = island.lyrics_wrap_cache.take() {
                for (line_idx, rows, block_y, block_h) in &cache.layouts {
                    let screen_y = r.y + block_y - scroll_y;
                    if screen_y + block_h < clip_top - 10.0 || screen_y > clip_bot + 10.0 {
                        continue;
                    }

                    let line = &lines[*line_idx];
                    let is_curr = *line_idx == active_idx;
                    let is_past = *line_idx < active_idx;
                    let sz = if is_curr { active_font_sz } else { inactive_font_sz };
                    let rh = if is_curr { active_row_h } else { inactive_row_h };

                    if snap.synced && screen_y >= clip_top && screen_y + block_h <= clip_bot {
                        let hit_r = Rect {
                            x: r.x + 12.0,
                            y: screen_y - 3.0,
                            w: r.w - 24.0,
                            h: block_h + 6.0,
                        };
                        let hit_id = InteractiveId::LyricSeekMs(line.time_ms);
                        register_hit(island, hit_id, hit_r, 12.0);
                        draw_state_layer_hover(
                            canvas,
                            island,
                            hit_id,
                            hit_r,
                            12.0,
                            palette.primary,
                            opacity * 0.7,
                        );
                    }

                    let dist = (*line_idx as isize - active_idx as isize).unsigned_abs();

                    for (row_i, row) in rows.iter().enumerate() {
                        let row_top = screen_y + row_i as f32 * rh;
                        let base_y = row_top + rh * 0.5 + sz * 0.34;
                        let mut pen_x = inner_x;

                        if is_curr && line.is_syllable_synced() && !low_profile {
                            for run in &row.runs {
                                let run_sz = if run.is_background { sz * 0.82 } else { sz };
                                let prog = run
                                    .syl_idx
                                    .map(|si| line.syllable_progress(si, pos_ms))
                                    .unwrap_or(1.0);
                                let (completed, active_ch, upcoming, frac) =
                                    split_syllable_chars(&run.text, prog);

                                let bg_dim = if run.is_background { 0.76 } else { 1.0 };
                                let base_lit_col = if run.is_background {
                                    palette.tertiary.lerp(white, 0.25)
                                } else {
                                    lit_core
                                };
                                let base_glow_col = if run.is_background {
                                    palette.tertiary
                                } else {
                                    glow_tint
                                };
                                let upcoming_col = palette.on_surface_variant;

                                for ch in completed.chars() {
                                    pen_x += fonts.draw_glowing_char(
                                        canvas,
                                        ch,
                                        pen_x,
                                        base_y - 1.6,
                                        run_sz,
                                        true,
                                        base_lit_col,
                                        opacity * bg_dim,
                                        base_glow_col,
                                        0.32 * glow_mult * opacity * bg_dim,
                                        clip_top,
                                        clip_bot,
                                        fade_band,
                                    );
                                }

                                if let Some(ch) = active_ch {
                                    let smooth_f = frac * frac * (3.0 - 2.0 * frac);
                                    let active_col = if smooth_f < 0.5 {
                                        upcoming_col.lerp(palette.primary, smooth_f * 2.0)
                                    } else {
                                        palette.primary.lerp(base_lit_col, (smooth_f - 0.5) * 2.0)
                                    };
                                    let alpha = (0.42 + 0.58 * smooth_f) * opacity * bg_dim;
                                    let peak_glow = (0.35
                                        + 0.60 * (smooth_f * std::f32::consts::PI).sin().max(smooth_f * 0.7))
                                        * glow_mult
                                        * opacity
                                        * bg_dim;
                                    let lift = -2.4 * smooth_f;

                                    pen_x += fonts.draw_glowing_char(
                                        canvas,
                                        ch,
                                        pen_x,
                                        base_y + lift,
                                        run_sz,
                                        true,
                                        active_col,
                                        alpha,
                                        base_glow_col,
                                        peak_glow,
                                        clip_top,
                                        clip_bot,
                                        fade_band,
                                    );
                                }

                                for ch in upcoming.chars() {
                                    pen_x += fonts.draw_glowing_char(
                                        canvas,
                                        ch,
                                        pen_x,
                                        base_y,
                                        run_sz,
                                        true,
                                        upcoming_col,
                                        opacity * 0.38 * bg_dim,
                                        transparent,
                                        0.0,
                                        clip_top,
                                        clip_bot,
                                        fade_band,
                                    );
                                }
                            }
                        } else if is_curr {
                            for run in &row.runs {
                                for ch in run.text.chars() {
                                    pen_x += fonts.draw_glowing_char(
                                        canvas,
                                        ch,
                                        pen_x,
                                        base_y - 1.5,
                                        sz,
                                        true,
                                        lit_core,
                                        opacity,
                                        glow_tint,
                                        0.44 * glow_mult * opacity,
                                        clip_top,
                                        clip_bot,
                                        fade_band,
                                    );
                                }
                            }
                        } else {
                            let base_alpha = if is_past {
                                match dist {
                                    1 => 0.34,
                                    2 => 0.22,
                                    _ => 0.14,
                                }
                            } else {
                                match dist {
                                    1 => 0.54,
                                    2 => 0.36,
                                    _ => 0.22,
                                }
                            };
                            for run in &row.runs {
                                for ch in run.text.chars() {
                                    pen_x += fonts.draw_glowing_char(
                                        canvas,
                                        ch,
                                        pen_x,
                                        base_y,
                                        sz,
                                        false,
                                        palette.on_surface_variant,
                                        opacity * base_alpha,
                                        transparent,
                                        0.0,
                                        clip_top,
                                        clip_bot,
                                        fade_band,
                                    );
                                }
                            }
                        }
                    }
                }
                island.lyrics_wrap_cache = Some(cache);
            }

            if snap.synced && pos_ms + 3500 < lines[0].time_ms {
                let dot_y = r.y + 22.0;
                for k in 0..3 {
                    let pulse = 0.35
                        + 0.65 * ((elapsed_sec * 3.2 - k as f32 * 0.7).sin() * 0.5 + 0.5);
                    canvas.draw_circle(
                        inner_x + 6.0 + k as f32 * 13.0,
                        dot_y,
                        3.2,
                        palette.primary,
                        opacity * pulse,
                    );
                }
            }

            let mode_tag = if snap.syllable_synced {
                format!("{} · Char Sync", snap.provider)
            } else if snap.synced {
                format!("{} · Line Sync", snap.provider)
            } else {
                snap.provider.clone()
            };
            fonts.draw_text(
                canvas,
                &mode_tag,
                r.x + 12.0,
                r.y + r.h - 22.0,
                r.w - 26.0,
                16.0,
                10.5,
                false,
                palette.outline,
                opacity * 0.72,
                1.0,
            );
        }
        LyricsStatus::Loading => {
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.44;
            for k in 0..3 {
                let pulse = 0.3 + 0.7 * ((elapsed_sec * 4.0 - k as f32 * 0.8).sin() * 0.5 + 0.5);
                canvas.draw_circle(
                    cx + (k as f32 - 1.0) * 16.0,
                    cy,
                    4.0,
                    palette.primary,
                    opacity * pulse,
                );
            }
            fonts.draw_text(
                canvas,
                "Syncing lyrics…",
                r.x + 16.0,
                cy + 16.0,
                r.w - 32.0,
                20.0,
                font_size::SMALLER,
                false,
                palette.on_surface_variant,
                opacity * 0.8,
                0.5,
            );
        }
        LyricsStatus::NotFound => {
            fonts.draw_text(
                canvas,
                "No synced lyrics found for this track",
                r.x + padding::LARGE,
                r.y,
                r.w - padding::LARGE * 2.0,
                r.h,
                font_size::NORMAL,
                false,
                palette.outline,
                opacity * 0.8,
                0.5,
            );
        }
        _ => {
            fonts.draw_text(
                canvas,
                "Play a track to see glowing synced lyrics",
                r.x + padding::LARGE,
                r.y,
                r.w - padding::LARGE * 2.0,
                r.h,
                font_size::NORMAL,
                false,
                palette.outline,
                opacity * 0.8,
                0.5,
            );
        }
    }
}

// =============================================================================
// Phase 5: Exact Port of `Performance.qml` (HeroCard, MemoryCard, StorageCard, NetworkCard, BatteryTank)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_performance_tab(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    island: &IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let content = island.content_rect(logical_w, cfg);
    draw_performance_in_rect(canvas, content, palette, cfg, fonts, sys, opacity);
}

#[allow(clippy::too_many_arguments)]
fn draw_circular_gauge(
    canvas: &mut Canvas<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    usage: f32,
    accent: Rgba,
    track: Rgba,
    opacity: f32,
) {
    canvas.draw_circle_ring(cx, cy, radius, thickness, track, opacity);
    if usage > 0.01 {
        canvas.draw_arc_ring(
            cx,
            cy,
            radius,
            thickness,
            -90.0,
            -90.0 + usage.clamp(0.0, 1.0) * 360.0,
            accent,
            opacity,
        );
    }
}

fn slice_history(hist: &std::collections::VecDeque<f32>, secs: u16) -> std::collections::VecDeque<f32> {
    let want = ((secs as f32 / 0.55).round() as usize).clamp(4, crate::system::NET_HISTORY_LEN);
    let len = hist.len();
    let skip = len.saturating_sub(want);
    hist.iter().skip(skip).copied().collect()
}

#[allow(clippy::too_many_arguments)]
fn draw_performance_in_rect(
    canvas: &mut Canvas<'_>,
    content: Rect,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let gap = spacing::MEDIUM;
    let layout = cfg.appearance.perf_layout;
    let secs = cfg.appearance.perf_graph_secs;

    let cpu_hist = slice_history(&sys.dash.cpu_hist, secs);
    let gpu_hist = slice_history(&sys.dash.gpu_hist, secs);
    let mem_hist = slice_history(&sys.dash.mem_hist, secs);
    let net_dn_hist = slice_history(&sys.dash.net_down_hist, secs);
    let net_up_hist = slice_history(&sys.dash.net_up_hist, secs);

    let batt_w = if sys.dash.battery_present {
        dashboard::PERF_BATT_WIDTH
    } else {
        0.0
    };
    let main_w = if sys.dash.battery_present {
        content.w - batt_w - gap
    } else {
        content.w
    };

    let top_h = 152.0;
    let bot_h = (content.h - top_h - gap).max(160.0);
    let bot_y = content.y + top_h + gap;

    // Top Row: CPU + GPU cards in Layered, Split, or Docked style
    let hero_w = (main_w - gap) * 0.5;
    let cpu_rect = Rect { x: content.x, y: content.y, w: hero_w, h: top_h };
    let gpu_rect = Rect { x: content.x + hero_w + gap, y: content.y, w: hero_w, h: top_h };

    draw_perf_hero_with_graph(
        canvas,
        cpu_rect,
        Icon::Cpu,
        "CPU",
        &sys.dash.cpu_name,
        sys.dash.cpu_pct,
        sys.dash.cpu_temp_c,
        &cpu_hist,
        layout,
        palette.primary,
        palette,
        fonts,
        opacity,
    );
    draw_perf_hero_with_graph(
        canvas,
        gpu_rect,
        Icon::Speed,
        "GPU",
        &sys.dash.gpu_name,
        sys.dash.gpu_pct,
        sys.dash.gpu_temp_c,
        &gpu_hist,
        layout,
        palette.secondary,
        palette,
        fonts,
        opacity,
    );

    // Bottom Row: Memory + Storage + Network
    let mem_w = (main_w * 0.30).clamp(168.0, 210.0);
    let stor_w = (main_w * 0.32).clamp(180.0, 236.0);
    let net_w = (main_w - mem_w - stor_w - gap * 2.0).max(160.0);

    let mem_rect = Rect { x: content.x, y: bot_y, w: mem_w, h: bot_h };
    let stor_rect = Rect { x: mem_rect.x + mem_rect.w + gap, y: bot_y, w: stor_w, h: bot_h };
    let net_rect = Rect { x: stor_rect.x + stor_rect.w + gap, y: bot_y, w: net_w, h: bot_h };

    draw_memory_card(canvas, mem_rect, palette, fonts, sys, opacity);
    let mem_plot = Rect {
        x: mem_rect.x + 10.0,
        y: mem_rect.y + mem_rect.h - 32.0,
        w: (mem_rect.w - 20.0).max(24.0),
        h: 26.0,
    };
    if mem_hist.len() >= 2 {
        draw_smooth_area_graph(
            canvas,
            mem_plot,
            &mem_hist,
            1.0,
            palette.tertiary,
            opacity * if layout == PerfLayout::Layered { 0.55 } else { 0.85 },
            layout != PerfLayout::Layered,
        );
    }

    draw_storage_card(canvas, stor_rect, palette, fonts, sys, opacity);

    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    draw_sdf_rect(
        canvas,
        net_rect.x,
        net_rect.y,
        net_rect.w,
        net_rect.h,
        [rounding::LARGE; 4],
        palette.surface_container,
        palette.outline_variant.with_alpha(0.24),
        1.0,
        opacity,
    );
    let npad = 12.0;
    draw_icon(canvas, Icon::Wifi, net_rect.x + npad + 8.0, net_rect.y + 18.0, 14.0, palette.primary, opacity, false);
    fonts.draw_text(canvas, "Network", net_rect.x + npad + 22.0, net_rect.y + 9.0, 74.0, 18.0, 11.5, true, palette.on_surface, opacity, 0.0);
    fonts.draw_text(
        canvas,
        &format!("{secs}s"),
        net_rect.x + net_rect.w - npad - 34.0,
        net_rect.y + 9.0,
        34.0,
        18.0,
        10.0,
        false,
        palette.on_surface_variant,
        opacity * 0.85,
        1.0,
    );
    let ngraph = Rect {
        x: net_rect.x + npad,
        y: net_rect.y + 32.0,
        w: (net_rect.w - npad * 2.0).max(40.0),
        h: (net_rect.h - 62.0).max(36.0),
    };
    draw_sdf_rect(canvas, ngraph.x, ngraph.y, ngraph.w, ngraph.h, [8.0; 4], palette.surface_container_low, transparent, 0.0, opacity);
    let max_bps = net_dn_hist
        .iter()
        .chain(net_up_hist.iter())
        .copied()
        .fold(1024.0_f32 * 64.0, f32::max);
    draw_smooth_area_graph(canvas, ngraph, &net_dn_hist, max_bps, palette.primary, opacity, false);
    draw_smooth_area_graph(canvas, ngraph, &net_up_hist, max_bps, palette.secondary, opacity * 0.85, false);

    let down_s = format!("↓ {}", format_throughput(sys.dash.net_down_bps));
    let up_s = format!("↑ {}", format_throughput(sys.dash.net_up_bps));
    let footer_y = net_rect.y + net_rect.h - 24.0;
    fonts.draw_text(canvas, &down_s, net_rect.x + npad, footer_y, (net_rect.w - npad * 2.0) * 0.5, 18.0, 10.5, true, palette.primary, opacity, 0.0);
    fonts.draw_text(canvas, &up_s, net_rect.x + net_rect.w * 0.5, footer_y, (net_rect.w - npad * 2.0) * 0.5, 18.0, 10.5, true, palette.secondary, opacity, 1.0);

    if sys.dash.battery_present {
        let batt_rect = Rect {
            x: content.x + main_w + gap,
            y: content.y,
            w: batt_w,
            h: content.h,
        };
        draw_battery_tank(canvas, batt_rect, palette, fonts, sys, opacity);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_perf_hero_with_graph(
    canvas: &mut Canvas<'_>,
    rect: Rect,
    icon: Icon,
    title: &str,
    subtitle: &str,
    pct: f32,
    temp_c: f32,
    hist: &std::collections::VecDeque<f32>,
    layout: PerfLayout,
    accent: Rgba,
    palette: &Palette,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    match layout {
        PerfLayout::Layered => {
            draw_hero_card(canvas, rect, icon, title, subtitle, pct, temp_c, accent, palette, fonts, opacity);
            let plot = Rect {
                x: rect.x + 10.0,
                y: rect.y + rect.h * 0.52,
                w: (rect.w - 20.0).max(32.0),
                h: (rect.h * 0.42).max(32.0),
            };
            if hist.len() >= 2 {
                draw_smooth_area_graph(canvas, plot, hist, 1.0, accent, opacity * 0.58, true);
            }
        }
        PerfLayout::Split => {
            draw_sdf_rect(
                canvas,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                [rounding::LARGE; 4],
                palette.surface_container,
                palette.outline_variant.with_alpha(0.24),
                1.0,
                opacity,
            );
            let pad = 12.0;
            // Left: Ring gauge with % + °C
            let gauge_r = 39.0;
            let gcx = rect.x + pad + gauge_r + 6.0;
            let gcy = rect.y + rect.h * 0.52;
            draw_circular_gauge(canvas, gcx, gcy, gauge_r, 6.5, pct, accent, palette.surface_container_highest, opacity);
            fonts.draw_text(
                canvas,
                &format!("{:.0}%", pct * 100.0),
                gcx - 30.0,
                gcy - 14.0,
                60.0,
                18.0,
                14.0,
                true,
                palette.on_surface,
                opacity,
                0.5,
            );
            fonts.draw_text(
                canvas,
                &format!("{:.0}°C", temp_c),
                gcx - 28.0,
                gcy + 4.0,
                56.0,
                14.0,
                10.0,
                false,
                palette.on_surface_variant,
                opacity * 0.9,
                0.5,
            );

            // Right top: Title + hardware model
            let rx = gcx + gauge_r + 14.0;
            let rw = (rect.x + rect.w - pad - rx).max(48.0);
            draw_icon(canvas, icon, rx + 7.0, rect.y + 18.0, 14.0, accent, opacity, false);
            fonts.draw_text(canvas, title, rx + 20.0, rect.y + 9.0, 48.0, 18.0, 12.5, true, palette.on_surface, opacity, 0.0);
            fonts.draw_text(canvas, subtitle, rx, rect.y + 27.0, rw, 15.0, 9.5, false, palette.on_surface_variant, opacity * 0.85, 0.0);

            // Right bottom: Framed rolling smooth area graph
            let plot = Rect {
                x: rx,
                y: rect.y + 46.0,
                w: rw,
                h: (rect.y + rect.h - pad - (rect.y + 46.0)).max(44.0),
            };
            draw_sdf_rect(canvas, plot.x, plot.y, plot.w, plot.h, [8.0; 4], palette.surface_container_low, transparent, 0.0, opacity);
            for frac in [0.33_f32, 0.66] {
                let gy = plot.y + plot.h * (1.0 - frac);
                canvas.draw_line(plot.x + 5.0, gy, plot.x + plot.w - 5.0, gy, 0.7, palette.outline_variant.with_alpha(0.18), opacity);
            }
            if hist.len() >= 2 {
                draw_smooth_area_graph(canvas, plot, hist, 1.0, accent, opacity, true);
            } else {
                let mut seed = std::collections::VecDeque::with_capacity(2);
                seed.push_back(pct);
                seed.push_back(pct);
                draw_smooth_area_graph(canvas, plot, &seed, 1.0, accent, opacity, true);
            }
        }
        PerfLayout::Docked => {
            draw_sdf_rect(
                canvas,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                [rounding::LARGE; 4],
                palette.surface_container,
                palette.outline_variant.with_alpha(0.24),
                1.0,
                opacity,
            );
            let pad = 12.0;
            draw_icon(canvas, icon, rect.x + pad + 8.0, rect.y + 20.0, 14.0, accent, opacity, false);
            fonts.draw_text(canvas, title, rect.x + pad + 22.0, rect.y + 10.0, 64.0, 20.0, 13.0, true, palette.on_surface, opacity, 0.0);
            fonts.draw_text(
                canvas,
                subtitle,
                rect.x + pad,
                rect.y + 32.0,
                (rect.w - 108.0).max(60.0),
                16.0,
                9.5,
                false,
                palette.on_surface_variant,
                opacity * 0.9,
                0.0,
            );
            fonts.draw_text(
                canvas,
                &format!("{:.0}°C", temp_c),
                rect.x + pad,
                rect.y + 50.0,
                80.0,
                16.0,
                10.5,
                true,
                accent,
                opacity * 0.92,
                0.0,
            );

            let gauge_r = 25.0;
            let gcx = rect.x + rect.w - pad - gauge_r - 4.0;
            let gcy = rect.y + 12.0 + gauge_r;
            draw_circular_gauge(canvas, gcx, gcy, gauge_r, 5.5, pct, accent, palette.surface_container_highest, opacity);
            fonts.draw_text(
                canvas,
                &format!("{:.0}%", pct * 100.0),
                gcx - 24.0,
                gcy - 8.0,
                48.0,
                16.0,
                11.0,
                true,
                palette.on_surface,
                opacity,
                0.5,
            );

            let plot = Rect {
                x: rect.x + 8.0,
                y: rect.y + rect.h - 58.0,
                w: (rect.w - 16.0).max(40.0),
                h: 50.0,
            };
            draw_sdf_rect(canvas, plot.x, plot.y, plot.w, plot.h, [8.0; 4], palette.surface_container_low, transparent, 0.0, opacity);
            if hist.len() >= 2 {
                draw_smooth_area_graph(canvas, plot, hist, 1.0, accent, opacity, true);
            } else {
                let mut seed = std::collections::VecDeque::with_capacity(2);
                seed.push_back(pct);
                seed.push_back(pct);
                draw_smooth_area_graph(canvas, plot, &seed, 1.0, accent, opacity, true);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_smooth_area_graph(
    canvas: &mut Canvas<'_>,
    plot: Rect,
    hist: &std::collections::VecDeque<f32>,
    max_val: f32,
    color: Rgba,
    opacity: f32,
    draw_dot: bool,
) {
    let n = hist.len();
    if n < 2 || plot.w <= 8.0 || plot.h <= 8.0 || max_val <= 0.0001 {
        return;
    }
    let pad_x = 5.0;
    let pad_y = 6.0;
    let inner_w = (plot.w - pad_x * 2.0).max(4.0);
    let inner_h = (plot.h - pad_y * 2.0).max(4.0);
    let base_y = plot.y + plot.h - pad_y;

    // Sample Catmull-Rom spline at 2px horizontal steps for silky curves
    let steps = ((inner_w / 2.5).ceil() as usize).clamp(12, 110);
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(steps + 1);
    for s in 0..=steps {
        let t_global = s as f32 / steps as f32;
        let f_idx = t_global * (n - 1) as f32;
        let i1 = (f_idx.floor() as usize).min(n - 1);
        let i0 = i1.saturating_sub(1);
        let i2 = (i1 + 1).min(n - 1);
        let i3 = (i1 + 2).min(n - 1);
        let t = f_idx - i1 as f32;

        let p0 = (hist[i0] / max_val).clamp(0.0, 1.0);
        let p1 = (hist[i1] / max_val).clamp(0.0, 1.0);
        let p2 = (hist[i2] / max_val).clamp(0.0, 1.0);
        let p3 = (hist[i3] / max_val).clamp(0.0, 1.0);

        let t2 = t * t;
        let t3 = t2 * t;
        let val = 0.5
            * ((2.0 * p1)
                + (-p0 + p2) * t
                + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
        let clamped = val.clamp(0.0, 1.0);
        let px = plot.x + pad_x + t_global * inner_w;
        let py = base_y - clamped * inner_h;
        pts.push((px, py));
    }

    // Soft translucent area fill under the curve using lightweight vertical strips
    let fill_col = color.with_alpha(0.16);
    for pair in pts.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        let strip_w = (x1 - x0).max(1.5);
        let strip_h = (base_y - my).max(0.0);
        if strip_h > 0.5 {
            canvas.draw_line(mx, my, mx, base_y, strip_w, fill_col, opacity);
        }
    }

    // Crisp anti-aliased curve stroke
    for pair in pts.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        canvas.draw_line(x0, y0, x1, y1, 2.0, color, opacity);
    }

    // Live glowing dot at the rightmost sample
    if draw_dot {
        if let Some(&(lx, ly)) = pts.last() {
            let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
            draw_sdf_rect(canvas, lx - 5.0, ly - 5.0, 10.0, 10.0, [5.0; 4], color.with_alpha(0.28), transparent, 0.0, opacity);
            draw_sdf_rect(canvas, lx - 2.5, ly - 2.5, 5.0, 5.0, [2.5; 4], color, transparent, 0.0, opacity);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hero_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    icon: Icon,
    label: &str,
    sub_label: &str,
    usage: f32,
    temp_c: f32,
    accent: Rgba,
    palette: &Palette,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::EXTRA_LARGE; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let pad = padding::LARGE;

    // Top-left circular usage progress ring + icon (`HeroCard.qml` tempProg)
    let ring_d = 46.0;
    let ring_cx = r.x + pad + ring_d * 0.5;
    let ring_cy = r.y + pad + ring_d * 0.5;
    canvas.draw_circle_ring(ring_cx, ring_cy, ring_d * 0.5 - 2.5, 4.5, palette.surface_container_highest, opacity);
    if usage > 0.01 {
        canvas.draw_arc_ring(
            ring_cx,
            ring_cy,
            ring_d * 0.5 - 2.5,
            4.5,
            -90.0,
            -90.0 + usage.clamp(0.0, 1.0) * 360.0,
            accent,
            opacity,
        );
    }
    draw_icon(canvas, icon, ring_cx, ring_cy, 19.0, accent, opacity, false);

    // Right-side MaterialShape usage badge (`HeroCard.qml` usageShape)
    let shape_sz = 92.0;
    let shape_cx = r.x + r.w - padding::MEDIUM - shape_sz * 0.5;
    let shape_cy = r.y + r.h - padding::MEDIUM - shape_sz * 0.5;
    let shape_kind = if usage >= 0.75 {
        M3ShapeKind::SoftBurst
    } else if usage >= 0.40 {
        M3ShapeKind::Sunny
    } else {
        M3ShapeKind::Cookie7Sided
    };
    draw_m3_shape(
        canvas,
        shape_kind,
        shape_cx,
        shape_cy,
        shape_sz,
        palette.secondary_container,
        opacity,
    );
    let pct_str = format!("{:.0}%", usage * 100.0);
    fonts.draw_text(
        canvas,
        &pct_str,
        shape_cx - shape_sz * 0.5,
        shape_cy - 14.0,
        shape_sz,
        28.0,
        21.0,
        true,
        palette.on_primary_container,
        opacity,
        0.5,
    );

    // Title & hardware model name
    let text_x = r.x + pad + ring_d + spacing::MEDIUM;
    let text_w = (shape_cx - shape_sz * 0.5 - text_x - 8.0).max(70.0);
    fonts.draw_text(
        canvas,
        label,
        text_x,
        r.y + pad + 2.0,
        text_w,
        22.0,
        font_size::LARGER,
        true,
        accent,
        opacity,
        0.0,
    );
    fonts.draw_text(
        canvas,
        sub_label,
        text_x,
        r.y + pad + 24.0,
        text_w,
        18.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.0,
    );

    // Bottom-left temperature readout + StyledProgressBar
    let bar_w = (shape_cx - shape_sz * 0.5 - (r.x + pad) - 14.0).max(90.0);
    let bar_y = r.y + r.h - pad - 8.0;
    let temp_col = if temp_c > 88.0 { palette.error } else { accent };
    draw_icon(canvas, Icon::Thermometer, r.x + pad + 8.0, bar_y - 16.0, 16.0, temp_col, opacity, true);
    let temp_txt = if temp_c > 1.0 {
        format!("{temp_c:.0}°C")
    } else {
        "— °C".into()
    };
    fonts.draw_text(
        canvas,
        &temp_txt,
        r.x + pad + 22.0,
        bar_y - 26.0,
        bar_w - 22.0,
        20.0,
        font_size::NORMAL,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );

    draw_sdf_rect(canvas, r.x + pad, bar_y, bar_w, 7.0, [3.5; 4], palette.surface_container_highest, transparent, 0.0, opacity);
    let fill_w = (bar_w * (temp_c / 100.0).clamp(0.05, 1.0)).max(7.0);
    draw_sdf_rect(canvas, r.x + pad, bar_y, fill_w, 7.0, [3.5; 4], temp_col, transparent, 0.0, opacity);
}

fn draw_memory_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let accent = palette.tertiary;
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::MEDIUM; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let pad = padding::MEDIUM;
    draw_icon(canvas, Icon::Memory, r.x + pad + 10.0, r.y + pad + 11.0, 16.0, accent, opacity, true);
    fonts.draw_text(
        canvas,
        "Memory",
        r.x + pad + 24.0,
        r.y + pad,
        r.w - pad * 2.0 - 24.0,
        22.0,
        font_size::LARGER,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );

    // 270° CircularProgress (`MemoryCard.qml`: startAngle -225, sweepAngle 270)
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.54;
    let rad = 46.0;
    let stroke = 7.0;
    canvas.draw_arc_ring(cx, cy, rad, stroke, -225.0, 45.0, palette.surface_container_highest, opacity);
    if sys.dash.mem_pct > 0.005 {
        canvas.draw_arc_ring(
            cx,
            cy,
            rad,
            stroke,
            -225.0,
            -225.0 + 270.0 * sys.dash.mem_pct.clamp(0.0, 1.0),
            accent,
            opacity,
        );
    }

    fonts.draw_text(
        canvas,
        &format!("{:.1}%", sys.dash.mem_pct * 100.0),
        cx - 42.0,
        cy - 14.0,
        84.0,
        24.0,
        17.0,
        true,
        accent,
        opacity,
        0.5,
    );
    fonts.draw_text(
        canvas,
        "Used",
        cx - 32.0,
        cy + 10.0,
        64.0,
        16.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.5,
    );

    let usage_txt = format!("{:.1} / {:.1} GiB", sys.dash.mem_used_gib, sys.dash.mem_total_gib);
    fonts.draw_text(
        canvas,
        &usage_txt,
        r.x + 8.0,
        r.y + r.h - 28.0,
        r.w - 16.0,
        20.0,
        font_size::SMALLER,
        false,
        palette.on_surface,
        opacity,
        0.5,
    );
}

fn draw_storage_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let accent = palette.secondary;
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::EXTRA_LARGE_INCREASED; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let rad = 46.0;
    let stroke = 7.0;
    let cx = r.x + padding::LARGE + rad + 4.0;
    let cy = r.y + r.h * 0.5;

    canvas.draw_arc_ring(cx, cy, rad, stroke, -225.0, 45.0, palette.surface_container_highest, opacity);
    if sys.dash.storage_pct > 0.005 {
        canvas.draw_arc_ring(
            cx,
            cy,
            rad,
            stroke,
            -225.0,
            -225.0 + 270.0 * sys.dash.storage_pct.clamp(0.0, 1.0),
            accent,
            opacity,
        );
    }

    draw_icon(canvas, Icon::Storage, cx, cy - 18.0, 16.0, accent, opacity, false);
    fonts.draw_text(
        canvas,
        &format!("{:.0}%", sys.dash.storage_pct * 100.0),
        cx - 34.0,
        cy - 4.0,
        68.0,
        22.0,
        16.0,
        true,
        accent,
        opacity,
        0.5,
    );
    fonts.draw_text(
        canvas,
        "Used",
        cx - 28.0,
        cy + 16.0,
        56.0,
        16.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.5,
    );

    let tx = cx + rad + spacing::MEDIUM;
    let tw = (r.x + r.w - tx - padding::MEDIUM).max(70.0);
    fonts.draw_text(
        canvas,
        "Storage",
        tx,
        cy - 30.0,
        tw,
        22.0,
        font_size::LARGER,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );
    fonts.draw_text(
        canvas,
        &format!("{:.0} / {:.0} GiB", sys.dash.storage_used_gib, sys.dash.storage_total_gib),
        tx,
        cy - 4.0,
        tw,
        20.0,
        font_size::NORMAL,
        true,
        accent,
        opacity,
        0.0,
    );
    fonts.draw_text(
        canvas,
        "Root (/)",
        tx,
        cy + 18.0,
        tw,
        18.0,
        font_size::SMALL,
        false,
        palette.on_surface_variant,
        opacity,
        0.0,
    );
}

fn draw_network_card(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::EXTRA_LARGE; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let pad = padding::LARGE;
    draw_icon(canvas, Icon::SwapVert, r.x + pad + 8.0, r.y + pad + 10.0, 17.0, palette.primary, opacity, false);
    fonts.draw_text(
        canvas,
        "Network",
        r.x + pad + 24.0,
        r.y + pad,
        r.w - pad * 2.0 - 24.0,
        20.0,
        font_size::LARGER,
        true,
        palette.on_surface,
        opacity,
        0.0,
    );

    // Sparkline graph area (`NetworkCard.qml` SparklineItem)
    let graph_rect = Rect {
        x: r.x + pad,
        y: r.y + pad + 28.0,
        w: r.w - pad * 2.0,
        h: (r.h - pad * 2.0 - 74.0).max(48.0),
    };
    draw_sdf_rect(
        canvas,
        graph_rect.x,
        graph_rect.y,
        graph_rect.w,
        graph_rect.h,
        [rounding::MEDIUM; 4],
        palette.surface_container_low,
        transparent,
        0.0,
        opacity,
    );

    if sys.dash.net_down_hist.len() < 2 {
        fonts.draw_text(
            canvas,
            "Collecting data…",
            graph_rect.x,
            graph_rect.y,
            graph_rect.w,
            graph_rect.h,
            font_size::SMALL,
            false,
            palette.outline,
            opacity,
            0.5,
        );
    } else {
        let max_v = sys
            .dash
            .net_down_hist
            .iter()
            .chain(sys.dash.net_up_hist.iter())
            .copied()
            .fold(1024.0_f32, f32::max);
        canvas.draw_sparkline_deque(
            graph_rect,
            &sys.dash.net_up_hist,
            NET_HISTORY_LEN,
            max_v,
            2.0,
            palette.secondary,
            0.16,
            opacity,
        );
        canvas.draw_sparkline_deque(
            graph_rect,
            &sys.dash.net_down_hist,
            NET_HISTORY_LEN,
            max_v,
            2.2,
            palette.tertiary,
            0.22,
            opacity,
        );
    }

    // Download & Upload rows at bottom
    let row1_y = r.y + r.h - pad - 36.0;
    let row2_y = r.y + r.h - pad - 16.0;
    let inner_w = r.w - pad * 2.0;

    draw_icon(canvas, Icon::Download, r.x + pad + 7.0, row1_y + 8.0, 14.0, palette.tertiary, opacity, false);
    fonts.draw_text(canvas, "Download", r.x + pad + 20.0, row1_y, inner_w * 0.5, 16.0, font_size::SMALL, false, palette.on_surface_variant, opacity, 0.0);
    fonts.draw_text(canvas, &format_throughput(sys.dash.net_down_bps), r.x + pad, row1_y, inner_w, 16.0, font_size::SMALL, true, palette.tertiary, opacity, 1.0);

    draw_icon(canvas, Icon::Upload, r.x + pad + 7.0, row2_y + 8.0, 14.0, palette.secondary, opacity, false);
    fonts.draw_text(canvas, "Upload", r.x + pad + 20.0, row2_y, inner_w * 0.5, 16.0, font_size::SMALL, false, palette.on_surface_variant, opacity, 0.0);
    fonts.draw_text(canvas, &format_throughput(sys.dash.net_up_bps), r.x + pad, row2_y, inner_w, 16.0, font_size::SMALL, true, palette.secondary, opacity, 1.0);
}

fn draw_battery_tank(
    canvas: &mut Canvas<'_>,
    r: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let pct = sys.dash.battery_pct.clamp(0.0, 1.0);

    // Tank container (`BatteryTank.qml`: m3secondaryContainer, radius large)
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [rounding::LARGE; 4],
        palette.secondary_container,
        transparent,
        0.0,
        opacity,
    );

    // Rising liquid level (`m3secondary`)
    let fill_h = (r.h * pct).max(10.0);
    let fill_y = r.y + r.h - fill_h;
    draw_sdf_rect(
        canvas,
        r.x,
        fill_y,
        r.w,
        fill_h,
        [rounding::EXTRA_SMALL, rounding::LARGE, rounding::LARGE, rounding::EXTRA_SMALL],
        palette.secondary,
        transparent,
        0.0,
        opacity,
    );

    let pad = padding::MEDIUM;
    let top_in_liquid = (r.y + pad + 24.0) >= fill_y;
    let bot_in_liquid = (r.y + r.h - pad - 24.0) >= fill_y;

    let top_fg = if top_in_liquid {
        palette.surface
    } else {
        palette.on_surface
    };
    let top_accent = if top_in_liquid {
        palette.surface
    } else {
        palette.primary
    };
    let bot_fg = if bot_in_liquid {
        palette.surface
    } else {
        palette.on_surface
    };

    draw_icon(canvas, Icon::Battery, r.x + pad + 11.0, r.y + pad + 14.0, 22.0, top_accent, opacity, true);
    fonts.draw_text(
        canvas,
        "Battery",
        r.x + pad,
        r.y + pad + 30.0,
        r.w - pad * 2.0,
        20.0,
        font_size::NORMAL,
        true,
        top_fg,
        opacity,
        0.0,
    );

    fonts.draw_text(
        canvas,
        &sys.dash.battery_time_str,
        r.x + pad,
        r.y + r.h - pad - 54.0,
        r.w - pad * 2.0,
        18.0,
        font_size::SMALL,
        false,
        bot_fg,
        opacity * 0.85,
        1.0,
    );
    fonts.draw_text(
        canvas,
        &format!("{:.0}%", pct * 100.0),
        r.x + pad,
        r.y + r.h - pad - 34.0,
        r.w - pad * 2.0,
        32.0,
        26.0,
        true,
        bot_fg,
        opacity,
        1.0,
    );
}

// =============================================================================
// Caelestia SDF Blob & SDF Rect Core Rasterizers
// =============================================================================

fn draw_island_blob(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    logical_h: f32,
    island: &IslandState,
    palette: &Palette,
    cfg: &Config,
    border_mode: bool,
) {
    let rect = island.island_rect(logical_w, cfg);
    let smooth = cfg.appearance.smoothing * cfg.round_scale();
    let scale_f = canvas.scale as f32;
    let aa_half = 0.65 / scale_f;

    let blob_rect = BlobRect::uniform_radius(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        cfg.appearance.rounding,
    );
    let inv_frame = InvertedFrame {
        outer_w: logical_w,
        outer_h: logical_h.max(600.0),
        border_top: cfg.appearance.border_thickness,
        border_bottom: 0.0,
        border_left: 0.0,
        border_right: 0.0,
        radius: cfg.appearance.rounding,
    };

    let prepared = prepare_rect(&blob_rect, Some(inv_frame), smooth, true);
    let bg_color = palette.surface.with_alpha(if cfg.appearance.low_profile { cfg.appearance.opacity.max(0.94) } else { cfg.appearance.opacity });
    let blob_opacity = if border_mode { 1.0 } else { island.opacity(cfg) };
    let solid_px = pack_premul(bg_color, blob_opacity);

    if solid_px == 0 {
        return;
    }

    let pad = smooth + 2.0;
    let px_x0 = if border_mode {
        0
    } else {
        ((rect.x - pad) * scale_f).floor().max(0.0) as i32
    };
    let px_x1 = if border_mode {
        canvas.width
    } else {
        ((rect.x + rect.w + pad) * scale_f)
            .ceil()
            .min(canvas.width as f32) as i32
    };
    let px_y0 = 0;
    let px_y1 = ((rect.y + rect.h + 2.0)
        .max(cfg.appearance.border_thickness + pad)
        * scale_f)
        .ceil()
        .min(canvas.height as f32) as i32;

    if px_x0 >= px_x1 || px_y0 >= px_y1 {
        return;
    }

    let max_r = prepared.radii[1].max(prepared.radii[2]).max(smooth) + 2.0;
    let inner_x0 = ((rect.x + max_r) * scale_f).ceil() as i32;
    let inner_x1 = ((rect.x + rect.w - max_r) * scale_f).floor() as i32;
    let inner_y0 = (rect.y.max(0.0) * scale_f).ceil() as i32;
    let inner_y1 = ((rect.y + rect.h - max_r) * scale_f).floor() as i32;
    let has_fast_interior = !border_mode && inner_x0 < inner_x1 && inner_y0 < inner_y1;

    let inv_scale = 1.0 / scale_f;

    for iy in px_y0..px_y1 {
        let py = (iy as f32 + 0.5) * inv_scale;
        let row_in_fast = has_fast_interior && iy >= inner_y0 && iy < inner_y1;

        if row_in_fast {
            let left_end = inner_x0.min(px_x1);
            for ix in px_x0..left_end {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = eval_notch_sdf(px, py, &prepared, smooth);
                if d < aa_half {
                    let cov = if d <= -aa_half {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa_half, aa_half, d)
                    };
                    let col = if cov >= 0.999 {
                        solid_px
                    } else {
                        pack_premul(bg_color, blob_opacity * cov)
                    };
                    canvas.write_pixel(ix, iy, col);
                }
            }

            canvas.fill_span_opaque_or_blend(iy, inner_x0, inner_x1, solid_px, true);

            let right_start = inner_x1.max(px_x0);
            for ix in right_start..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = eval_notch_sdf(px, py, &prepared, smooth);
                if d < aa_half {
                    let cov = if d <= -aa_half {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa_half, aa_half, d)
                    };
                    let col = if cov >= 0.999 {
                        solid_px
                    } else {
                        pack_premul(bg_color, blob_opacity * cov)
                    };
                    canvas.write_pixel(ix, iy, col);
                }
            }
        } else {
            for ix in px_x0..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = if border_mode {
                    eval_frame_sdf(px, py, &prepared, &inv_frame, smooth)
                } else {
                    eval_notch_sdf(px, py, &prepared, smooth)
                };
                if d < aa_half {
                    let cov = if d <= -aa_half {
                        1.0
                    } else {
                        1.0 - cpu_smoothstep(-aa_half, aa_half, d)
                    };
                    let col = if cov >= 0.999 {
                        solid_px
                    } else {
                        pack_premul(bg_color, blob_opacity * cov)
                    };
                    canvas.write_pixel(ix, iy, col);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_sdf_rect(
    canvas: &mut Canvas<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radii: [f32; 4],
    color: Rgba,
    border_color: Rgba,
    border_width: f32,
    opacity: f32,
) {
    if w <= 0.5 || h <= 0.5 || opacity <= 0.001 {
        return;
    }

    let scale_f = canvas.scale as f32;
    let inv_scale = 1.0 / scale_f;
    let aa_half = 0.65 * inv_scale;

    let rs = canvas.round_scale;
    let max_r = (w.min(h) * 0.5).max(0.0);
    let r = if rs <= 0.001 {
        [0.0; 4]
    } else {
        [
            (radii[0] * rs).min(max_r),
            (radii[1] * rs).min(max_r),
            (radii[2] * rs).min(max_r),
            (radii[3] * rs).min(max_r),
        ]
    };
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;

    let px_x0 = ((x - 1.0) * scale_f).floor().max(0.0) as i32;
    let px_x1 = ((x + w + 1.0) * scale_f)
        .ceil()
        .min(canvas.width as f32) as i32;
    let px_y0 = ((y - 1.0) * scale_f).floor().max(0.0) as i32;
    let px_y1 = ((y + h + 1.0) * scale_f)
        .ceil()
        .min(canvas.height as f32) as i32;
    if px_x0 >= px_x1 || px_y0 >= px_y1 {
        return;
    }

    let solid_fill = pack_premul(color, opacity);
    let has_border = border_width > 0.01 && border_color.a > 0.001;
    let inset = r[0].max(r[1]).max(r[2]).max(r[3]).max(border_width + 1.5) + 1.5;

    let inner_x0 = ((x + inset) * scale_f).ceil() as i32;
    let inner_x1 = ((x + w - inset) * scale_f).floor() as i32;
    let inner_y0 = ((y + inset) * scale_f).ceil() as i32;
    let inner_y1 = ((y + h - inset) * scale_f).floor() as i32;
    let has_fast_interior = inner_x0 < inner_x1 && inner_y0 < inner_y1;

    for iy in px_y0..px_y1 {
        let py = (iy as f32 + 0.5) * inv_scale;
        let row_in_fast = has_fast_interior && iy >= inner_y0 && iy < inner_y1;

        if row_in_fast {
            let left_end = inner_x0.min(px_x1);
            for ix in px_x0..left_end {
                let px = (ix as f32 + 0.5) * inv_scale;
                let col = sample_rect_pixel(
                    px, py, cx, cy, hw, hh, r, color, border_color, border_width, has_border,
                    opacity, aa_half, solid_fill,
                );
                if col != 0 {
                    canvas.blend_pixel(ix, iy, col);
                }
            }

            canvas.fill_span_opaque_or_blend(iy, inner_x0, inner_x1, solid_fill, false);

            let right_start = inner_x1.max(px_x0);
            for ix in right_start..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let col = sample_rect_pixel(
                    px, py, cx, cy, hw, hh, r, color, border_color, border_width, has_border,
                    opacity, aa_half, solid_fill,
                );
                if col != 0 {
                    canvas.blend_pixel(ix, iy, col);
                }
            }
        } else {
            for ix in px_x0..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let col = sample_rect_pixel(
                    px, py, cx, cy, hw, hh, r, color, border_color, border_width, has_border,
                    opacity, aa_half, solid_fill,
                );
                if col != 0 {
                    canvas.blend_pixel(ix, iy, col);
                }
            }
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn sample_rect_pixel(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    r: [f32; 4],
    color: Rgba,
    border_color: Rgba,
    border_width: f32,
    has_border: bool,
    opacity: f32,
    aa_half: f32,
    solid_fill: u32,
) -> u32 {
    let d = sd_rounded_box4(px, py, cx, cy, hw, hh, r);
    if d >= aa_half {
        return 0;
    }
    let fill_cov = if d <= -aa_half {
        1.0
    } else {
        1.0 - cpu_smoothstep(-aa_half, aa_half, d)
    };

    if !has_border {
        return if fill_cov >= 0.999 {
            solid_fill
        } else {
            pack_premul(color, opacity * fill_cov)
        };
    }

    let inner_d = d + border_width;
    if inner_d <= -aa_half && fill_cov >= 0.999 {
        return solid_fill;
    }

    let inner_t = 1.0 - cpu_smoothstep(-aa_half, aa_half, inner_d);
    let col = border_color.lerp(color, inner_t);
    pack_premul(col, opacity * fill_cov)
}


/// Applies layered translucent glass alpha to surface container tiers when `translucent_cards` is enabled,
/// keeping text, icons, primary accents, and glowing lyrics at crisp 100% opacity!
fn glass_palette(mut p: Palette, cfg: &Config) -> Palette {
    if cfg.appearance.translucent_cards {
        p.surface_container_low = p.surface_container_low.with_alpha(cfg.card_alpha(0.76));
        p.surface_container = p.surface_container.with_alpha(cfg.card_alpha(0.84));
        p.surface_container_high = p.surface_container_high.with_alpha(cfg.card_alpha(0.90));
        p.surface_container_highest = p.surface_container_highest.with_alpha(cfg.card_alpha(0.95));
    }
    p
}

// =============================================================================
// iOS Dynamic Island Mode (Floating Pill + Liquid Metaball Split + Expanded Hub)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_ios_dynamic_island(
    canvas: &mut Canvas<'_>,
    logical_w: f32,
    _logical_h: f32,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    cava: &mut CavaEngine,
    lyrics: &LyricsProvider,
    shelf: &FileShelf,
    timer: &FocusTimer,
    ov: &OverviewBackend,
    elapsed_sec: f32,
) {
    let vis = island.ios_visibility.value().clamp(0.0, 1.0);
    if vis <= 0.01 {
        return;
    }

    let pill = island.island_rect(logical_w, cfg);
    let expand = island.ios_expand.value().clamp(0.0, 1.0);
    let bubble = island.ios_bubble_capsule(logical_w, cfg);

    // Radius morphs smoothly from compact capsule -> expanded card, scaling cleanly down to 0px rectangle!
    let rs = cfg.round_scale();
    let compact_r = (pill.h * 0.5 * rs).min(pill.h * 0.5);
    let expanded_r = cfg.appearance.rounding.clamp(0.0, 36.0).min(pill.h * 0.5);
    let pill_r = (compact_r * (1.0 - expand) + expanded_r * expand).min(pill.h * 0.5);

    // 1. Render floating pill (or 0px docked concave-blended notch) + detached metaball capsule
    let docked_top = cfg.appearance.ios_top_offset <= 0.5 && pill.y <= 1.0;
    let ear_k = if docked_top {
        let target_ear = (16.0 * (1.0 - expand) + 22.0 * expand) * rs;
        let max_ear = (pill.y + pill.h - pill_r).max(0.0);
        target_ear.min(max_ear).max(0.0)
    } else {
        0.0
    };
    draw_floating_pill_metaball(
        canvas,
        pill,
        pill_r,
        ear_k,
        bubble,
        rs,
        palette.surface.with_alpha((if cfg.appearance.low_profile { cfg.appearance.opacity.max(0.94) } else { cfg.appearance.opacity }) * vis),
        palette
            .outline_variant
            .with_alpha((if island.drag_over_active { 0.85 } else { 0.34 }) * vis),
        if island.drag_over_active {
            palette.primary.with_alpha(vis)
        } else {
            palette.outline_variant.with_alpha(vis)
        },
        island.drag_over_active,
    );

    // 2. Render Detached Smart Action Capsule (Metaball Bubble)
    if let Some((bcx, bcy, bhw, bhh)) = bubble {
        if bhh > 6.0 && bhw > 6.0 {
            draw_ios_detached_bubble_content(
                canvas,
                island,
                bcx,
                bcy,
                bhw,
                bhh,
                palette,
                fonts,
                sys,
                shelf,
                timer,
                vis,
                elapsed_sec,
            );
        }
    }

    // 3. Render either Smart Compact Pill or Full Expanded Hub (fade out before pill shrinks past controls)
    if expand < 0.35 {
        let compact_alpha = ((1.0 - expand / 0.35).clamp(0.0, 1.0)) * vis;
        draw_ios_compact_pill(
            canvas,
            island,
            pill,
            palette,
            cfg,
            fonts,
            sys,
            assets,
            lyrics,
            shelf,
            timer,
            compact_alpha,
            elapsed_sec,
        );
    } else if expand > 0.72 {
        let exp_alpha = (((expand - 0.72) / 0.28).clamp(0.0, 1.0)) * vis;
        draw_ios_expanded_hub(
            canvas,
            pill,
            island,
            palette,
            cfg,
            fonts,
            sys,
            assets,
            cava,
            lyrics,
            shelf,
            timer,
            ov,
            exp_alpha,
            elapsed_sec,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_floating_pill_metaball(
    canvas: &mut Canvas<'_>,
    pill: Rect,
    pill_r: f32,
    ear_k: f32,
    bubble: Option<(f32, f32, f32, f32)>,
    round_scale: f32,
    bg_color: Rgba,
    border_col: Rgba,
    highlight_col: Rgba,
    drag_highlight: bool,
) {
    let scale_f = canvas.scale as f32;
    let inv_scale = 1.0 / scale_f;
    let aa_half = 0.65 * inv_scale;
    let metaball_k = 14.0_f32 * round_scale;
    let bubble_r = bubble.map_or(0.0, |(_, _, _, bhh)| (bhh * round_scale).min(bhh));
    let docked = ear_k > 0.5;

    let cx = pill.x + pill.w * 0.5;
    let cy = pill.y + pill.h * 0.5;
    let hw = pill.w * 0.5;
    let hh = pill.h * 0.5;

    let mut min_x = pill.x - ear_k - 3.0;
    let mut max_x = pill.x + pill.w + ear_k + 3.0;
    let mut min_y = if docked { 0.0 } else { pill.y - 3.0 };
    let mut max_y = pill.y + pill.h + 3.0;

    if let Some((bcx, bcy, bhw, bhh)) = bubble {
        min_x = min_x.min(bcx - bhw - 3.0);
        max_x = max_x.max(bcx + bhw + 3.0);
        min_y = min_y.min(bcy - bhh - 3.0);
        max_y = max_y.max(bcy + bhh + 3.0);
    }

    let px_x0 = (min_x * scale_f).floor().max(0.0) as i32;
    let px_x1 = (max_x * scale_f).ceil().min(canvas.width as f32) as i32;
    let px_y0 = (min_y * scale_f).floor().max(0.0) as i32;
    let px_y1 = (max_y * scale_f).ceil().min(canvas.height as f32) as i32;

    if px_x0 >= px_x1 || px_y0 >= px_y1 {
        return;
    }

    let solid_px = pack_premul(bg_color, 1.0);
    let border_w = if drag_highlight { 2.0 } else { 1.0 };
    let edge_col = if drag_highlight { highlight_col } else { border_col };

    let inset = pill_r.max(border_w + 2.0) + 2.0;
    let in_x0 = ((pill.x + inset) * scale_f).ceil() as i32;
    let in_x1 = ((pill.x + pill.w - inset) * scale_f).floor() as i32;
    let in_y0 = if docked {
        ((ear_k + border_w + 2.0) * scale_f).ceil() as i32
    } else {
        ((pill.y + inset) * scale_f).ceil() as i32
    };
    let in_y1 = ((pill.y + pill.h - inset) * scale_f).floor() as i32;
    let has_fast = bubble.is_none() && in_x0 < in_x1 && in_y0 < in_y1;

    for iy in px_y0..px_y1 {
        let py = (iy as f32 + 0.5) * inv_scale;
        let row_fast = has_fast && iy >= in_y0 && iy < in_y1;

        if row_fast {
            for ix in px_x0..in_x0.min(px_x1) {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = if docked {
                    eval_docked_pill_metaball_sdf(
                        px, py, pill.x, pill.y, pill.w, pill.h, pill_r, ear_k, None, 0.0, metaball_k,
                    )
                } else {
                    eval_floating_pill_metaball_sdf(
                        px, py, cx, cy, hw, hh, pill_r, None, 0.0, metaball_k,
                    )
                };
                write_pill_sdf_pixel(canvas, ix, iy, d, aa_half, border_w, bg_color, edge_col, solid_px);
            }
            canvas.fill_span_opaque_or_blend(iy, in_x0, in_x1, solid_px, true);
            for ix in in_x1.max(px_x0)..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = if docked {
                    eval_docked_pill_metaball_sdf(
                        px, py, pill.x, pill.y, pill.w, pill.h, pill_r, ear_k, None, 0.0, metaball_k,
                    )
                } else {
                    eval_floating_pill_metaball_sdf(
                        px, py, cx, cy, hw, hh, pill_r, None, 0.0, metaball_k,
                    )
                };
                write_pill_sdf_pixel(canvas, ix, iy, d, aa_half, border_w, bg_color, edge_col, solid_px);
            }
        } else {
            for ix in px_x0..px_x1 {
                let px = (ix as f32 + 0.5) * inv_scale;
                let d = if docked {
                    eval_docked_pill_metaball_sdf(
                        px, py, pill.x, pill.y, pill.w, pill.h, pill_r, ear_k, bubble, bubble_r, metaball_k,
                    )
                } else {
                    eval_floating_pill_metaball_sdf(
                        px, py, cx, cy, hw, hh, pill_r, bubble, bubble_r, metaball_k,
                    )
                };
                write_pill_sdf_pixel(canvas, ix, iy, d, aa_half, border_w, bg_color, edge_col, solid_px);
            }
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn write_pill_sdf_pixel(
    canvas: &mut Canvas<'_>,
    ix: i32,
    iy: i32,
    d: f32,
    aa_half: f32,
    border_w: f32,
    bg_color: Rgba,
    border_col: Rgba,
    solid_px: u32,
) {
    if d >= aa_half {
        return;
    }
    let cov = if d <= -aa_half {
        1.0
    } else {
        1.0 - cpu_smoothstep(-aa_half, aa_half, d)
    };
    let inner_d = d + border_w;
    if inner_d <= -aa_half && cov >= 0.999 {
        canvas.write_pixel(ix, iy, solid_px);
        return;
    }
    let inner_t = 1.0 - cpu_smoothstep(-aa_half, aa_half, inner_d);
    let col = border_col.lerp(bg_color, inner_t);
    canvas.write_pixel(ix, iy, pack_premul(col, cov));
}

fn collect_secondaries(sys: &SystemBackend, shelf: &FileShelf, timer: &FocusTimer) -> Vec<SecondaryActivity> {
    let mut list = Vec::with_capacity(4);
    if sys.utils.recording {
        list.push(SecondaryActivity::Recording);
    }
    if timer.is_active() {
        list.push(SecondaryActivity::Timer);
    }
    if !shelf.is_empty() {
        list.push(SecondaryActivity::Shelf);
    }
    if sys.utils.idle_inhibit {
        list.push(SecondaryActivity::IdleInhibit);
    }
    list
}

fn draw_activity_pager_dots(
    canvas: &mut Canvas<'_>,
    cx: f32,
    y: f32,
    count: usize,
    active_idx: usize,
    palette: &Palette,
    opacity: f32,
) {
    if count < 2 {
        return;
    }
    let step = 6.5_f32;
    let start_x = cx - ((count - 1) as f32 * step) * 0.5;
    for i in 0..count {
        let is_cur = i == active_idx;
        let col = if is_cur {
            palette.primary
        } else {
            palette.on_surface_variant
        };
        canvas.draw_circle(
            start_x + i as f32 * step,
            y,
            if is_cur { 2.0 } else { 1.4 },
            col,
            opacity * if is_cur { 0.95 } else { 0.42 },
        );
    }
}

/// Renders the detached Metaball Smart Action Capsule.
/// - Supports multiple simultaneous activities (e.g. Pomodoro + Recording): left-drag switches between them!
/// - Hovering stretches into a direct action capsule (`[● 00:42 ■]`, `[⏱ 24:46 ⏸]`, `[📂 3 📋]`).
/// - Right-click opens the full expanded island.
#[allow(clippy::too_many_arguments)]
fn draw_ios_detached_bubble_content(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    shelf: &FileShelf,
    timer: &FocusTimer,
    vis: f32,
    elapsed_sec: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let base_alpha = (((hh - 6.0) / 10.0).clamp(0.0, 1.0)) * vis;
    if base_alpha <= 0.01 {
        return;
    }

    let list = collect_secondaries(sys, shelf, timer);
    if list.is_empty() {
        return;
    }
    let sel_idx = island.active_secondary_idx % list.len();
    let current = list[sel_idx];

    let b_exp = island.bubble_expand.value().clamp(0.0, 1.0);
    let bub_r = Rect {
        x: cx - hw,
        y: cy - hh,
        w: hw * 2.0,
        h: hh * 2.0,
    };

    if b_exp < 0.35 {
        let a = base_alpha * (1.0 - b_exp / 0.35).clamp(0.0, 1.0);
        match current {
            SecondaryActivity::Recording => {
                let pulse = 0.45 + 0.55 * ((elapsed_sec * 4.2).sin() * 0.5 + 0.5);
                canvas.draw_circle(cx, cy, hh * 0.36, palette.error, a * pulse);
            }
            SecondaryActivity::Timer => {
                canvas.draw_circle_ring(cx, cy, hh - 4.5, 2.6, palette.surface_container_highest, a);
                canvas.draw_arc_ring(
                    cx,
                    cy,
                    hh - 4.5,
                    2.6,
                    -90.0,
                    -90.0 + 360.0 * timer.progress().max(0.04),
                    palette.primary,
                    a,
                );
                draw_icon(canvas, Icon::Timer, cx, cy, 13.0, palette.primary, a, false);
            }
            SecondaryActivity::Shelf => {
                draw_icon(canvas, Icon::Folder, cx - 2.0, cy, 13.0, palette.primary, a, true);
                fonts.draw_text(
                    canvas,
                    &shelf.len().to_string(),
                    cx + 2.0,
                    cy - 7.0,
                    14.0,
                    14.0,
                    10.0,
                    true,
                    palette.on_surface,
                    a,
                    0.5,
                );
            }
            SecondaryActivity::IdleInhibit => {
                draw_icon(canvas, Icon::Coffee, cx, cy, 15.0, palette.tertiary, a, false);
            }
        }
        draw_activity_pager_dots(canvas, cx, bub_r.y + bub_r.h - 4.5, list.len(), sel_idx, palette, a);
        return;
    }

    // Expanded Smart Action Capsule (`[Status / Drag to switch]  [Direct Action Button]`)
    let a = base_alpha * ((b_exp - 0.35) / 0.65).clamp(0.0, 1.0);
    let btn_s = (bub_r.h - 10.0).clamp(22.0, 28.0);
    let act_r = Rect {
        x: bub_r.x + bub_r.w - 5.0 - btn_s,
        y: cy - btn_s * 0.5,
        w: btn_s,
        h: btn_s,
    };

    match current {
        SecondaryActivity::Recording => {
            let pulse = 0.55 + 0.45 * ((elapsed_sec * 4.2).sin() * 0.5 + 0.5);
            canvas.draw_circle(bub_r.x + 14.0, cy, 4.0, palette.error, a * pulse);
            let t_str = sys
                .utils
                .record_elapsed_str()
                .unwrap_or_else(|| "REC".into());
            fonts.draw_text(
                canvas,
                &t_str,
                bub_r.x + 22.0,
                bub_r.y,
                (act_r.x - (bub_r.x + 24.0)).max(24.0),
                bub_r.h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                a,
                0.0,
            );
            register_hit(island, InteractiveId::ToggleRecord, act_r, btn_s * 0.5);
            draw_sdf_rect(canvas, act_r.x, act_r.y, act_r.w, act_r.h, [btn_s * 0.5; 4], palette.error, transparent, 0.0, a);
            draw_state_layer_hover(canvas, island, InteractiveId::ToggleRecord, act_r, btn_s * 0.5, palette.surface, a);
            draw_icon(canvas, Icon::Stop, act_r.x + btn_s * 0.5, cy, 13.0, palette.surface, a, true);
        }
        SecondaryActivity::Timer => {
            draw_icon(canvas, Icon::Timer, bub_r.x + 15.0, cy, 13.0, palette.primary, a, false);
            fonts.draw_text(
                canvas,
                &timer.formatted(),
                bub_r.x + 25.0,
                bub_r.y,
                (act_r.x - (bub_r.x + 27.0)).max(24.0),
                bub_r.h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                a,
                0.0,
            );
            register_hit(island, InteractiveId::TimerToggle, act_r, btn_s * 0.5);
            draw_sdf_rect(canvas, act_r.x, act_r.y, act_r.w, act_r.h, [btn_s * 0.5; 4], palette.primary, transparent, 0.0, a);
            draw_state_layer_hover(canvas, island, InteractiveId::TimerToggle, act_r, btn_s * 0.5, palette.on_primary, a);
            draw_icon(
                canvas,
                if timer.running { Icon::Pause } else { Icon::Play },
                act_r.x + btn_s * 0.5,
                cy,
                13.0,
                palette.on_primary,
                a,
                true,
            );
        }
        SecondaryActivity::Shelf => {
            draw_icon(canvas, Icon::Folder, bub_r.x + 15.0, cy, 13.0, palette.primary, a, true);
            fonts.draw_text(
                canvas,
                &format!("{} file{}", shelf.len(), if shelf.len() == 1 { "" } else { "s" }),
                bub_r.x + 26.0,
                bub_r.y,
                (act_r.x - (bub_r.x + 28.0)).max(24.0),
                bub_r.h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                a,
                0.0,
            );
            register_hit(island, InteractiveId::ShelfCopyAll, act_r, btn_s * 0.5);
            draw_sdf_rect(canvas, act_r.x, act_r.y, act_r.w, act_r.h, [btn_s * 0.5; 4], palette.secondary_container, transparent, 0.0, a);
            draw_state_layer_hover(canvas, island, InteractiveId::ShelfCopyAll, act_r, btn_s * 0.5, palette.primary, a);
            draw_icon(canvas, Icon::Copy, act_r.x + btn_s * 0.5, cy, 13.0, palette.on_primary_container, a, false);
        }
        SecondaryActivity::IdleInhibit => {
            draw_icon(canvas, Icon::Coffee, bub_r.x + 15.0, cy, 14.0, palette.tertiary, a, false);
            fonts.draw_text(
                canvas,
                "Awake",
                bub_r.x + 27.0,
                bub_r.y,
                (act_r.x - (bub_r.x + 29.0)).max(24.0),
                bub_r.h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                a,
                0.0,
            );
            register_hit(island, InteractiveId::ToggleIdleInhibit, act_r, btn_s * 0.5);
            draw_sdf_rect(canvas, act_r.x, act_r.y, act_r.w, act_r.h, [btn_s * 0.5; 4], palette.tertiary, transparent, 0.0, a);
            draw_state_layer_hover(canvas, island, InteractiveId::ToggleIdleInhibit, act_r, btn_s * 0.5, palette.surface, a);
            draw_icon(canvas, Icon::Stop, act_r.x + btn_s * 0.5, cy, 11.0, palette.surface, a, true);
        }
    }

    draw_activity_pager_dots(
        canvas,
        bub_r.x + (act_r.x - bub_r.x) * 0.5,
        bub_r.y + bub_r.h - 4.0,
        list.len(),
        sel_idx,
        palette,
        a,
    );
}

/// Renders the iOS Compact Pill:
/// 1. Transient Smart OSD Peek (Volume / Brightness key press)
/// 2. Scroll-Wheel One-Line Glowing Lyrics Mode (character-synced glow + inline `[⏮ ⏯ ⏭]` on hover!)
/// 3. Compact Media Pill (pre-baked cover art + waveform -> inline `[⏮ ⏯ ⏭]` on hover)
/// 4. Non-Media Active Pill (supports dragging to switch Pomodoro <-> Recording <-> Shelf!)
/// 5. Idle Clock Pill (`[📷] [⚙]` on hover; Right-Click anywhere opens full expanded island!)
#[allow(clippy::too_many_arguments)]
fn draw_ios_compact_pill(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    pill: Rect,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    lyrics: &LyricsProvider,
    shelf: &FileShelf,
    timer: &FocusTimer,
    opacity: f32,
    elapsed_sec: f32,
) {
    if opacity <= 0.01 {
        return;
    }
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let cy = pill.y + pill.h * 0.5;

    // 1. Transient Smart OSD Peek
    if let Some(osd) = sys.active_osd_live() {
        let icon = match osd.kind {
            OsdKind::Volume => Icon::VolumeUp,
            OsdKind::Brightness => Icon::Brightness,
        };
        let accent = match osd.kind {
            OsdKind::Volume => {
                if osd.muted { palette.error } else { palette.primary }
            }
            OsdKind::Brightness => palette.tertiary,
        };
        draw_icon(canvas, icon, pill.x + 20.0, cy, 16.0, accent, opacity, false);
        let pct_w = 38.0;
        let bar_x = pill.x + 36.0;
        let bar_w = (pill.w - 36.0 - pct_w - 14.0).max(50.0);
        let bar_h = 7.0;
        draw_sdf_rect(canvas, bar_x, cy - bar_h * 0.5, bar_w, bar_h, [bar_h * 0.5; 4], palette.surface_container_highest, transparent, 0.0, opacity);
        let fill_v = if osd.muted { 0.0 } else { osd.value.clamp(0.0, 1.0) };
        if fill_v > 0.01 {
            draw_sdf_rect(canvas, bar_x, cy - bar_h * 0.5, (bar_w * fill_v).max(bar_h), bar_h, [bar_h * 0.5; 4], accent, transparent, 0.0, opacity);
        }
        let pct_str = if osd.muted { "Mute".into() } else { format!("{}%", (fill_v * 100.0).round() as u32) };
        fonts.draw_text(canvas, &pct_str, pill.x + pill.w - pct_w - 10.0, pill.y, pct_w, pill.h, font_size::SMALL, true, palette.on_surface, opacity, 1.0);
        return;
    }

    let has_media = sys.dash.media_title != "Nothing Playing";
    let hover_t = island.pill_hover.value().clamp(0.0, 1.0);
    let smart_btn_s = (pill.h - 12.0).clamp(22.0, 28.0);

    // 2. Scroll-Wheel One-Line Glowing Lyrics Mode (with hover media controls `[⏮] [⏯] [⏭]`)
    if has_media && island.ios_lyrics_mode {
        draw_ios_one_line_lyrics_pill(
            canvas,
            island,
            pill,
            palette,
            cfg,
            fonts,
            sys,
            assets,
            lyrics,
            hover_t,
            smart_btn_s,
            opacity,
        );
        return;
    }

    // 3. Compact Media Pill (pre-baked cover art + wave equalizer; hover shows `[⏮] [⏯] [⏭]`)
    if has_media {
        let art_d = (pill.h - 10.0).clamp(18.0, 30.0);
        let art_cx = pill.x + 8.0 + art_d * 0.5;
        let phys_d = (art_d * canvas.scale as f32).round().max(12.0) as u32;
        let mask_r_tenths = ((art_d * 0.5 * cfg.round_scale() * canvas.scale as f32) * 10.0).round() as u32;
        if let Some(sprite) = assets.baked_cover(phys_d, BakedMaskKind::RoundedRect { radius_tenths: mask_r_tenths }) {
            canvas.blit_baked_sprite(&sprite, art_cx, cy, opacity);
        } else {
            draw_sdf_rect(canvas, art_cx - art_d * 0.5, cy - art_d * 0.5, art_d, art_d, [art_d * 0.5; 4], palette.primary_container, transparent, 0.0, opacity);
            draw_icon(canvas, Icon::MusicNote, art_cx, cy, 13.0, palette.on_primary_container, opacity, true);
        }

        let text_x = art_cx + art_d * 0.5 + 9.0;

        if hover_t > 0.35 {
            let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
            let gap = 4.0;
            let controls_w = smart_btn_s * 3.0 + gap * 2.0;
            let ctrl_x0 = pill.x + pill.w - 8.0 - controls_w;

            fonts.draw_text(
                canvas,
                &sys.dash.media_title,
                text_x,
                pill.y,
                (ctrl_x0 - text_x - 6.0).max(32.0),
                pill.h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                opacity,
                0.0,
            );

            let btns = [
                (InteractiveId::MediaPrev, Icon::SkipPrev, false),
                (
                    InteractiveId::MediaPlayPause,
                    if sys.dash.media_playing { Icon::Pause } else { Icon::Play },
                    true,
                ),
                (InteractiveId::MediaNext, Icon::SkipNext, false),
            ];
            for (i, (id, icon, primary_bg)) in btns.iter().enumerate() {
                let bx = ctrl_x0 + i as f32 * (smart_btn_s + gap);
                let br = Rect { x: bx, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
                register_hit(island, *id, br, smart_btn_s * 0.5);
                let bg = if *primary_bg { palette.primary } else { palette.surface_container_high };
                let fg = if *primary_bg { palette.on_primary } else { palette.on_surface };
                draw_sdf_rect(canvas, br.x, br.y, br.w, br.h, [smart_btn_s * 0.5; 4], bg, transparent, 0.0, btn_a);
                draw_state_layer_hover(canvas, island, *id, br, smart_btn_s * 0.5, fg, btn_a);
                draw_icon(canvas, *icon, br.x + smart_btn_s * 0.5, cy, 13.0, fg, btn_a, *primary_bg);
            }
        } else {
            let eq_w = 34.0;
            let text_w = (pill.x + pill.w - text_x - eq_w - 14.0).max(40.0);
            fonts.draw_text(canvas, &sys.dash.media_title, text_x, pill.y, text_w, pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.0);

            let eq_a = opacity * (1.0 - hover_t / 0.35).clamp(0.0, 1.0);
            let eq_x0 = pill.x + pill.w - 12.0 - eq_w;
            const STATIC_EQ: [f32; 5] = [0.35, 0.78, 0.55, 0.88, 0.42];
            for b in 0..5 {
                let amp = if !sys.dash.media_playing {
                    0.22
                } else if cfg.appearance.low_profile {
                    STATIC_EQ[b]
                } else {
                    let phase = elapsed_sec * 6.5 + b as f32 * 1.15;
                    0.28 + 0.72 * (phase.sin() * 0.5 + 0.5)
                };
                let bh = (pill.h * 0.48 * amp).max(4.0);
                let bx = eq_x0 + b as f32 * 6.5;
                let col = palette.primary.lerp(palette.tertiary, b as f32 * 0.18);
                draw_sdf_rect(canvas, bx, cy - bh * 0.5, 3.4, bh, [1.7; 4], col, transparent, 0.0, eq_a);
            }
        }
        return;
    }

    // 4. Primary Non-Media Active Pill (supports dragging to cycle Recording <-> Pomodoro <-> Shelf!)
    let secondaries = collect_secondaries(sys, shelf, timer);
    if !secondaries.is_empty() {
        let sel_idx = island.active_secondary_idx % secondaries.len();
        let current = secondaries[sel_idx];

        match current {
            SecondaryActivity::Recording => {
                let pulse = 0.5 + 0.5 * ((elapsed_sec * 4.2).sin() * 0.5 + 0.5);
                canvas.draw_circle(pill.x + 17.0, cy, 4.5, palette.error, opacity * pulse);
                let rec_txt = format!("REC {}", sys.utils.record_elapsed_str().unwrap_or_else(|| "00:00".into()));

                if hover_t > 0.35 {
                    let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
                    let stop_w = 58.0;
                    let stop_r = Rect {
                        x: pill.x + pill.w - 8.0 - stop_w,
                        y: cy - smart_btn_s * 0.5,
                        w: stop_w,
                        h: smart_btn_s,
                    };
                    register_hit(island, InteractiveId::ToggleRecord, stop_r, smart_btn_s * 0.5);
                    fonts.draw_text(canvas, &rec_txt, pill.x + 28.0, pill.y, (stop_r.x - pill.x - 32.0).max(40.0), pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.0);
                    draw_sdf_rect(canvas, stop_r.x, stop_r.y, stop_r.w, stop_r.h, [smart_btn_s * 0.5; 4], palette.error, transparent, 0.0, btn_a);
                    draw_state_layer_hover(canvas, island, InteractiveId::ToggleRecord, stop_r, smart_btn_s * 0.5, palette.surface, btn_a);
                    fonts.draw_text(canvas, "Stop", stop_r.x, stop_r.y, stop_r.w, stop_r.h, font_size::SMALL, true, palette.surface, btn_a, 0.5);
                } else {
                    fonts.draw_text(canvas, &rec_txt, pill.x + 28.0, pill.y, pill.w - 40.0, pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.5);
                }
            }
            SecondaryActivity::Timer => {
                draw_icon(canvas, Icon::Timer, pill.x + 18.0, cy, 14.0, palette.primary, opacity, false);
                let t_txt = timer.formatted();
                if hover_t > 0.35 {
                    let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
                    let gap = 4.0;
                    let rst_r = Rect { x: pill.x + pill.w - 8.0 - smart_btn_s, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
                    let tog_r = Rect { x: rst_r.x - gap - smart_btn_s, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
                    register_hit(island, InteractiveId::TimerToggle, tog_r, smart_btn_s * 0.5);
                    register_hit(island, InteractiveId::TimerReset, rst_r, smart_btn_s * 0.5);

                    fonts.draw_text(canvas, &t_txt, pill.x + 30.0, pill.y, (tog_r.x - pill.x - 34.0).max(40.0), pill.h, font_size::NORMAL, true, palette.on_surface, opacity, 0.0);
                    draw_sdf_rect(canvas, tog_r.x, tog_r.y, tog_r.w, tog_r.h, [smart_btn_s * 0.5; 4], palette.primary, transparent, 0.0, btn_a);
                    draw_state_layer_hover(canvas, island, InteractiveId::TimerToggle, tog_r, smart_btn_s * 0.5, palette.on_primary, btn_a);
                    draw_icon(canvas, if timer.running { Icon::Pause } else { Icon::Play }, tog_r.x + smart_btn_s * 0.5, cy, 13.0, palette.on_primary, btn_a, true);

                    draw_sdf_rect(canvas, rst_r.x, rst_r.y, rst_r.w, rst_r.h, [smart_btn_s * 0.5; 4], palette.surface_container_high, transparent, 0.0, btn_a);
                    draw_state_layer_hover(canvas, island, InteractiveId::TimerReset, rst_r, smart_btn_s * 0.5, palette.error, btn_a);
                    draw_icon(canvas, Icon::Stop, rst_r.x + smart_btn_s * 0.5, cy, 11.0, palette.on_surface_variant, btn_a, true);
                } else {
                    fonts.draw_text(canvas, &t_txt, pill.x + 28.0, pill.y, pill.w - 40.0, pill.h, font_size::NORMAL, true, palette.on_surface, opacity, 0.5);
                }
            }
            SecondaryActivity::Shelf => {
                draw_icon(canvas, Icon::Folder, pill.x + 18.0, cy, 14.0, palette.primary, opacity, true);
                let sh_txt = format!("{} file{}", shelf.len(), if shelf.len() == 1 { "" } else { "s" });
                if hover_t > 0.35 {
                    let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
                    let cpy_r = Rect { x: pill.x + pill.w - 8.0 - smart_btn_s, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
                    register_hit(island, InteractiveId::ShelfCopyAll, cpy_r, smart_btn_s * 0.5);
                    fonts.draw_text(canvas, &sh_txt, pill.x + 32.0, pill.y, (cpy_r.x - pill.x - 36.0).max(40.0), pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.0);
                    draw_sdf_rect(canvas, cpy_r.x, cpy_r.y, cpy_r.w, cpy_r.h, [smart_btn_s * 0.5; 4], palette.primary_container, transparent, 0.0, btn_a);
                    draw_state_layer_hover(canvas, island, InteractiveId::ShelfCopyAll, cpy_r, smart_btn_s * 0.5, palette.primary, btn_a);
                    draw_icon(canvas, Icon::Copy, cpy_r.x + smart_btn_s * 0.5, cy, 13.0, palette.on_primary_container, btn_a, false);
                } else {
                    fonts.draw_text(canvas, &sh_txt, pill.x + 28.0, pill.y, pill.w - 40.0, pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.5);
                }
            }
            SecondaryActivity::IdleInhibit => {
                draw_icon(canvas, Icon::Coffee, pill.x + 18.0, cy, 15.0, palette.tertiary, opacity, false);
                if hover_t > 0.35 {
                    let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
                    let off_r = Rect { x: pill.x + pill.w - 8.0 - smart_btn_s, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
                    register_hit(island, InteractiveId::ToggleIdleInhibit, off_r, smart_btn_s * 0.5);
                    fonts.draw_text(canvas, "Keep Awake", pill.x + 32.0, pill.y, (off_r.x - pill.x - 36.0).max(40.0), pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.0);
                    draw_sdf_rect(canvas, off_r.x, off_r.y, off_r.w, off_r.h, [smart_btn_s * 0.5; 4], palette.tertiary, transparent, 0.0, btn_a);
                    draw_state_layer_hover(canvas, island, InteractiveId::ToggleIdleInhibit, off_r, smart_btn_s * 0.5, palette.surface, btn_a);
                    draw_icon(canvas, Icon::Stop, off_r.x + smart_btn_s * 0.5, cy, 11.0, palette.surface, btn_a, true);
                } else {
                    fonts.draw_text(canvas, "Keep Awake", pill.x + 28.0, pill.y, pill.w - 40.0, pill.h, font_size::SMALLER, true, palette.on_surface, opacity, 0.5);
                }
            }
        }
        draw_activity_pager_dots(canvas, pill.x + pill.w * 0.5, pill.y + pill.h - 4.0, secondaries.len(), sel_idx, palette, opacity);
        return;
    }

    // 5. Calm Idle Clock Pill -> Hover shows `[📷] [⚙]` (Right-Click opens full island!)
    let now = Local::now();
    let clock_str = if cfg.appearance.twelve_hour_clock {
        if cfg.appearance.show_clock_seconds { now.format("%I:%M:%S %p").to_string() } else { now.format("%I:%M %p").to_string() }
    } else if cfg.appearance.show_clock_seconds {
        now.format("%H:%M:%S").to_string()
    } else {
        now.format("%H:%M").to_string()
    };

    canvas.draw_circle(pill.x + 17.0, cy, 3.8, palette.primary.with_alpha(0.8), opacity);

    if hover_t > 0.35 {
        let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
        let gap = 4.0;
        let controls_w = smart_btn_s * 2.0 + gap;
        let ctrl_x0 = pill.x + pill.w - 8.0 - controls_w;

        fonts.draw_text(canvas, &clock_str, pill.x + 27.0, pill.y, (ctrl_x0 - pill.x - 30.0).max(40.0), pill.h, font_size::NORMAL, true, palette.on_surface, opacity, 0.0);

        let quick = [
            (InteractiveId::ToolScreenshot, Icon::Camera),
            (InteractiveId::ToggleSettings, Icon::Settings),
        ];
        for (i, (id, icon)) in quick.iter().enumerate() {
            let bx = ctrl_x0 + i as f32 * (smart_btn_s + gap);
            let br = Rect { x: bx, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
            register_hit(island, *id, br, smart_btn_s * 0.5);
            draw_sdf_rect(canvas, br.x, br.y, br.w, br.h, [smart_btn_s * 0.5; 4], palette.surface_container_high, transparent, 0.0, btn_a);
            draw_state_layer_hover(canvas, island, *id, br, smart_btn_s * 0.5, palette.primary, btn_a);
            draw_icon(canvas, *icon, br.x + smart_btn_s * 0.5, cy, 13.0, palette.on_surface, btn_a, false);
        }
    } else {
        fonts.draw_text(canvas, &clock_str, pill.x + 24.0, pill.y, pill.w - 36.0, pill.h, font_size::NORMAL, true, palette.on_surface, opacity, 0.5);
    }
}

/// Renders the scroll-wheel **One-Line Glowing Lyrics Pill**:
/// - Shows pre-baked mini cover art + active character-synced glowing lyric line (auto-pans horizontally on long lines!)
/// - On hover, smoothly reveals inline media controls `[⏮] [⏯] [⏭]` on the right.
#[allow(clippy::too_many_arguments)]
fn draw_ios_one_line_lyrics_pill(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    pill: Rect,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    lyrics: &LyricsProvider,
    hover_t: f32,
    smart_btn_s: f32,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let cy = pill.y + pill.h * 0.5;

    // Leading pre-baked mini album art
    let art_d = (pill.h - 12.0).clamp(20.0, 30.0);
    let art_cx = pill.x + 9.0 + art_d * 0.5;
    let phys_d = (art_d * canvas.scale as f32).round().max(12.0) as u32;
    let mask_r_tenths = ((art_d * 0.5 * cfg.round_scale() * canvas.scale as f32) * 10.0).round() as u32;
    if let Some(sprite) = assets.baked_cover(phys_d, BakedMaskKind::RoundedRect { radius_tenths: mask_r_tenths }) {
        canvas.blit_baked_sprite(&sprite, art_cx, cy, opacity);
    } else {
        draw_sdf_rect(canvas, art_cx - art_d * 0.5, cy - art_d * 0.5, art_d, art_d, [art_d * 0.5; 4], palette.primary_container, transparent, 0.0, opacity);
        draw_icon(canvas, Icon::MusicNote, art_cx, cy, 13.0, palette.on_primary_container, opacity, true);
    }

    let show_controls = hover_t > 0.35;
    let gap = 4.0;
    let controls_w = if show_controls { smart_btn_s * 3.0 + gap * 2.0 + 10.0 } else { 0.0 };

    let clip_l = art_cx + art_d * 0.5 + 10.0;
    let clip_r = (pill.x + pill.w - 14.0 - controls_w).max(clip_l + 60.0);
    let view_w = clip_r - clip_l;

    // Render glowing active one-line lyric inside `clip_l..clip_r`
    let snap = lyrics.snapshot();
    let pos_ms = (sys.dash.live_media_pos_sec() * 1000.0).round() as i64;
    let progress = sys.dash.live_media_progress();
    let sz = 14.5_f32;
    let base_y = cy + sz * 0.34;
    let (lit_core, glow_tint, raw_glow_mult) = lyric_glow_colors(palette);
    let glow_mult = if cfg.appearance.low_profile { 0.0 } else { raw_glow_mult };
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);

    match snap.status {
        LyricsStatus::Ready if !snap.lines.is_empty() => {
            let lines = &snap.lines;
            let active_idx = if snap.synced {
                let mut best: Option<usize> = None;
                for (i, line) in lines.iter().enumerate() {
                    if line.time_ms <= pos_ms + 80 {
                        best = Some(i);
                    } else {
                        break;
                    }
                }
                best.unwrap_or(0)
            } else {
                ((progress * (lines.len().saturating_sub(1)) as f32).round() as usize)
                    .min(lines.len() - 1)
            };

            let line = &lines[active_idx];
            if line.is_syllable_synced() && !cfg.appearance.low_profile {
                // Measure total width & current sung cursor X so long lines smoothly auto-pan!
                let mut total_w = 0.0_f32;
                let mut sung_x = 0.0_f32;
                let mut found_active = false;
                for (si, syl) in line.syllables.iter().enumerate() {
                    let s_sz = if syl.is_background { sz * 0.85 } else { sz };
                    let w = fonts.measure_width(&syl.text, s_sz, true);
                    let prog = line.syllable_progress(si, pos_ms);
                    if !found_active {
                        if prog >= 1.0 {
                            sung_x += w;
                        } else if prog > 0.0 {
                            sung_x += w * prog;
                            found_active = true;
                        } else {
                            found_active = true;
                        }
                    }
                    total_w += w;
                }

                let start_x = if total_w <= view_w {
                    // Center nicely when the whole line fits!
                    clip_l + (view_w - total_w) * 0.5
                } else {
                    // Keep active glowing word smoothly around 42% of the viewport
                    let max_pan = (total_w - view_w).max(0.0);
                    let pan = (sung_x - view_w * 0.42).clamp(0.0, max_pan);
                    clip_l - pan
                };

                let mut pen_x = start_x;
                for (si, syl) in line.syllables.iter().enumerate() {
                    let s_sz = if syl.is_background { sz * 0.85 } else { sz };
                    let prog = line.syllable_progress(si, pos_ms);
                    let (completed, active_ch, upcoming, frac) = split_syllable_chars(&syl.text, prog);
                    let bg_dim = if syl.is_background { 0.78 } else { 1.0 };
                    let base_lit = if syl.is_background { palette.tertiary.lerp(white, 0.25) } else { lit_core };
                    let base_glow = if syl.is_background { palette.tertiary } else { glow_tint };

                    for ch in completed.chars() {
                        pen_x += fonts.draw_glowing_char_xy(
                            canvas, ch, pen_x, base_y - 1.2, s_sz, true,
                            base_lit, opacity * bg_dim, base_glow, 0.34 * glow_mult * opacity * bg_dim,
                            clip_l, clip_r, 18.0,
                        );
                    }
                    if let Some(ch) = active_ch {
                        let smooth_f = frac * frac * (3.0 - 2.0 * frac);
                        let active_col = if smooth_f < 0.5 {
                            palette.on_surface_variant.lerp(palette.primary, smooth_f * 2.0)
                        } else {
                            palette.primary.lerp(base_lit, (smooth_f - 0.5) * 2.0)
                        };
                        let peak_glow = (0.35 + 0.60 * (smooth_f * std::f32::consts::PI).sin().max(smooth_f * 0.7))
                            * glow_mult * opacity * bg_dim;
                        pen_x += fonts.draw_glowing_char_xy(
                            canvas, ch, pen_x, base_y - 2.0 * smooth_f, s_sz, true,
                            active_col, (0.45 + 0.55 * smooth_f) * opacity * bg_dim, base_glow, peak_glow,
                            clip_l, clip_r, 18.0,
                        );
                    }
                    for ch in upcoming.chars() {
                        pen_x += fonts.draw_glowing_char_xy(
                            canvas, ch, pen_x, base_y, s_sz, true,
                            palette.on_surface_variant, opacity * 0.40 * bg_dim, transparent, 0.0,
                            clip_l, clip_r, 18.0,
                        );
                    }
                }
            } else {
                // Line-only LRC glowing text
                let total_w = fonts.measure_width(&line.text, sz, true);
                let mut pen_x = if total_w <= view_w {
                    clip_l + (view_w - total_w) * 0.5
                } else {
                    clip_l
                };
                for ch in line.text.chars() {
                    pen_x += fonts.draw_glowing_char_xy(
                        canvas, ch, pen_x, base_y - 0.8, sz, true,
                        lit_core, opacity, glow_tint, 0.40 * glow_mult * opacity,
                        clip_l, clip_r, 18.0,
                    );
                }
            }
        }
        LyricsStatus::Loading => {
            fonts.draw_text(canvas, "Syncing lyrics…", clip_l, pill.y, view_w, pill.h, font_size::SMALLER, false, palette.on_surface_variant, opacity * 0.85, 0.5);
        }
        _ => {
            let fallback = format!("{} — {}", sys.dash.media_title, sys.dash.media_artist);
            fonts.draw_text(canvas, &fallback, clip_l, pill.y, view_w, pill.h, font_size::SMALLER, true, palette.on_surface, opacity * 0.9, 0.5);
        }
    }

    // Inline media controls on hover (`[⏮] [⏯] [⏭]`)
    if show_controls {
        let btn_a = opacity * ((hover_t - 0.35) / 0.65).clamp(0.0, 1.0);
        let ctrl_x0 = pill.x + pill.w - 8.0 - (smart_btn_s * 3.0 + gap * 2.0);
        let btns = [
            (InteractiveId::MediaPrev, Icon::SkipPrev, false),
            (
                InteractiveId::MediaPlayPause,
                if sys.dash.media_playing { Icon::Pause } else { Icon::Play },
                true,
            ),
            (InteractiveId::MediaNext, Icon::SkipNext, false),
        ];
        for (i, (id, icon, primary_bg)) in btns.iter().enumerate() {
            let bx = ctrl_x0 + i as f32 * (smart_btn_s + gap);
            let br = Rect { x: bx, y: cy - smart_btn_s * 0.5, w: smart_btn_s, h: smart_btn_s };
            register_hit(island, *id, br, smart_btn_s * 0.5);
            let bg = if *primary_bg { palette.primary } else { palette.surface_container_high };
            let fg = if *primary_bg { palette.on_primary } else { palette.on_surface };
            draw_sdf_rect(canvas, br.x, br.y, br.w, br.h, [smart_btn_s * 0.5; 4], bg, transparent, 0.0, btn_a);
            draw_state_layer_hover(canvas, island, *id, br, smart_btn_s * 0.5, fg, btn_a);
            draw_icon(canvas, *icon, br.x + smart_btn_s * 0.5, cy, 13.0, fg, btn_a, *primary_bg);
        }
    }
}

fn draw_ios_expanded_hub(
    canvas: &mut Canvas<'_>,
    pill: Rect,
    island: &mut IslandState,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    cava: &mut CavaEngine,
    lyrics: &LyricsProvider,
    shelf: &FileShelf,
    timer: &FocusTimer,
    ov: &OverviewBackend,
    opacity: f32,
    elapsed_sec: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let pad = 14.0_f32;
    let header_h = 34.0_f32;
    let header_y = pill.y + 12.0;

    let active_tab = if island.drag_over_active {
        IosTab::Shelf
    } else {
        island.ios_tab
    };

    // Top compact pill switcher bar: [Media] [Perf] [Shelf] [Tools] [WS] ... [Settings] [Full Dash]
    let tabs = [
        (IosTab::Media, Icon::QueueMusic, "Media".to_string()),
        (IosTab::Performance, Icon::Speed, "Perf".to_string()),
        (
            IosTab::Shelf,
            Icon::Folder,
            if shelf.is_empty() {
                "Shelf".into()
            } else {
                format!("Shelf({})", shelf.len())
            },
        ),
        (
            IosTab::Tools,
            Icon::Timer,
            if timer.running {
                timer.formatted()
            } else {
                "Tools".into()
            },
        ),
        (IosTab::Overview, Icon::Grid, "WS".to_string()),
    ];

    let mut cx = pill.x + pad;
    let max_tabs_x = pill.x + pill.w - pad - header_h * 2.0 - 16.0;
    for (tab_id, icon, label) in tabs {
        let is_act = active_tab == tab_id;
        let compact_tab = false; // Consistent icon + full label across every tab!
        let tw = if compact_tab {
            header_h + 2.0
        } else {
            (fonts.measure_width(&label, font_size::SMALL, is_act) + 34.0).max(60.0)
        };
        if cx + tw > max_tabs_x + 4.0 {
            continue;
        }
        let tr = Rect {
            x: cx,
            y: header_y,
            w: tw,
            h: header_h,
        };
        let hit_id = InteractiveId::IosSwitchTab(tab_id);
        register_hit(island, hit_id, tr, header_h * 0.5);

        draw_sdf_rect(
            canvas,
            tr.x,
            tr.y,
            tr.w,
            tr.h,
            [header_h * 0.5; 4],
            if is_act {
                palette.primary
            } else {
                palette.surface_container_high
            },
            transparent,
            0.0,
            opacity,
        );
        draw_state_layer_hover(canvas, island, hit_id, tr, header_h * 0.5, palette.on_surface, opacity);
        let fg = if is_act {
            palette.on_primary
        } else {
            palette.on_surface_variant
        };
        if compact_tab {
            draw_icon(canvas, icon, tr.x + tr.w * 0.5, tr.y + tr.h * 0.5, 14.0, fg, opacity, is_act);
        } else {
            draw_icon(canvas, icon, tr.x + 15.0, tr.y + tr.h * 0.5, 13.5, fg, opacity, is_act);
            fonts.draw_text(
                canvas,
                &label,
                tr.x + 25.0,
                tr.y,
                tr.w - 31.0,
                tr.h,
                font_size::SMALL,
                is_act,
                fg,
                opacity,
                0.0,
            );
        }
        cx += tw + 6.0;
    }

    // Right-aligned buttons: [⚙ Settings] + [⤢ Full Caelestia Dash]
    let btn_s = header_h;
    let dash_btn = Rect {
        x: pill.x + pill.w - pad - btn_s,
        y: header_y,
        w: btn_s,
        h: btn_s,
    };
    let gear_btn = Rect {
        x: dash_btn.x - 8.0 - btn_s,
        y: header_y,
        w: btn_s,
        h: btn_s,
    };

    // Subtle version badge pill (`vX.Y.Z`) to the left of Settings gear when space allows
    let ver_str = concat!("v", env!("CARGO_PKG_VERSION"));
    let ver_w = (fonts.measure_width(ver_str, 10.0, true) + 16.0).max(48.0);
    if gear_btn.x - cx > ver_w + 14.0 {
        let vr = Rect {
            x: gear_btn.x - 8.0 - ver_w,
            y: header_y + 3.0,
            w: ver_w,
            h: header_h - 6.0,
        };
        draw_sdf_rect(
            canvas,
            vr.x,
            vr.y,
            vr.w,
            vr.h,
            [vr.h * 0.5; 4],
            palette.surface_container_high.with_alpha(0.75),
            palette.outline_variant.with_alpha(0.30),
            1.0,
            opacity,
        );
        fonts.draw_text(
            canvas,
            ver_str,
            vr.x,
            vr.y,
            vr.w,
            vr.h,
            10.0,
            true,
            palette.on_surface_variant,
            opacity * 0.9,
            0.5,
        );
    }

    register_hit(island, InteractiveId::IosSwitchTab(IosTab::Settings), gear_btn, btn_s * 0.5);
    register_hit(island, InteractiveId::SwitchMode(IslandMode::Caelestia), dash_btn, btn_s * 0.5);

    let gear_act = active_tab == IosTab::Settings;
    draw_sdf_rect(
        canvas,
        gear_btn.x,
        gear_btn.y,
        gear_btn.w,
        gear_btn.h,
        [btn_s * 0.5; 4],
        if gear_act {
            palette.primary
        } else {
            palette.surface_container_high
        },
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::IosSwitchTab(IosTab::Settings), gear_btn, btn_s * 0.5, palette.primary, opacity);
    draw_icon(
        canvas,
        Icon::Settings,
        gear_btn.x + btn_s * 0.5,
        gear_btn.y + btn_s * 0.5,
        16.0,
        if gear_act { palette.on_primary } else { palette.on_surface_variant },
        opacity,
        gear_act,
    );

    draw_sdf_rect(
        canvas,
        dash_btn.x,
        dash_btn.y,
        dash_btn.w,
        dash_btn.h,
        [btn_s * 0.5; 4],
        palette.surface_container_high,
        transparent,
        0.0,
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::SwitchMode(IslandMode::Caelestia), dash_btn, btn_s * 0.5, palette.on_surface, opacity);
    draw_icon(
        canvas,
        Icon::Expand,
        dash_btn.x + btn_s * 0.5,
        dash_btn.y + btn_s * 0.5,
        15.0,
        palette.on_surface_variant,
        opacity,
        false,
    );

    // Body region below pill header
    let body = Rect {
        x: pill.x + pad,
        y: header_y + header_h + 12.0,
        w: pill.w - pad * 2.0,
        h: (pill.y + pill.h - pad - (header_y + header_h + 12.0)).max(80.0),
    };

    match active_tab {
        IosTab::Media => draw_ios_media_and_lyrics(
            canvas,
            island,
            body,
            palette,
            cfg,
            fonts,
            sys,
            assets,
            cava,
            lyrics,
            opacity,
            elapsed_sec,
        ),
        IosTab::Overview => draw_ios_workspace_overview(canvas, island, body, palette, fonts, ov, opacity),
        IosTab::Performance => draw_performance_in_rect(canvas, body, palette, cfg, fonts, sys, opacity),
        IosTab::Shelf => draw_shelf_panel(canvas, island, body, palette, fonts, shelf, opacity),
        IosTab::Tools => {
            draw_tools_panel(canvas, island, body, palette, fonts, sys, timer, opacity)
        }
        IosTab::Settings => {
            draw_settings_panel(canvas, island, body, palette, cfg, fonts, sys, opacity)
        }
    }
}

/// Expanded iOS Media View: Left compact cover + mini Cava bars + wavy seekbar + controls;
/// Right FULL RustWave multi-line character-synced glowing lyrics stage!
#[allow(clippy::too_many_arguments)]
fn draw_ios_media_and_lyrics(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    body: Rect,
    palette: &Palette,
    _cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    assets: &MediaAssets,
    cava: &mut CavaEngine,
    lyrics: &LyricsProvider,
    opacity: f32,
    elapsed_sec: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let gap = 14.0;
    let left_w = 248.0_f32;
    let right_w = (body.w - left_w - gap).max(200.0);

    // Left mini player card
    let left_r = Rect {
        x: body.x,
        y: body.y,
        w: left_w,
        h: body.h,
    };
    draw_sdf_rect(
        canvas,
        left_r.x,
        left_r.y,
        left_r.w,
        left_r.h,
        [rounding::EXTRA_LARGE; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let pad = 14.0;
    let art_s = 74.0;
    let art_cx = left_r.x + pad + art_s * 0.5;
    let art_cy = left_r.y + pad + art_s * 0.5;
    let phys_art = (art_s * canvas.scale as f32).round().max(16.0) as u32;
    let r_tenths = ((18.0 * _cfg.round_scale() * canvas.scale as f32) * 10.0).round() as u32;
    if let Some(sprite) = assets.baked_cover(phys_art, BakedMaskKind::RoundedRect { radius_tenths: r_tenths }) {
        canvas.blit_baked_sprite(&sprite, art_cx, art_cy, opacity);
    } else {
        draw_sdf_rect(
            canvas,
            left_r.x + pad,
            left_r.y + pad,
            art_s,
            art_s,
            [18.0; 4],
            palette.primary_container,
            transparent,
            0.0,
            opacity,
        );
        draw_icon(canvas, Icon::QueueMusic, art_cx, art_cy, 28.0, palette.on_primary_container, opacity, true);
    }

    let meta_x = left_r.x + pad + art_s + 12.0;
    let meta_w = (left_r.x + left_r.w - meta_x - pad).max(60.0);
    fonts.draw_text(canvas, &sys.dash.media_title, meta_x, left_r.y + pad + 4.0, meta_w, 22.0, font_size::LARGER, true, palette.on_surface, opacity, 0.0);
    fonts.draw_text(canvas, &sys.dash.media_artist, meta_x, left_r.y + pad + 26.0, meta_w, 18.0, font_size::SMALLER, false, palette.on_surface_variant, opacity, 0.0);

    // Mini 16-bar Cava spectrum ribbon under artist
    let bars = cava.sample_bars();
    let eq_y = left_r.y + pad + 56.0;
    let bar_count = 16usize;
    let step = meta_w / bar_count as f32;
    for i in 0..bar_count {
        let sample = bars[(i * CAVA_BARS) / bar_count];
        let v = if !sys.dash.media_playing {
            0.12
        } else if _cfg.appearance.low_profile {
            0.22 + 0.30 * (((i as f32) * 1.1).sin() * 0.5 + 0.5)
        } else {
            sample.max(0.14 + 0.12 * ((elapsed_sec * 5.0 + i as f32 * 0.6).sin() * 0.5 + 0.5))
        };
        let bh = (18.0 * v).clamp(3.0, 18.0);
        let col = palette.primary.lerp(palette.tertiary, i as f32 / bar_count as f32);
        draw_sdf_rect(
            canvas,
            meta_x + i as f32 * step,
            eq_y + (18.0 - bh),
            (step - 2.0).max(2.0),
            bh,
            [1.5; 4],
            col,
            transparent,
            0.0,
            opacity * 0.9,
        );
    }

    // Wavy seekbar
    let pos_sec = sys.dash.live_media_pos_sec();
    let pos_ms = (pos_sec * 1000.0).round() as i64;
    let len_sec = sys.dash.media_len_sec;
    let progress = sys.dash.live_media_progress();

    let seek_y = left_r.y + pad + art_s + 28.0;
    let slider_x = left_r.x + pad;
    let slider_w = left_r.w - pad * 2.0;
    let seek_hit = Rect { x: slider_x, y: seek_y - 12.0, w: slider_w, h: 24.0 };
    register_hit(island, InteractiveId::SliderMediaSeek, seek_hit, 12.0);

    let knob_x = slider_x + slider_w * progress;
    draw_sdf_rect(canvas, knob_x + 3.0, seek_y - 1.8, (slider_x + slider_w - knob_x - 3.0).max(0.0), 3.6, [1.8; 4], palette.surface_container_highest, transparent, 0.0, opacity);
    canvas.draw_wavy_line(
        slider_x,
        seek_y,
        (knob_x - slider_x).max(0.0),
        3.2,
        if sys.dash.media_playing && !_cfg.appearance.low_profile { 2.6 } else { 0.0 },
        18.0,
        elapsed_sec * 4.5,
        palette.primary,
        opacity,
    );
    draw_sdf_rect(canvas, knob_x - 2.0, seek_y - 8.0, 4.0, 16.0, [2.0; 4], palette.primary, transparent, 0.0, opacity);

    fonts.draw_text(canvas, &format_mmss(pos_sec), slider_x, seek_y + 10.0, 50.0, 14.0, 10.5, false, palette.on_surface_variant, opacity, 0.0);
    fonts.draw_text(canvas, &format_mmss(len_sec), slider_x + slider_w - 50.0, seek_y + 10.0, 50.0, 14.0, 10.5, false, palette.on_surface_variant, opacity, 1.0);

    // Transport buttons row
    let ctrl_y = left_r.y + left_r.h - pad - 42.0;
    let ctrl_cx = left_r.x + left_r.w * 0.5;
    let play_w = 72.0;
    let play_h = 42.0;
    let side_s = 38.0;

    let play_r = Rect { x: ctrl_cx - play_w * 0.5, y: ctrl_y, w: play_w, h: play_h };
    let prev_r = Rect { x: play_r.x - 10.0 - side_s, y: ctrl_y + 2.0, w: side_s, h: side_s };
    let next_r = Rect { x: play_r.x + play_w + 10.0, y: ctrl_y + 2.0, w: side_s, h: side_s };

    register_hit(island, InteractiveId::MediaPrev, prev_r, side_s * 0.5);
    register_hit(island, InteractiveId::MediaPlayPause, play_r, play_h * 0.5);
    register_hit(island, InteractiveId::MediaNext, next_r, side_s * 0.5);

    draw_sdf_rect(canvas, prev_r.x, prev_r.y, prev_r.w, prev_r.h, [side_s * 0.5; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::MediaPrev, prev_r, side_s * 0.5, palette.on_surface, opacity);
    draw_icon(canvas, Icon::SkipPrev, prev_r.x + side_s * 0.5, prev_r.y + side_s * 0.5, 16.0, palette.on_surface, opacity, true);

    draw_sdf_rect(canvas, play_r.x, play_r.y, play_r.w, play_r.h, [play_h * 0.5; 4], palette.primary, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::MediaPlayPause, play_r, play_h * 0.5, palette.on_primary, opacity);
    draw_icon(canvas, if sys.dash.media_playing { Icon::Pause } else { Icon::Play }, play_r.x + play_w * 0.5, play_r.y + play_h * 0.5, 20.0, palette.on_primary, opacity, true);

    draw_sdf_rect(canvas, next_r.x, next_r.y, next_r.w, next_r.h, [side_s * 0.5; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::MediaNext, next_r, side_s * 0.5, palette.on_surface, opacity);
    draw_icon(canvas, Icon::SkipNext, next_r.x + side_s * 0.5, next_r.y + side_s * 0.5, 16.0, palette.on_surface, opacity, true);

    // Right: Full Glowing Character-Synced Multi-Line Lyrics Stage!
    let lyrics_r = Rect {
        x: body.x + left_w + gap,
        y: body.y,
        w: right_w,
        h: body.h,
    };
    draw_glowing_lyrics_stage(
        canvas,
        island,
        lyrics_r,
        palette,
        fonts,
        lyrics,
        pos_ms,
        progress,
        opacity,
        elapsed_sec,
        _cfg.appearance.low_profile,
    );
}

// =============================================================================
// Session Drag & Drop File Shelf (`src/shelf.rs`)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_shelf_panel(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    body: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    shelf: &FileShelf,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let action_h = 34.0;
    let list_r = Rect {
        x: body.x,
        y: body.y,
        w: body.w,
        h: (body.h - action_h - 10.0).max(90.0),
    };

    // Main Dropzone Card
    let drop_border = if island.drag_over_active {
        palette.primary
    } else {
        palette.outline_variant.with_alpha(0.35)
    };
    let drop_bg = if island.drag_over_active {
        palette.primary_container.with_alpha(0.35)
    } else {
        palette.surface_container
    };
    draw_sdf_rect(
        canvas,
        list_r.x,
        list_r.y,
        list_r.w,
        list_r.h,
        [rounding::EXTRA_LARGE; 4],
        drop_bg,
        drop_border,
        if island.drag_over_active { 2.0 } else { 1.0 },
        opacity,
    );

    if shelf.is_empty() {
        let cx = list_r.x + list_r.w * 0.5;
        let cy = list_r.y + list_r.h * 0.40;
        draw_icon(
            canvas,
            Icon::Folder,
            cx,
            cy,
            34.0,
            if island.drag_over_active {
                palette.primary
            } else {
                palette.on_surface_variant
            },
            opacity * 0.85,
            island.drag_over_active,
        );
        let headline = if island.drag_over_active {
            "Release to drop into Session Shelf"
        } else {
            "Drag & drop files here to hold for this session"
        };
        fonts.draw_text(
            canvas,
            headline,
            list_r.x + 16.0,
            cy + 24.0,
            list_r.w - 32.0,
            22.0,
            font_size::NORMAL,
            true,
            if island.drag_over_active {
                palette.primary
            } else {
                palette.on_surface
            },
            opacity,
            0.5,
        );
        fonts.draw_text(
            canvas,
            "Drag items back out to any app, or click + Clipboard below",
            list_r.x + 16.0,
            cy + 46.0,
            list_r.w - 32.0,
            18.0,
            font_size::SMALL,
            false,
            palette.on_surface_variant,
            opacity * 0.8,
            0.5,
        );
    } else {
        // Render held session files (scrollable when > max_rows, with drag-out, copy, and remove)
        let pad = 12.0;
        let row_h = 40.0;
        let row_gap = 6.0;
        let max_rows = ((list_r.h - pad * 2.0 + row_gap) / (row_h + row_gap)).floor().max(1.0) as usize;
        let total = shelf.items.len();
        let max_scroll = total.saturating_sub(max_rows);
        if island.shelf_scroll_offset > max_scroll {
            island.shelf_scroll_offset = max_scroll;
        }
        let start = island.shelf_scroll_offset;
        let show_count = (total - start).min(max_rows);
        let has_scroll = total > max_rows;
        let scroll_pad = if has_scroll { 10.0 } else { 0.0 };

        if has_scroll {
            let track_x = list_r.x + list_r.w - 8.0;
            let track_y = list_r.y + pad;
            let track_h = (list_r.h - pad * 2.0).max(20.0);
            draw_sdf_rect(canvas, track_x, track_y, 4.0, track_h, [2.0; 4], palette.surface_container_highest, transparent, 0.0, opacity * 0.7);
            let thumb_h = (track_h * (max_rows as f32 / total as f32)).clamp(18.0, track_h);
            let frac = if max_scroll > 0 { start as f32 / max_scroll as f32 } else { 0.0 };
            let thumb_y = track_y + frac * (track_h - thumb_h);
            draw_sdf_rect(canvas, track_x, thumb_y, 4.0, thumb_h, [2.0; 4], palette.primary, transparent, 0.0, opacity * 0.9);
        }

        for slot in 0..show_count {
            let i = start + slot;
            let item = &shelf.items[i];
            let ry = list_r.y + pad + slot as f32 * (row_h + row_gap);
            let row_r = Rect {
                x: list_r.x + pad,
                y: ry,
                w: list_r.w - pad * 2.0 - scroll_pad,
                h: row_h,
            };

            let del_r = Rect {
                x: row_r.x + row_r.w - 30.0,
                y: ry + 6.0,
                w: 28.0,
                h: 28.0,
            };
            let copy_r = Rect {
                x: del_r.x - 32.0,
                y: ry + 6.0,
                w: 28.0,
                h: 28.0,
            };
            let drag_r = Rect {
                x: row_r.x,
                y: row_r.y,
                w: (copy_r.x - row_r.x - 4.0).max(60.0),
                h: row_r.h,
            };

            register_hit(island, InteractiveId::ShelfItem(i), drag_r, rounding::MEDIUM);
            register_hit(island, InteractiveId::ShelfCopyItem(i), copy_r, 14.0);
            register_hit(island, InteractiveId::ShelfRemoveItem(i), del_r, 14.0);

            draw_sdf_rect(
                canvas,
                row_r.x,
                row_r.y,
                row_r.w,
                row_r.h,
                [rounding::MEDIUM; 4],
                palette.surface_container_high,
                transparent,
                0.0,
                opacity,
            );
            draw_state_layer_hover(canvas, island, InteractiveId::ShelfItem(i), drag_r, rounding::MEDIUM, palette.primary, opacity);

            // File type badge pill
            let badge_w = 46.0;
            draw_sdf_rect(
                canvas,
                row_r.x + 8.0,
                ry + 9.0,
                badge_w,
                22.0,
                [11.0; 4],
                if item.is_dir {
                    palette.secondary_container
                } else {
                    palette.primary_container
                },
                transparent,
                0.0,
                opacity,
            );
            fonts.draw_text(
                canvas,
                &item.ext_badge,
                row_r.x + 8.0,
                ry + 9.0,
                badge_w,
                22.0,
                10.0,
                true,
                palette.on_primary_container,
                opacity,
                0.5,
            );

            // Filename + Size
            let name_x = row_r.x + 62.0;
            let size_w = 56.0;
            let name_w = (copy_r.x - name_x - size_w - 8.0).max(60.0);
            fonts.draw_text(
                canvas,
                &item.display_name,
                name_x,
                ry,
                name_w,
                row_h,
                font_size::SMALLER,
                true,
                palette.on_surface,
                opacity,
                0.0,
            );
            fonts.draw_text(
                canvas,
                &item.size_label,
                copy_r.x - size_w - 6.0,
                ry,
                size_w,
                row_h,
                font_size::SMALL,
                false,
                palette.on_surface_variant,
                opacity,
                1.0,
            );

            // Copy & Delete icon buttons
            draw_state_layer_hover(canvas, island, InteractiveId::ShelfCopyItem(i), copy_r, 14.0, palette.on_surface, opacity);
            draw_icon(canvas, Icon::Copy, copy_r.x + 14.0, copy_r.y + 14.0, 14.0, palette.on_surface_variant, opacity, false);

            draw_state_layer_hover(canvas, island, InteractiveId::ShelfRemoveItem(i), del_r, 14.0, palette.error, opacity);
            draw_icon(canvas, Icon::Trash, del_r.x + 14.0, del_r.y + 14.0, 14.0, palette.error, opacity, false);
        }
    }

    // Bottom Action Bar: [+ Clipboard] [Copy All] [Clear] + status hint
    let bar_y = list_r.y + list_r.h + 10.0;
    let paste_r = Rect { x: body.x, y: bar_y, w: 128.0, h: action_h };
    let copy_all_r = Rect { x: paste_r.x + paste_r.w + 8.0, y: bar_y, w: 96.0, h: action_h };
    let clear_r = Rect { x: copy_all_r.x + copy_all_r.w + 8.0, y: bar_y, w: 74.0, h: action_h };

    register_hit(island, InteractiveId::ShelfPasteClipboard, paste_r, action_h * 0.5);
    register_hit(island, InteractiveId::ShelfCopyAll, copy_all_r, action_h * 0.5);
    register_hit(island, InteractiveId::ShelfClear, clear_r, action_h * 0.5);

    draw_sdf_rect(canvas, paste_r.x, paste_r.y, paste_r.w, paste_r.h, [action_h * 0.5; 4], palette.primary_container, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::ShelfPasteClipboard, paste_r, action_h * 0.5, palette.primary, opacity);
    draw_icon(canvas, Icon::Plus, paste_r.x + 17.0, bar_y + action_h * 0.5, 13.0, palette.on_primary_container, opacity, false);
    fonts.draw_text(canvas, "Clipboard", paste_r.x + 28.0, bar_y, paste_r.w - 34.0, action_h, font_size::SMALLER, true, palette.on_primary_container, opacity, 0.0);

    draw_sdf_rect(canvas, copy_all_r.x, copy_all_r.y, copy_all_r.w, copy_all_r.h, [action_h * 0.5; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::ShelfCopyAll, copy_all_r, action_h * 0.5, palette.on_surface, opacity);
    fonts.draw_text(canvas, "Copy All", copy_all_r.x, bar_y, copy_all_r.w, action_h, font_size::SMALLER, true, palette.on_surface, opacity, 0.5);

    draw_sdf_rect(canvas, clear_r.x, clear_r.y, clear_r.w, clear_r.h, [action_h * 0.5; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::ShelfClear, clear_r, action_h * 0.5, palette.error, opacity);
    fonts.draw_text(canvas, "Clear", clear_r.x, bar_y, clear_r.w, action_h, font_size::SMALLER, false, palette.error, opacity, 0.5);

    let hint_x = clear_r.x + clear_r.w + 10.0;
    let hint_w = (body.x + body.w - hint_x).max(40.0);
    let hint = shelf
        .status_hint
        .as_deref()
        .unwrap_or("Drag any item out to drop");
    fonts.draw_text(canvas, hint, hint_x, bar_y, hint_w, action_h, font_size::SMALL, false, palette.on_surface_variant, opacity * 0.85, 1.0);
}

// =============================================================================
// Dynamic Island Utilities & Pomodoro Timer Panel
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_tools_panel(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    body: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    timer: &FocusTimer,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let gap = 12.0;
    let left_w = 226.0;
    let right_w = (body.w - left_w - gap).max(200.0);

    // Left: Pomodoro / Focus Timer Card
    let timer_r = Rect {
        x: body.x,
        y: body.y,
        w: left_w,
        h: body.h,
    };
    draw_sdf_rect(
        canvas,
        timer_r.x,
        timer_r.y,
        timer_r.w,
        timer_r.h,
        [rounding::EXTRA_LARGE; 4],
        palette.surface_container,
        transparent,
        0.0,
        opacity,
    );

    let cx = timer_r.x + timer_r.w * 0.5;
    let ring_cy = timer_r.y + 68.0;
    let ring_r = 46.0;
    canvas.draw_circle_ring(cx, ring_cy, ring_r, 6.0, palette.surface_container_highest, opacity);
    if timer.progress() > 0.005 {
        canvas.draw_arc_ring(
            cx,
            ring_cy,
            ring_r,
            6.0,
            -90.0,
            -90.0 + 360.0 * timer.progress(),
            if timer.finished { palette.tertiary } else { palette.primary },
            opacity,
        );
    }
    fonts.draw_text(
        canvas,
        &timer.formatted(),
        cx - 44.0,
        ring_cy - 14.0,
        88.0,
        28.0,
        20.0,
        true,
        palette.on_surface,
        opacity,
        0.5,
    );

    // Preset chips: 5m | 15m | 25m | 45m
    let presets = [5u64, 15, 25, 45];
    let py = timer_r.y + 130.0;
    let pw = (timer_r.w - 28.0 - 18.0) / 4.0;
    for (i, &mins) in presets.iter().enumerate() {
        let pr = Rect {
            x: timer_r.x + 14.0 + i as f32 * (pw + 6.0),
            y: py,
            w: pw,
            h: 26.0,
        };
        let hit_id = InteractiveId::TimerPreset(mins);
        register_hit(island, hit_id, pr, 13.0);
        let is_sel = timer.total.as_secs() == mins * 60;
        draw_sdf_rect(
            canvas,
            pr.x,
            pr.y,
            pr.w,
            pr.h,
            [13.0; 4],
            if is_sel { palette.secondary_container } else { palette.surface_container_high },
            transparent,
            0.0,
            opacity,
        );
        draw_state_layer_hover(canvas, island, hit_id, pr, 13.0, palette.primary, opacity);
        fonts.draw_text(canvas, &format!("{mins}m"), pr.x, pr.y, pr.w, pr.h, 11.0, is_sel, palette.on_surface, opacity, 0.5);
    }

    // Start/Pause + Reset buttons
    let by = timer_r.y + timer_r.h - 48.0;
    let start_r = Rect { x: timer_r.x + 14.0, y: by, w: timer_r.w - 94.0, h: 34.0 };
    let reset_r = Rect { x: start_r.x + start_r.w + 8.0, y: by, w: 58.0, h: 34.0 };
    register_hit(island, InteractiveId::TimerToggle, start_r, 17.0);
    register_hit(island, InteractiveId::TimerReset, reset_r, 17.0);

    draw_sdf_rect(canvas, start_r.x, start_r.y, start_r.w, start_r.h, [17.0; 4], palette.primary, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::TimerToggle, start_r, 17.0, palette.on_primary, opacity);
    fonts.draw_text(
        canvas,
        if timer.running { "Pause" } else { "Start" },
        start_r.x,
        start_r.y,
        start_r.w,
        start_r.h,
        font_size::SMALLER,
        true,
        palette.on_primary,
        opacity,
        0.5,
    );

    draw_sdf_rect(canvas, reset_r.x, reset_r.y, reset_r.w, reset_r.h, [17.0; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::TimerReset, reset_r, 17.0, palette.on_surface, opacity);
    fonts.draw_text(canvas, "Reset", reset_r.x, reset_r.y, reset_r.w, reset_r.h, font_size::SMALLER, false, palette.on_surface_variant, opacity, 0.5);

    // Right: Quick Capture & Toggles + Volume/Brightness Sliders
    let rx = body.x + left_w + gap;

    // Row 1: 4 Quick Actions (Screenshot, Color Picker, Record, Keep Awake)
    let act_h = 56.0;
    let act_w = (right_w - 24.0) / 4.0;
    let actions = [
        (InteractiveId::ToolScreenshot, Icon::Camera, "Capture", false),
        (InteractiveId::ToolColorPicker, Icon::Pipette, "Color", false),
        (InteractiveId::ToggleRecord, Icon::ScreenRecord, if sys.utils.recording { "Stop" } else { "Rec" }, sys.utils.recording),
        (InteractiveId::ToggleIdleInhibit, Icon::Coffee, "Awake", sys.utils.idle_inhibit),
    ];
    for (i, (id, icon, lbl, active)) in actions.iter().enumerate() {
        let ar = Rect {
            x: rx + i as f32 * (act_w + 8.0),
            y: body.y,
            w: act_w,
            h: act_h,
        };
        register_hit(island, *id, ar, rounding::LARGE);
        let bg = if *active {
            if *id == InteractiveId::ToggleRecord { palette.error } else { palette.primary }
        } else {
            palette.surface_container
        };
        let fg = if *active { palette.on_primary } else { palette.on_surface };
        draw_sdf_rect(canvas, ar.x, ar.y, ar.w, ar.h, [rounding::LARGE; 4], bg, transparent, 0.0, opacity);
        draw_state_layer_hover(canvas, island, *id, ar, rounding::LARGE, fg, opacity);
        draw_icon(canvas, *icon, ar.x + ar.w * 0.5, ar.y + 20.0, 18.0, fg, opacity, *active);
        fonts.draw_text(canvas, lbl, ar.x, ar.y + 34.0, ar.w, 16.0, 10.5, *active, fg, opacity, 0.5);
    }

    // Row 2: 4 Connectivity/Audio toggles (Wi-Fi, Bluetooth, Mic, DND)
    let row2_y = body.y + act_h + 10.0;
    let row2_h = 44.0;
    let toggles = [
        (InteractiveId::ToggleWifi, Icon::Wifi, sys.utils.wifi_enabled),
        (InteractiveId::ToggleBluetooth, Icon::Bluetooth, sys.utils.bluetooth_enabled),
        (InteractiveId::ToggleMic, if sys.utils.mic_muted { Icon::MicOff } else { Icon::Mic }, !sys.utils.mic_muted),
        (InteractiveId::ToggleDnd, Icon::Dnd, sys.utils.dnd),
    ];
    for (i, (id, icon, active)) in toggles.iter().enumerate() {
        let tr = Rect {
            x: rx + i as f32 * (act_w + 8.0),
            y: row2_y,
            w: act_w,
            h: row2_h,
        };
        let rad = if *active { row2_h * 0.5 } else { rounding::LARGE };
        register_hit(island, *id, tr, rad);
        draw_sdf_rect(
            canvas,
            tr.x,
            tr.y,
            tr.w,
            tr.h,
            [rad; 4],
            if *active { palette.secondary_container } else { palette.surface_container },
            transparent,
            0.0,
            opacity,
        );
        draw_state_layer_hover(canvas, island, *id, tr, rad, palette.primary, opacity);
        draw_icon(
            canvas,
            *icon,
            tr.x + tr.w * 0.5,
            tr.y + tr.h * 0.5,
            18.0,
            if *active { palette.primary } else { palette.on_surface_variant },
            opacity,
            *active,
        );
    }

    // Row 3 & 4: Volume & Brightness FilledSliders
    let s1_y = row2_y + row2_h + 12.0;
    let s_h = 40.0;
    let vol_r = Rect { x: rx, y: s1_y, w: right_w, h: s_h };
    let bri_r = Rect { x: rx, y: s1_y + s_h + 10.0, w: right_w, h: s_h };

    register_hit(island, InteractiveId::SliderVolume, vol_r, s_h * 0.5);
    register_hit(island, InteractiveId::SliderBrightness, bri_r, s_h * 0.5);

    draw_filled_slider(
        canvas,
        vol_r,
        if sys.utils.volume_muted { 0.0 } else { sys.utils.volume_pct },
        Icon::VolumeUp,
        &format!("{}%", if sys.utils.volume_muted { 0 } else { (sys.utils.volume_pct * 100.0).round() as u32 }),
        palette,
        fonts,
        opacity,
    );
    draw_filled_slider(
        canvas,
        bri_r,
        sys.utils.brightness_pct,
        Icon::Brightness,
        &format!("{}%", (sys.utils.brightness_pct * 100.0).round() as u32),
        palette,
        fonts,
        opacity,
    );
}

// =============================================================================
// Live In-Island Settings Panel (Transparency, Mode Switch, Glass Cards, Clock, Theme Sync)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_settings_panel(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    body: Rect,
    palette: &Palette,
    cfg: &Config,
    fonts: &mut FontEngine,
    sys: &SystemBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let gap = 10.0;
    let col_w = (body.w - gap * 2.0) / 3.0;
    let c1 = Rect { x: body.x, y: body.y, w: col_w, h: body.h };
    let c2 = Rect { x: body.x + col_w + gap, y: body.y, w: col_w, h: body.h };
    let c3 = Rect { x: body.x + (col_w + gap) * 2.0, y: body.y, w: col_w, h: body.h };

    for card in [c1, c2, c3] {
        draw_sdf_rect(
            canvas,
            card.x,
            card.y,
            card.w,
            card.h,
            [rounding::LARGE; 4],
            palette.surface_container,
            palette.outline_variant.with_alpha(0.24),
            1.0,
            opacity,
        );
    }

    let pad = 12.0;

    // =========================================================================
    // COLUMN 1: APPEARANCE (Mode, Opacity, Rounding, Top Offset, Sync Noctalia)
    // =========================================================================
    let x1 = c1.x + pad;
    let w1 = c1.w - pad * 2.0;
    let mut y = c1.y + 12.0;

    fonts.draw_text(canvas, "APPEARANCE", x1, y, w1, 16.0, 10.0, true, palette.primary, opacity, 0.0);
    y += 22.0;

    let half_w = (w1 - 6.0) * 0.5;
    let ios_btn = Rect { x: x1, y, w: half_w, h: 30.0 };
    let cae_btn = Rect { x: x1 + half_w + 6.0, y, w: half_w, h: 30.0 };
    register_hit(island, InteractiveId::SwitchMode(IslandMode::DynamicIsland), ios_btn, 15.0);
    register_hit(island, InteractiveId::SwitchMode(IslandMode::Caelestia), cae_btn, 15.0);
    for (mode, r, lbl) in [
        (IslandMode::DynamicIsland, ios_btn, "iOS Island"),
        (IslandMode::Caelestia, cae_btn, "Caelestia"),
    ] {
        let act = cfg.mode.style == mode;
        draw_sdf_rect(canvas, r.x, r.y, r.w, r.h, [15.0; 4], if act { palette.primary } else { palette.surface_container_high }, transparent, 0.0, opacity);
        draw_state_layer_hover(canvas, island, InteractiveId::SwitchMode(mode), r, 15.0, palette.on_surface, opacity);
        fonts.draw_text(canvas, lbl, r.x, r.y, r.w, r.h, 11.0, act, if act { palette.on_primary } else { palette.on_surface }, opacity, 0.5);
    }
    y += 40.0;

    // Transparency slider + quick presets
    let op_pct = (cfg.appearance.opacity * 100.0).round() as u8;
    fonts.draw_text(canvas, "Opacity", x1, y, w1 * 0.6, 16.0, 11.0, false, palette.on_surface, opacity, 0.0);
    fonts.draw_text(canvas, &format!("{op_pct}%"), x1 + w1 * 0.6, y, w1 * 0.4, 16.0, 11.0, true, palette.primary, opacity, 1.0);
    y += 18.0;
    let op_slider = Rect { x: x1, y, w: w1, h: 20.0 };
    register_hit(island, InteractiveId::SliderOpacity, op_slider, 10.0);
    draw_settings_slider(canvas, op_slider, ((cfg.appearance.opacity - 0.15) / 0.85).clamp(0.0, 1.0), palette, opacity);
    y += 24.0;

    let presets: [u8; 4] = [50, 65, 85, 100];
    let pw = (w1 - 12.0) / 4.0;
    for (i, &p) in presets.iter().enumerate() {
        let pr = Rect { x: x1 + i as f32 * (pw + 4.0), y, w: pw, h: 22.0 };
        let pid = InteractiveId::OpacityPreset(p);
        register_hit(island, pid, pr, 11.0);
        let sel = (op_pct as i16 - p as i16).abs() <= 2;
        draw_sdf_rect(canvas, pr.x, pr.y, pr.w, pr.h, [11.0; 4], if sel { palette.primary_container } else { palette.surface_container_high }, transparent, 0.0, opacity);
        fonts.draw_text(canvas, &format!("{p}%"), pr.x, pr.y, pr.w, pr.h, 9.5, sel, if sel { palette.on_primary_container } else { palette.on_surface_variant }, opacity, 0.5);
    }
    y += 32.0;

    // Rounding slider
    let rnd_px = cfg.appearance.rounding.round() as u8;
    fonts.draw_text(canvas, "Rounding", x1, y, w1 * 0.6, 16.0, 11.0, false, palette.on_surface, opacity, 0.0);
    fonts.draw_text(canvas, &format!("{rnd_px}px"), x1 + w1 * 0.6, y, w1 * 0.4, 16.0, 11.0, true, palette.primary, opacity, 1.0);
    y += 18.0;
    let rnd_slider = Rect { x: x1, y, w: w1, h: 20.0 };
    register_hit(island, InteractiveId::SliderRounding, rnd_slider, 10.0);
    draw_settings_slider(canvas, rnd_slider, (cfg.appearance.rounding / 36.0).clamp(0.0, 1.0), palette, opacity);
    y += 28.0;

    // Top Offset slider
    let top_px = cfg.appearance.ios_top_offset.round() as u8;
    let top_lbl = if top_px == 0 { "0px · Blend".to_string() } else { format!("{top_px}px") };
    fonts.draw_text(canvas, "Edge Offset", x1, y, w1 * 0.52, 16.0, 11.0, false, palette.on_surface, opacity, 0.0);
    fonts.draw_text(canvas, &top_lbl, x1 + w1 * 0.52, y, w1 * 0.48, 16.0, 10.5, true, palette.primary, opacity, 1.0);
    y += 18.0;
    let top_slider = Rect { x: x1, y, w: w1, h: 20.0 };
    register_hit(island, InteractiveId::SliderTopOffset, top_slider, 10.0);
    draw_settings_slider(canvas, top_slider, (cfg.appearance.ios_top_offset / 40.0).clamp(0.0, 1.0), palette, opacity);

    // Sync Noctalia button pinned at bottom of column 1
    let sync_r = Rect { x: x1, y: c1.y + c1.h - pad - 30.0, w: w1, h: 30.0 };
    register_hit(island, InteractiveId::SyncNoctaliaNow, sync_r, 15.0);
    draw_sdf_rect(canvas, sync_r.x, sync_r.y, sync_r.w, sync_r.h, [15.0; 4], palette.secondary_container, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::SyncNoctaliaNow, sync_r, 15.0, palette.on_surface, opacity);
    fonts.draw_text(canvas, "Sync Noctalia Theme", sync_r.x, sync_r.y, sync_r.w, sync_r.h, 11.0, true, palette.on_surface, opacity, 0.5);

    // =========================================================================
    // COLUMN 2: PERFORMANCE & MEDIA (Perf Style, Graph Window, Lyrics, Player)
    // =========================================================================
    let x2 = c2.x + pad;
    let w2 = c2.w - pad * 2.0;
    let mut y2 = c2.y + 12.0;

    fonts.draw_text(canvas, "PERFORMANCE", x2, y2, w2, 16.0, 10.0, true, palette.primary, opacity, 0.0);
    y2 += 22.0;

    fonts.draw_text(canvas, "Graph Style", x2, y2, w2, 16.0, 11.0, false, palette.on_surface_variant, opacity, 0.0);
    y2 += 20.0;
    let sw3 = (w2 - 8.0) / 3.0;
    for (i, (lay, lbl)) in [
        (PerfLayout::Layered, "Layered"),
        (PerfLayout::Split, "Split"),
        (PerfLayout::Docked, "Docked"),
    ]
    .iter()
    .enumerate()
    {
        let r = Rect { x: x2 + i as f32 * (sw3 + 4.0), y: y2, w: sw3, h: 28.0 };
        let id = InteractiveId::SetPerfLayout(*lay);
        register_hit(island, id, r, 14.0);
        let act = cfg.appearance.perf_layout == *lay;
        draw_sdf_rect(canvas, r.x, r.y, r.w, r.h, [14.0; 4], if act { palette.primary } else { palette.surface_container_high }, transparent, 0.0, opacity);
        draw_state_layer_hover(canvas, island, id, r, 14.0, palette.on_surface, opacity);
        fonts.draw_text(canvas, lbl, r.x, r.y, r.w, r.h, 10.5, act, if act { palette.on_primary } else { palette.on_surface }, opacity, 0.5);
    }
    y2 += 38.0;

    fonts.draw_text(canvas, "Graph Time Window", x2, y2, w2, 16.0, 11.0, false, palette.on_surface_variant, opacity, 0.0);
    y2 += 20.0;
    let step_w = 32.0;
    let step_gap = 6.0;
    let dec_r = Rect { x: x2, y: y2, w: step_w, h: 30.0 };
    let inp_r = Rect { x: x2 + step_w + step_gap, y: y2, w: (w2 - step_w * 2.0 - step_gap * 2.0).max(56.0), h: 30.0 };
    let inc_r = Rect { x: inp_r.x + inp_r.w + step_gap, y: y2, w: step_w, h: 30.0 };

    register_hit(island, InteractiveId::PerfWindowDec, dec_r, 10.0);
    register_hit(island, InteractiveId::PerfWindowInput, inp_r, 10.0);
    register_hit(island, InteractiveId::PerfWindowInc, inc_r, 10.0);

    draw_sdf_rect(canvas, dec_r.x, dec_r.y, dec_r.w, dec_r.h, [10.0; 4], palette.surface_container_high, palette.outline_variant.with_alpha(0.35), 1.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::PerfWindowDec, dec_r, 10.0, palette.primary, opacity);
    fonts.draw_text(canvas, "−", dec_r.x, dec_r.y, dec_r.w, dec_r.h, 15.0, true, palette.on_surface, opacity, 0.5);

    let editing = island.perf_win_editing;
    draw_sdf_rect(
        canvas,
        inp_r.x,
        inp_r.y,
        inp_r.w,
        inp_r.h,
        [10.0; 4],
        palette.surface_container_low,
        if editing { palette.primary } else { palette.outline_variant.with_alpha(0.45) },
        if editing { 1.8 } else { 1.0 },
        opacity,
    );
    draw_state_layer_hover(canvas, island, InteractiveId::PerfWindowInput, inp_r, 10.0, palette.primary, opacity);
    if editing && island.perf_win_select_all && !island.perf_win_buf.is_empty() {
        draw_sdf_rect(
            canvas,
            inp_r.x + 10.0,
            inp_r.y + 5.0,
            (inp_r.w - 20.0).max(16.0),
            inp_r.h - 10.0,
            [5.0; 4],
            palette.primary.with_alpha(0.24),
            transparent,
            0.0,
            opacity,
        );
    }
    let val_txt = if editing {
        if island.perf_win_select_all {
            format!("{} s", island.perf_win_buf)
        } else {
            format!("{}| s", island.perf_win_buf)
        }
    } else {
        format!("{} s", cfg.appearance.perf_graph_secs)
    };
    fonts.draw_text(
        canvas,
        &val_txt,
        inp_r.x + 6.0,
        inp_r.y,
        inp_r.w - 12.0,
        inp_r.h,
        11.5,
        true,
        if editing { palette.primary } else { palette.on_surface },
        opacity,
        0.5,
    );

    draw_sdf_rect(canvas, inc_r.x, inc_r.y, inc_r.w, inc_r.h, [10.0; 4], palette.surface_container_high, palette.outline_variant.with_alpha(0.35), 1.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::PerfWindowInc, inc_r, 10.0, palette.primary, opacity);
    fonts.draw_text(canvas, "+", inc_r.x, inc_r.y, inc_r.w, inc_r.h, 15.0, true, palette.on_surface, opacity, 0.5);
    y2 += 42.0;

    fonts.draw_text(canvas, "MEDIA & LYRICS", x2, y2, w2, 16.0, 10.0, true, palette.primary, opacity, 0.0);
    y2 += 22.0;

    // Lyrics provider cycle button
    let lyr_r = Rect { x: x2, y: y2, w: w2, h: 32.0 };
    register_hit(island, InteractiveId::CycleLyricsProvider, lyr_r, 12.0);
    draw_sdf_rect(canvas, lyr_r.x, lyr_r.y, lyr_r.w, lyr_r.h, [12.0; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::CycleLyricsProvider, lyr_r, 12.0, palette.on_surface, opacity);
    fonts.draw_text(canvas, "Lyrics", lyr_r.x + 10.0, lyr_r.y, 60.0, lyr_r.h, 11.0, false, palette.on_surface_variant, opacity, 0.0);
    fonts.draw_text(canvas, &cfg.media.lyrics_provider, lyr_r.x + 70.0, lyr_r.y, lyr_r.w - 80.0, lyr_r.h, 11.0, true, palette.primary, opacity, 1.0);
    y2 += 38.0;

    // MPRIS player cycle button
    let ply_r = Rect { x: x2, y: y2, w: w2, h: 32.0 };
    register_hit(island, InteractiveId::CycleMprisSource, ply_r, 12.0);
    draw_sdf_rect(canvas, ply_r.x, ply_r.y, ply_r.w, ply_r.h, [12.0; 4], palette.surface_container_high, transparent, 0.0, opacity);
    draw_state_layer_hover(canvas, island, InteractiveId::CycleMprisSource, ply_r, 12.0, palette.on_surface, opacity);
    let ply_lbl = if cfg.media.preferred_player.is_empty() {
        if sys.dash.active_mpris_player.is_empty() { "Auto" } else { sys.dash.active_mpris_player.as_str() }
    } else {
        cfg.media.preferred_player.as_str()
    };
    fonts.draw_text(canvas, "Player", ply_r.x + 10.0, ply_r.y, 60.0, ply_r.h, 11.0, false, palette.on_surface_variant, opacity, 0.0);
    fonts.draw_text(canvas, ply_lbl, ply_r.x + 70.0, ply_r.y, ply_r.w - 80.0, ply_r.h, 11.0, true, palette.primary, opacity, 1.0);
    y2 += 38.0;

    // Ignore Browsers toggle
    let ign_r = Rect { x: x2, y: y2, w: w2, h: 32.0 };
    draw_settings_toggle_row(canvas, island, ign_r, InteractiveId::ToggleIgnoreBrowsers, "Ignore Browsers", cfg.media.ignore_browsers, palette, fonts, opacity);

    // =========================================================================
    // COLUMN 3: BEHAVIOR & TOGGLES
    // =========================================================================
    let x3 = c3.x + pad;
    let w3 = c3.w - pad * 2.0;
    let mut y3 = c3.y + 12.0;

    fonts.draw_text(canvas, "BEHAVIOR", x3, y3, w3, 16.0, 10.0, true, palette.primary, opacity, 0.0);
    y3 += 22.0;

    let toggles = [
        (InteractiveId::ToggleLowProfile, "Low-Profile (0% GPU)", cfg.appearance.low_profile),
        (InteractiveId::ToggleHideInFullscreen, "Gaming Freeze (FS)", cfg.trigger.hide_in_fullscreen),
        (InteractiveId::ToggleSmartAutoHide, "Smart Auto-Hide", cfg.trigger.smart_auto_hide),
        (InteractiveId::ToggleOverviewFollow, "WS Follow Move", cfg.trigger.overview_follow_moved),
        (InteractiveId::ToggleBgShapes, "BG Shapes", cfg.appearance.bg_shapes),
        (InteractiveId::ToggleTranslucentCards, "Translucent Cards", cfg.appearance.translucent_cards),
    ];

    for (id, label, on) in toggles {
        let row_r = Rect { x: x3, y: y3, w: w3, h: 36.0 };
        draw_settings_toggle_row(canvas, island, row_r, id, label, on, palette, fonts, opacity);
        y3 += 42.0;
    }

    // Version stamp pinned at bottom of Settings Column 3
    let ver_y = (c3.y + c3.h - pad - 16.0).max(y3 + 2.0);
    fonts.draw_text(
        canvas,
        concat!("rustxia-island v", env!("CARGO_PKG_VERSION")),
        x3,
        ver_y,
        w3,
        16.0,
        10.0,
        true,
        palette.on_surface_variant,
        opacity * 0.78,
        1.0,
    );
}

fn draw_settings_toggle_row(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    r: Rect,
    id: InteractiveId,
    label: &str,
    on: bool,
    palette: &Palette,
    fonts: &mut FontEngine,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    register_hit(island, id, r, 12.0);
    draw_sdf_rect(
        canvas,
        r.x,
        r.y,
        r.w,
        r.h,
        [12.0; 4],
        if on { palette.primary_container.with_alpha(0.55) } else { palette.surface_container_high },
        if on { palette.primary.with_alpha(0.45) } else { transparent },
        if on { 1.0 } else { 0.0 },
        opacity,
    );
    draw_state_layer_hover(canvas, island, id, r, 12.0, palette.on_surface, opacity);
    fonts.draw_text(
        canvas,
        label,
        r.x + 10.0,
        r.y,
        (r.w - 54.0).max(40.0),
        r.h,
        11.0,
        on,
        if on { palette.on_primary_container } else { palette.on_surface },
        opacity,
        0.0,
    );
    // Compact pill switch on right
    let sw_w = 34.0;
    let sw_h = 18.0;
    let sw_x = r.x + r.w - sw_w - 8.0;
    let sw_y = r.y + (r.h - sw_h) * 0.5;
    draw_sdf_rect(
        canvas,
        sw_x,
        sw_y,
        sw_w,
        sw_h,
        [sw_h * 0.5; 4],
        if on { palette.primary } else { palette.surface_container_highest },
        transparent,
        0.0,
        opacity,
    );
    let knob = 12.0;
    let kx = if on { sw_x + sw_w - knob - 3.0 } else { sw_x + 3.0 };
    let ky = sw_y + 3.0;
    draw_sdf_rect(
        canvas,
        kx,
        ky,
        knob,
        knob,
        [knob * 0.5; 4],
        if on { palette.on_primary } else { palette.on_surface_variant },
        transparent,
        0.0,
        opacity,
    );
}

fn draw_settings_slider(
    canvas: &mut Canvas<'_>,
    r: Rect,
    frac: f32,
    palette: &Palette,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let track_h = 6.0;
    let ty = r.y + (r.h - track_h) * 0.5;
    draw_sdf_rect(canvas, r.x, ty, r.w, track_h, [3.0; 4], palette.surface_container_highest, transparent, 0.0, opacity);
    let fw = (r.w * frac.clamp(0.0, 1.0)).max(track_h);
    draw_sdf_rect(canvas, r.x, ty, fw, track_h, [3.0; 4], palette.primary, transparent, 0.0, opacity);
    let kx = (r.x + r.w * frac.clamp(0.0, 1.0) - 6.0).clamp(r.x, r.x + r.w - 12.0);
    draw_sdf_rect(canvas, kx, r.y + (r.h - 12.0) * 0.5, 12.0, 12.0, [6.0; 4], palette.on_primary, palette.primary, 1.5, opacity);
}

// =============================================================================
// Live 2x5 Workspace Overview (Real Live Window Thumbnails + Hyprland IPC!)
// =============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_ios_workspace_overview(
    canvas: &mut Canvas<'_>,
    island: &mut IslandState,
    body: Rect,
    palette: &Palette,
    fonts: &mut FontEngine,
    ov: &OverviewBackend,
    opacity: f32,
) {
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
    let snap = ov.snapshot();

    let cols = 5usize;
    let rows = 2usize;
    let gap = 10.0;
    let footer_h = 20.0;
    let grid_h = (body.h - footer_h - 6.0).max(160.0);
    let cell_w = (body.w - gap * (cols - 1) as f32) / cols as f32;
    let cell_h = (grid_h - gap * (rows - 1) as f32) / rows as f32;

    let drag_info = island.dragging_overview_win.clone();
    let drag_active = drag_info.as_ref().map(|(_, _, _, _, _, d)| *d).unwrap_or(false);
    let drag_cursor = drag_info.as_ref().map(|(_, _, _, _, p, _)| *p);

    let mut hovered_ws_preview: Option<i32> = None;
    let mut hovered_win_preview: Option<(String, String)> = None;
    let mut dragged_thumb: Option<std::sync::Arc<RgbaImage>> = None;

    for ws_idx in 0..10 {
        let ws_id = (ws_idx + 1) as i32;
        let col = ws_idx % cols;
        let row = ws_idx / cols;
        let cx = body.x + col as f32 * (cell_w + gap);
        let cy = body.y + row as f32 * (cell_h + gap);
        let card = Rect { x: cx, y: cy, w: cell_w, h: cell_h };

        let is_active = snap.active_workspace == ws_id;
        let is_drop_target = drag_active
            && drag_cursor.map(|(dx, dy)| card.contains(dx, dy)).unwrap_or(false);

        if island.hovered_target == Some(InteractiveId::OverviewFocusWs(ws_id)) {
            hovered_ws_preview = Some(ws_id);
        }

        let ws_hit = InteractiveId::OverviewFocusWs(ws_id);
        register_hit(island, ws_hit, card, rounding::LARGE);

        // Dark desktop miniature card (matches Tide Island / Hyprland Overview aesthetic!)
        let card_bg = if is_drop_target {
            palette.primary_container.with_alpha(0.55)
        } else if is_active {
            palette.surface_container_high
        } else {
            palette.surface_container.with_alpha(0.88)
        };
        let border = if is_drop_target {
            palette.primary
        } else if is_active {
            palette.primary.with_alpha(0.85)
        } else {
            palette.outline_variant.with_alpha(0.28)
        };
        draw_sdf_rect(
            canvas,
            card.x,
            card.y,
            card.w,
            card.h,
            [rounding::LARGE; 4],
            card_bg,
            border,
            if is_drop_target { 2.2 } else if is_active { 1.8 } else { 1.0 },
            opacity,
        );
        draw_state_layer_hover(canvas, island, ws_hit, card, rounding::LARGE, palette.primary, opacity * 0.45);

        // Full-bleed proportional desktop area inside each card
        let desk = Rect {
            x: cx + 5.0,
            y: cy + 5.0,
            w: (cell_w - 10.0).max(24.0),
            h: (cell_h - 10.0).max(24.0),
        };
        draw_sdf_rect(
            canvas,
            desk.x,
            desk.y,
            desk.w,
            desk.h,
            [rounding::MEDIUM; 4],
            palette.surface.with_alpha(0.52),
            transparent,
            0.0,
            opacity,
        );

        let (ox, oy) = snap.monitor_origin;
        let (mw, mh) = (snap.monitor_size.0.max(320.0), snap.monitor_size.1.max(200.0));
        let mut drawn_any = false;

        for (win_i, win) in snap.windows.iter().enumerate() {
            if win.workspace_id != ws_id {
                continue;
            }
            drawn_any = true;
            let is_hovered = matches!(
                island.hovered_target,
                Some(InteractiveId::OverviewWinItem(hi)) | Some(InteractiveId::OverviewCloseWin(hi)) if hi == win_i
            );
            if is_hovered {
                hovered_ws_preview = Some(ws_id);
                hovered_win_preview = Some((win.class.clone(), win.title.clone()));
            }

            let nx = ((win.at.0 as f32 - ox) / mw).clamp(0.0, 0.85);
            let ny = ((win.at.1 as f32 - oy) / mh).clamp(0.0, 0.80);
            let nw = (win.size.0 as f32 / mw).clamp(0.20, 1.0 - nx);
            let nh = (win.size.1 as f32 / mh).clamp(0.24, 1.0 - ny);

            let wr = Rect {
                x: desk.x + nx * desk.w + 1.5,
                y: desk.y + ny * desk.h + 1.5,
                w: (nw * desk.w - 3.0).max(26.0),
                h: (nh * desk.h - 3.0).max(20.0),
            };
            let close_r = Rect {
                x: wr.x + wr.w - 16.0,
                y: wr.y + 2.0,
                w: 14.0,
                h: 14.0,
            };
            let drag_r = Rect {
                x: wr.x,
                y: wr.y,
                w: (wr.w - 15.0).max(14.0),
                h: wr.h,
            };

            register_hit(island, InteractiveId::OverviewWinItem(win_i), drag_r, 6.0);
            register_hit(island, InteractiveId::OverviewCloseWin(win_i), close_r, 7.0);

            let is_this_dragged = drag_info
                .as_ref()
                .map(|(_, a, _, _, _, _)| a == &win.address)
                .unwrap_or(false);
            let win_alpha = opacity * if is_this_dragged && drag_active { 0.40 } else { 1.0 };

            let preview_img = ov.window_preview(win);
            if is_this_dragged {
                dragged_thumb = preview_img.clone();
            }

            // Render REAL LIVE WINDOW PREVIEW if captured, otherwise sleek tinted fallback card
            if let Some(ref img) = preview_img {
                canvas.draw_image_rect(img, wr.x, wr.y, wr.w, wr.h, 6.0, win_alpha);
            } else {
                let fallback_bg = if win.focused {
                    palette.secondary_container
                } else {
                    palette.surface_container_highest
                };
                draw_sdf_rect(canvas, wr.x, wr.y, wr.w, wr.h, [6.0; 4], fallback_bg, transparent, 0.0, win_alpha);
            }

            // Crisp window frame border (accent on focus/hover)
            let frame_border = if is_this_dragged || is_hovered {
                palette.primary
            } else if win.focused {
                palette.primary.with_alpha(0.75)
            } else {
                palette.outline_variant.with_alpha(0.45)
            };
            draw_sdf_rect(
                canvas,
                wr.x,
                wr.y,
                wr.w,
                wr.h,
                [6.0; 4],
                transparent,
                frame_border,
                if is_hovered || is_this_dragged { 1.6 } else { 1.0 },
                win_alpha,
            );

            // Compact dark bottom label pill over the live thumbnail
            let pill_h = 15.0;
            if wr.h >= 24.0 && wr.w >= 34.0 {
                let lbl_w = (fonts.measure_width(&win.class, 8.5, true) + 10.0)
                    .min(wr.w - 6.0)
                    .max(24.0);
                let lbl_r = Rect {
                    x: wr.x + 3.0,
                    y: wr.y + wr.h - pill_h - 3.0,
                    w: lbl_w,
                    h: pill_h,
                };
                draw_sdf_rect(
                    canvas,
                    lbl_r.x,
                    lbl_r.y,
                    lbl_r.w,
                    lbl_r.h,
                    [pill_h * 0.5; 4],
                    palette.surface.with_alpha(0.78),
                    transparent,
                    0.0,
                    win_alpha,
                );
                fonts.draw_text(
                    canvas,
                    &win.class,
                    lbl_r.x + 4.0,
                    lbl_r.y,
                    lbl_r.w - 8.0,
                    lbl_r.h,
                    8.5,
                    true,
                    palette.on_surface,
                    win_alpha,
                    0.5,
                );
            }

            // Show `×` close circle on hover (or always subtly visible if hovered/focused)
            if is_hovered || win.focused {
                draw_sdf_rect(
                    canvas,
                    close_r.x,
                    close_r.y,
                    close_r.w,
                    close_r.h,
                    [7.0; 4],
                    palette.surface.with_alpha(0.84),
                    transparent,
                    0.0,
                    win_alpha,
                );
                draw_icon(
                    canvas,
                    Icon::Close,
                    close_r.x + 7.0,
                    close_r.y + 7.0,
                    7.5,
                    if is_hovered { palette.error } else { palette.on_surface_variant },
                    win_alpha,
                    false,
                );
            }
        }

        if !drawn_any {
            let empty_lbl = if is_drop_target { "Drop here".to_string() } else { format!("{ws_id}") };
            fonts.draw_text(
                canvas,
                &empty_lbl,
                desk.x,
                desk.y,
                desk.w,
                desk.h,
                if is_drop_target { 10.5 } else { 15.0 },
                true,
                if is_drop_target { palette.primary } else { palette.outline },
                opacity * if is_drop_target { 0.95 } else { 0.25 },
                0.5,
            );
        }

        // Floating top-left Workspace Number Pill (`1`..`10`) over the desktop card
        let badge_w = if ws_id >= 10 { 22.0 } else { 18.0 };
        let badge_r = Rect {
            x: desk.x + 4.0,
            y: desk.y + 4.0,
            w: badge_w,
            h: 16.0,
        };
        draw_sdf_rect(
            canvas,
            badge_r.x,
            badge_r.y,
            badge_r.w,
            badge_r.h,
            [8.0; 4],
            if is_drop_target || is_active {
                palette.primary
            } else {
                palette.surface.with_alpha(0.75)
            },
            transparent,
            0.0,
            opacity,
        );
        fonts.draw_text(
            canvas,
            &format!("{ws_id}"),
            badge_r.x,
            badge_r.y,
            badge_r.w,
            badge_r.h,
            9.5,
            true,
            if is_drop_target || is_active { palette.on_primary } else { palette.on_surface_variant },
            opacity,
            0.5,
        );
    }

    // Floating Ghost Live Preview Thumbnail (or Pill) following cursor while dragging!
    if let Some((_, _, ref cls, _, (dx, dy), true)) = drag_info {
        if let Some(ref thumb) = dragged_thumb {
            let gw = 92.0;
            let gh = 56.0;
            let gx = (dx - gw * 0.5).clamp(body.x, body.x + body.w - gw);
            let gy = (dy - gh * 0.5).clamp(body.y, body.y + body.h - gh);
            canvas.draw_image_rect(thumb, gx, gy, gw, gh, 7.0, opacity * 0.92);
            draw_sdf_rect(canvas, gx, gy, gw, gh, [7.0; 4], transparent, palette.primary, 1.8, opacity);
        } else {
            let gw = (fonts.measure_width(cls, 10.5, true) + 22.0).clamp(64.0, 150.0);
            let gh = 22.0;
            let gx = (dx - gw * 0.5).clamp(body.x, body.x + body.w - gw);
            let gy = (dy - gh - 6.0).clamp(body.y, body.y + body.h - gh);
            draw_sdf_rect(canvas, gx, gy, gw, gh, [11.0; 4], palette.primary, palette.on_primary, 1.2, opacity * 0.95);
            fonts.draw_text(canvas, cls, gx + 6.0, gy, gw - 12.0, gh, 10.5, true, palette.on_primary, opacity, 0.5);
        }
    }

    // Bottom Live Info Bar
    let footer_y = body.y + body.h - footer_h;
    let footer_txt = if let Some((_, _, ref cls, _, _, true)) = drag_info {
        format!("Dragging '{cls}' — drop on any workspace to move, or on a window to swap")
    } else if let Some((cls, title)) = hovered_win_preview {
        if title.is_empty() || title == cls {
            format!("Click to focus '{cls}' · Drag to move/swap")
        } else {
            format!("{cls} — {title}")
        }
    } else if let Some(ws_id) = hovered_ws_preview {
        let tabs: Vec<String> = snap
            .windows
            .iter()
            .filter(|w| w.workspace_id == ws_id)
            .map(|w| {
                if w.title.is_empty() || w.title == w.class {
                    w.class.clone()
                } else {
                    format!("{} ({})", w.class, w.title)
                }
            })
            .collect();
        if tabs.is_empty() {
            format!("Workspace {ws_id} — Empty (click to switch)")
        } else {
            format!("WS {ws_id}: {}", tabs.join("  ·  "))
        }
    } else {
        "Click window to focus · Drag to workspace to move or onto window to swap · × to close".into()
    };

    fonts.draw_text(
        canvas,
        &footer_txt,
        body.x + 4.0,
        footer_y,
        body.w - 8.0,
        footer_h,
        10.0,
        drag_active || hovered_ws_preview.is_some(),
        if drag_active { palette.primary } else { palette.on_surface_variant },
        opacity * 0.95,
        0.5,
    );
}
