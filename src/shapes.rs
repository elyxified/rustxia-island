//! Analytical SDF renderers for Caelestia's Material 3 Expressive Shapes.

use crate::blob::math::cpu_smoothstep;
use crate::renderer::Canvas;
use crate::theme::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M3ShapeKind {
    Pill,
    Gem,
    ClamShell,
    Sunny,
    Cookie9Sided,
    Cookie7Sided,
    SoftBurst,
}

impl M3ShapeKind {
    #[inline]
    pub fn radius_at_angle(self, theta: f32, r: f32) -> f32 {
        match self {
            Self::Pill => r,
            Self::Gem => r * (0.91 + 0.09 * (6.0 * theta).cos()),
            Self::ClamShell => r * (0.90 + 0.10 * (8.0 * theta).cos()),
            Self::Sunny => r * (0.87 + 0.13 * (12.0 * theta).cos()),
            Self::Cookie9Sided => r * (0.92 + 0.08 * (9.0 * theta).cos()),
            Self::Cookie7Sided => r * (0.91 + 0.09 * (7.0 * theta).cos()),
            Self::SoftBurst => r * (0.85 + 0.15 * (10.0 * theta).cos()),
        }
    }

    #[inline]
    pub fn sdf(self, x: f32, y: f32, r: f32) -> f32 {
        match self {
            Self::Pill => {
                let n = 3.2_f32;
                let nx = (x.abs() / r).powf(n);
                let ny = (y.abs() / r).powf(n);
                ((nx + ny).powf(1.0 / n) - 1.0) * r
            }
            _ => {
                let len = x.hypot(y);
                let theta = y.atan2(x);
                len - self.radius_at_angle(theta, r)
            }
        }
    }
}

pub fn draw_m3_shape(
    canvas: &mut Canvas<'_>,
    kind: M3ShapeKind,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
    opacity: f32,
) {
    if size <= 1.0 || opacity <= 0.001 || color.a <= 0.001 {
        return;
    }
    let scale = canvas.scale as f32;
    let inv_scale = 1.0 / scale;
    let aa_half = 0.65 * inv_scale;
    let r = size * 0.5;

    let x0 = ((cx - r - 1.5) * scale).floor().max(0.0) as i32;
    let x1 = ((cx + r + 1.5) * scale).ceil().min(canvas.width as f32) as i32;
    let y0 = ((cy - r - 1.5) * scale).floor().max(0.0) as i32;
    let y1 = ((cy + r + 1.5) * scale).ceil().min(canvas.height as f32) as i32;

    for iy in y0..y1 {
        let py = (iy as f32 + 0.5) * inv_scale - cy;
        for ix in x0..x1 {
            let px = (ix as f32 + 0.5) * inv_scale - cx;
            let d = kind.sdf(px, py, r);
            if d < aa_half {
                let cov = if d <= -aa_half {
                    1.0
                } else {
                    1.0 - cpu_smoothstep(-aa_half, aa_half, d)
                };
                canvas.blend_rgba_pixel(ix, iy, color.r, color.g, color.b, color.a * opacity * cov);
            }
        }
    }
}
