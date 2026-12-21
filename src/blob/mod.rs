//! Exact 1:1 pure-Rust port of Caelestia's `blobshape.cpp` & `blob.frag` SDF engine.
//!
//! Runs directly on CPU with analytical subpixel anti-aliasing (no GPU `fwidth`
//! derivative artifacts and zero Mesa/EGL driver RAM overhead).

pub mod math;

use math::{corner_fill_factor, cpu_sd_box, cpu_smoothstep, Deform2D};

/// CPU representation of a single rounded rectangle participating in a `BlobGroup`.
#[derive(Debug, Clone, Copy)]
pub struct BlobRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Base corner radii: [TR, BR, BL, TL]
    pub radii: [f32; 4],
    pub deform: Deform2D,
}

impl BlobRect {
    pub fn uniform_radius(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Self {
        let max_r = (width.min(height) * 0.5).max(0.0);
        let r = radius.min(max_r);
        Self {
            x,
            y,
            width,
            height,
            radii: [r, r, r, r],
            deform: Deform2D::IDENTITY,
        }
    }

    fn corners(&self) -> ([f32; 4], [f32; 4]) {
        let cx = self.x + self.width * 0.5;
        let cy = self.y + self.height * 0.5;
        let hw = self.width * 0.5;
        let hh = self.height * 0.5;
        (
            [cx + hw, cx + hw, cx - hw, cx - hw],
            [cy - hh, cy + hh, cy + hh, cy - hh],
        )
    }
}

/// Inverted screen frame rectangle for seamless top-edge / border concave fillets.
#[derive(Debug, Clone, Copy)]
pub struct InvertedFrame {
    pub outer_w: f32,
    pub outer_h: f32,
    pub border_top: f32,
    pub border_bottom: f32,
    pub border_left: f32,
    pub border_right: f32,
    pub radius: f32,
}

impl InvertedFrame {
    pub fn outer_vec4(&self) -> [f32; 4] {
        [
            self.outer_w * 0.5,
            self.outer_h * 0.5,
            self.outer_w * 0.5,
            self.outer_h * 0.5,
        ]
    }

    pub fn inner_vec4(&self) -> [f32; 4] {
        let outer_cx = self.outer_w * 0.5;
        let outer_cy = self.outer_h * 0.5;
        let outer_hw = self.outer_w * 0.5;
        let outer_hh = self.outer_h * 0.5;

        let inner_cx = outer_cx + (self.border_left - self.border_right) * 0.5;
        let inner_cy = outer_cy + (self.border_top - self.border_bottom) * 0.5;
        let inner_hw = outer_hw - (self.border_left + self.border_right) * 0.5;
        let inner_hh = outer_hh - (self.border_top + self.border_bottom) * 0.5;
        [inner_cx, inner_cy, inner_hw, inner_hh]
    }
}

/// Precomputed per-rect SDF parameters matching `BlobShape::updatePolish` in `blobshape.cpp`.
#[derive(Debug, Clone, Copy)]
pub struct PreparedRect {
    pub cx: f32,
    pub cy: f32,
    pub hw: f32,
    pub hh: f32,
    pub radii: [f32; 4], // TR, BR, BL, TL after cornerFill
    pub screen_half_x: f32,
    pub screen_half_y: f32,
    pub inv_deform: [f32; 4],
    pub min_eig: f32,
    pub is_identity_deform: bool,
}

/// Precomputes effective per-corner radii using Caelestia's `applyCornerFill` algorithm.
pub fn prepare_rect(
    r: &BlobRect,
    inverted: Option<InvertedFrame>,
    smooth_factor: f32,
    corner_fill: bool,
) -> PreparedRect {
    let min_r: f32 = if r.radii.iter().all(|&v| v <= 0.1) { 0.0 } else { 2.0 };

    let mut factors = [1.0_f32; 4];
    if corner_fill {
        if let Some(inv) = inverted {
            let (corner_x, corner_y) = r.corners();
            let inv_in = inv.inner_vec4();
            for k in 0..4 {
                let sd = cpu_sd_box(
                    corner_x[k],
                    corner_y[k],
                    inv_in[0],
                    inv_in[1],
                    inv_in[2],
                    inv_in[3],
                );
                factors[k] = factors[k].min(cpu_smoothstep(0.0, smooth_factor, -sd));
            }
        }
    }

    let hw = r.width * 0.5;
    let hh = r.height * 0.5;
    let cx = r.x + hw + r.deform.tx;
    let cy = r.y + hh + r.deform.ty;
    let (sh_x, sh_y) = r.deform.screen_half_extents(hw, hh);

    let is_identity_deform = (r.deform.m00 - 1.0).abs() < 1e-5
        && r.deform.m01.abs() < 1e-5
        && r.deform.m10.abs() < 1e-5
        && (r.deform.m11 - 1.0).abs() < 1e-5;

    PreparedRect {
        cx,
        cy,
        hw,
        hh,
        radii: [
            (r.radii[0] * factors[0]).max(min_r),
            (r.radii[1] * factors[1]).max(min_r),
            (r.radii[2] * factors[2]).max(min_r),
            (r.radii[3] * factors[3]).max(min_r),
        ],
        screen_half_x: sh_x,
        screen_half_y: sh_y,
        inv_deform: r.deform.inverse_2x2(),
        min_eig: r.deform.min_eigenvalue().max(0.01),
        is_identity_deform,
    }
}

/// Exact port of `sdRoundedBox4` from `blob.frag`.
#[inline(always)]
pub fn sd_rounded_box4(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: [f32; 4]) -> f32 {
    let x = px - cx;
    let y = py - cy;
    let rad = if x > 0.0 {
        if y > 0.0 { r[1] } else { r[0] }
    } else if y > 0.0 {
        r[2]
    } else {
        r[3]
    };
    let qx = x.abs() - hw + rad;
    let qy = y.abs() - hh + rad;
    let mx = qx.max(0.0);
    let my = qy.max(0.0);
    qx.max(qy).min(0.0) + (mx * mx + my * my).sqrt() - rad
}

/// Exact port of `sdRoundedBox` from `blob.frag`.
#[inline(always)]
pub fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (px - cx).abs() - hw + r;
    let dy = (py - cy).abs() - hh + r;
    let mx = dx.max(0.0);
    let my = dy.max(0.0);
    (mx * mx + my * my).sqrt() + dx.max(dy).min(0.0) - r
}

/// Circular smooth min — true circular arc fillet of radius `k` (exact port of `blob.frag`).
#[inline(always)]
pub fn smin_circular(a: f32, b: f32, k: f32) -> f32 {
    let dx = (k - a).max(0.0);
    let dy = (k - b).max(0.0);
    k.max(a.min(b)) - (dx * dx + dy * dy).sqrt()
}

/// Circular smooth max keeping `a`'s boundary sharp (exact port of `smaxSharpA` in `blob.frag`).
#[inline(always)]
pub fn smax_sharp_a(a: f32, b: f32, k: f32) -> f32 {
    let dx = (a + k).max(0.0);
    let dy = (b + k).max(0.0);
    let sm = (-k).min(a.max(b)) + (dx * dx + dy * dy).sqrt();
    let blend = (sm - a.max(b)) * cpu_smoothstep(0.0, k * 0.5, -a);
    a.max(b) + blend
}

/// Evaluates the single-island SDF in standalone Dynamic Island / notch mode.
#[inline(always)]
pub fn eval_notch_sdf(px: f32, py: f32, rect: &PreparedRect, smooth_factor: f32) -> f32 {
    let (tx, ty) = if rect.is_identity_deform {
        (px, py)
    } else {
        let dx = px - rect.cx;
        let dy = py - rect.cy;
        (
            rect.cx + rect.inv_deform[0] * dx + rect.inv_deform[2] * dy,
            rect.cy + rect.inv_deform[1] * dx + rect.inv_deform[3] * dy,
        )
    };

    let mut d = sd_rounded_box4(tx, ty, rect.cx, rect.cy, rect.hw, rect.hh, rect.radii);
    if !rect.is_identity_deform {
        d *= rect.min_eig;
    }

    if smooth_factor > 0.5 {
        let d_top = py + 0.25;
        if d < smooth_factor && d_top < smooth_factor {
            d = d.min(smin_circular(d, d_top, smooth_factor));
        }
    }
    d
}

/// Evaluates the exact Caelestia full-frame border mode SDF (when `border_thickness > 0`).
#[inline]
pub fn eval_frame_sdf(
    px: f32,
    py: f32,
    rect: &PreparedRect,
    inv: &InvertedFrame,
    smooth_factor: f32,
) -> f32 {
    let outer = inv.outer_vec4();
    let inner = inv.inner_vec4();

    let mut d_rect = sd_rounded_box4(px, py, rect.cx, rect.cy, rect.hw, rect.hh, rect.radii);

    let inner_top = inner[1] - inner[3];
    let inner_bot = inner[1] + inner[3];
    let inner_left = inner[0] - inner[2];
    let inner_right = inner[0] + inner[2];
    let outer_top = outer[1] - outer[3];
    let outer_bot = outer[1] + outer[3];
    let outer_left = outer[0] - outer[2];
    let outer_right = outer[0] + outer[2];

    let dist_y0 = (rect.cy + rect.screen_half_y) - inner_top;
    let dist_y1 = inner_bot - (rect.cy - rect.screen_half_y);
    let dist_x0 = (rect.cx + rect.screen_half_x) - inner_left;
    let dist_x1 = inner_right - (rect.cx - rect.screen_half_x);

    let y_prox = 1.0
        - cpu_smoothstep(0.0, smooth_factor, dist_y0)
            .min(cpu_smoothstep(0.0, smooth_factor, dist_y1));
    let x_prox = 1.0
        - cpu_smoothstep(0.0, smooth_factor, dist_x0)
            .min(cpu_smoothstep(0.0, smooth_factor, dist_x1));

    let qx = (px - rect.cx).abs() - rect.screen_half_x;
    let qy = (py - rect.cy).abs() - rect.screen_half_y;
    let qpx = qx.max(0.0);
    let qpy = qy.max(0.0);
    let corner_len = (qpx * qpx + qpy * qpy).sqrt();
    let grad_x = qpx / corner_len.max(0.001);
    let grad_y = qpy / corner_len.max(0.001);

    let face_y = cpu_smoothstep(-4.0, 4.0, qy - qx);
    let face_x = 1.0 - face_y;
    let t = cpu_smoothstep(0.0, 2.0, corner_len);
    let x_weight = face_x + (grad_x - face_x) * t;
    let y_weight = face_y + (grad_y - face_y) * t;
    d_rect *= 1.0 + (x_prox * x_weight + y_prox * y_weight) * 3.0;

    let d_outer = cpu_sd_box(px, py, outer[0], outer[1], outer[2], outer[3]) - 1.0;
    let mut d_inner = sd_rounded_box(px, py, inner[0], inner[1], inner[2], inner[3], inv.radius);

    let pre_off = smooth_factor * (2.0 - std::f32::consts::SQRT_2) * 0.5;
    let top_pen = (inner_top - (rect.cy + rect.screen_half_y) - pre_off)
        .clamp(0.0, (inner_top - outer_top).max(0.0));
    let h_lat = ((px - rect.cx).abs() - rect.screen_half_x).max(0.0);
    let top_zone = 1.0 - cpu_smoothstep(inner_top, inner_top + smooth_factor, py);
    let sink = top_pen * cpu_smoothstep(smooth_factor * 2.0, 0.0, h_lat) * top_zone;
    d_inner -= sink;

    let min_thick = (inner_top - outer_top)
        .min(outer_bot - inner_bot)
        .min(inner_left - outer_left)
        .min(outer_right - inner_right);
    let k_frame = smooth_factor.min(min_thick - 1.0).clamp(1.0, smooth_factor);
    let d_frame = smax_sharp_a(d_outer, -d_inner, k_frame);

    smin_circular(d_rect, d_frame, smooth_factor)
}

#[allow(dead_code)]
pub fn _keep_corner_fill_exported(sd: f32, k: f32) -> f32 {
    corner_fill_factor(sd, k)
}

/// Evaluates the iOS Dynamic Island floating pill + optional detached circular metaball bubble.
/// When the secondary bubble slides outward from the pill's right edge, `smin_circular` creates
/// an organic liquid neck that stretches and cleanly snaps into two separate pills!
#[inline(always)]
pub fn eval_floating_pill_metaball_sdf(
    px: f32,
    py: f32,
    pill_cx: f32,
    pill_cy: f32,
    pill_hw: f32,
    pill_hh: f32,
    pill_r: f32,
    bubble: Option<(f32, f32, f32, f32)>, // (cx, cy, half_w, half_h)
    bubble_r: f32,
    metaball_k: f32,
) -> f32 {
    let d_pill = sd_rounded_box(px, py, pill_cx, pill_cy, pill_hw, pill_hh, pill_r);
    if let Some((bcx, bcy, bhw, bhh)) = bubble {
        if bhw > 0.5 && bhh > 0.5 {
            let d_bub = sd_rounded_box(px, py, bcx, bcy, bhw, bhh, bubble_r.min(bhw.min(bhh)));
            if metaball_k > 0.5 && d_pill < metaball_k && d_bub < metaball_k {
                return smin_circular(d_pill, d_bub, metaball_k);
            }
            return d_pill.min(d_bub);
        }
    }
    d_pill
}


/// Evaluates the top-edge docked Dynamic Island pill (`ios_top_offset == 0`) with
/// circular concave screen-edge fillets ("end-margin blend ears") on both sides,
/// plus optional detached metaball bubble.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub fn eval_docked_pill_metaball_sdf(
    px: f32,
    py: f32,
    pill_x: f32,
    pill_y: f32,
    pill_w: f32,
    pill_h: f32,
    bottom_r: f32,
    ear_k: f32,
    bubble: Option<(f32, f32, f32, f32)>,
    bubble_r: f32,
    metaball_k: f32,
) -> f32 {
    let top_ext = 16.0_f32;
    let y_bot = pill_y + pill_h;
    let cx = pill_x + pill_w * 0.5;
    let cy = (y_bot - top_ext) * 0.5;
    let hw = pill_w * 0.5;
    let hh = (y_bot + top_ext) * 0.5;
    let r = bottom_r.min(hw).min(y_bot.max(0.0));
    let d_body = sd_rounded_box4(px, py, cx, cy, hw, hh, [0.0, r, r, 0.0]);

    let mut d_pill = if ear_k > 0.5 && py < ear_k {
        let ax = (px - cx).abs() - hw;
        if ax < ear_k {
            let d_ear = ear_k - (ear_k - ax).hypot(ear_k - py);
            d_body.min(d_ear)
        } else {
            let d_tip = (ax - ear_k).hypot(py);
            d_body.min(d_tip)
        }
    } else {
        d_body
    };

    if let Some((bcx, bcy, bhw, bhh)) = bubble {
        if bhw > 0.5 && bhh > 0.5 {
            let d_bub = sd_rounded_box(px, py, bcx, bcy, bhw, bhh, bubble_r.min(bhw.min(bhh)));
            if metaball_k > 0.5 && d_pill < metaball_k && d_bub < metaball_k {
                d_pill = smin_circular(d_pill, d_bub, metaball_k);
            } else {
                d_pill = d_pill.min(d_bub);
            }
        }
    }
    d_pill
}
