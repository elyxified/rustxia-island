//! CPU-side SDF & deformation math matching `blobshape.cpp`.

#[inline]
pub fn cpu_sd_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32) -> f32 {
    let dx = (px - cx).abs() - hw;
    let dy = (py - cy).abs() - hh;
    let mdx = dx.max(0.0);
    let mdy = dy.max(0.0);
    (mdx * mdx + mdy * mdy).sqrt() + dx.max(dy).min(0.0)
}

#[inline]
pub fn cpu_smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Continuous two-sided corner fill factor from `blobshape.cpp`.
/// Squares a corner (factor -> 0) only within ±smooth_factor of a neighbor's edge;
/// keeps full radius both far outside and deep inside.
#[inline]
pub fn corner_fill_factor(sd: f32, smooth_factor: f32) -> f32 {
    let outside = cpu_smoothstep(0.0, smooth_factor, sd);
    let inside = cpu_smoothstep(0.0, -smooth_factor, sd);
    outside.max(inside)
}

/// 2D affine deformation matrix (column-major 2x2 + translation offset).
#[derive(Debug, Clone, Copy)]
pub struct Deform2D {
    pub m00: f32,
    pub m01: f32,
    pub m10: f32,
    pub m11: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Deform2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Deform2D {
    pub const IDENTITY: Self = Self {
        m00: 1.0,
        m01: 0.0,
        m10: 0.0,
        m11: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    #[allow(dead_code)]
    pub fn deform_padding(&self, hw: f32, hh: f32) -> f32 {
        let bound_x = self.m00.abs() * hw + self.m01.abs() * hh;
        let bound_y = self.m10.abs() * hw + self.m11.abs() * hh;
        let extra_x = (bound_x - hw).max(0.0) + self.tx.abs();
        let extra_y = (bound_y - hh).max(0.0) + self.ty.abs();
        extra_x.max(extra_y)
    }

    pub fn inverse_2x2(&self) -> [f32; 4] {
        let det = self.m00 * self.m11 - self.m01 * self.m10;
        let inv_det = if det.abs() > 1e-6 { 1.0 / det } else { 1.0 };
        [
            self.m11 * inv_det,
            -self.m10 * inv_det,
            -self.m01 * inv_det,
            self.m00 * inv_det,
        ]
    }

    pub fn min_eigenvalue(&self) -> f32 {
        let half_tr = 0.5 * (self.m00 + self.m11);
        let half_diff = 0.5 * (self.m00 - self.m11);
        half_tr - (half_diff * half_diff + self.m01 * self.m01).sqrt()
    }

    pub fn screen_half_extents(&self, hw: f32, hh: f32) -> (f32, f32) {
        (
            self.m00.abs() * hw + self.m01.abs() * hh,
            self.m10.abs() * hw + self.m11.abs() * hh,
        )
    }
}
