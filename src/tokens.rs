//! Exact 1:1 port of Caelestia Shell's `tokens.hpp` and `anim.cpp`.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct CubicSegment {
    pub p0: (f32, f32),
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub p3: (f32, f32),
}

impl CubicSegment {
    #[inline]
    fn eval_x(&self, u: f32) -> f32 {
        let inv = 1.0 - u;
        inv * inv * inv * self.p0.0
            + 3.0 * inv * inv * u * self.c1.0
            + 3.0 * inv * u * u * self.c2.0
            + u * u * u * self.p3.0
    }

    #[inline]
    fn eval_dx(&self, u: f32) -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * (self.c1.0 - self.p0.0)
            + 6.0 * inv * u * (self.c2.0 - self.c1.0)
            + 3.0 * u * u * (self.p3.0 - self.c2.0)
    }

    #[inline]
    fn eval_y(&self, u: f32) -> f32 {
        let inv = 1.0 - u;
        inv * inv * inv * self.p0.1
            + 3.0 * inv * inv * u * self.c1.1
            + 3.0 * inv * u * u * self.c2.1
            + u * u * u * self.p3.1
    }

    fn solve_y_for_x(&self, target_x: f32) -> f32 {
        if target_x <= self.p0.0 {
            return self.p0.1;
        }
        if target_x >= self.p3.0 {
            return self.p3.1;
        }

        let span = (self.p3.0 - self.p0.0).max(1e-6);
        let mut u = ((target_x - self.p0.0) / span).clamp(0.0, 1.0);

        for _ in 0..6 {
            let err = self.eval_x(u) - target_x;
            if err.abs() < 1e-5 {
                return self.eval_y(u);
            }
            let dx = self.eval_dx(u);
            if dx.abs() < 1e-6 {
                break;
            }
            u = (u - err / dx).clamp(0.0, 1.0);
        }

        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..14 {
            let mid = 0.5 * (lo + hi);
            let x = self.eval_x(mid);
            if (x - target_x).abs() < 1e-5 {
                return self.eval_y(mid);
            }
            if x < target_x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.eval_y(0.5 * (lo + hi))
    }
}

#[derive(Debug, Clone)]
pub struct BezierSpline {
    segments: Vec<CubicSegment>,
}

impl BezierSpline {
    pub fn from_points(points: &[f32]) -> Self {
        let mut segments = Vec::with_capacity(points.len() / 6);
        let mut start = (0.0_f32, 0.0_f32);
        let mut i = 0;
        while i + 5 < points.len() {
            let end = (points[i + 4], points[i + 5]);
            segments.push(CubicSegment {
                p0: start,
                c1: (points[i], points[i + 1]),
                c2: (points[i + 2], points[i + 3]),
                p3: end,
            });
            start = end;
            i += 6;
        }
        Self { segments }
    }

    pub fn sample(&self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        for seg in &self.segments {
            if x <= seg.p3.0 || (seg.p3.0 - 1.0).abs() < 1e-6 {
                return seg.solve_y_for_x(x);
            }
        }
        1.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CurveKind {
    Emphasized,
    EmphasizedAccel,
    EmphasizedDecel,
    Standard,
    StandardAccel,
    StandardDecel,
    ExpressiveFastSpatial,
    ExpressiveDefaultSpatial,
    ExpressiveSlowSpatial,
    ExpressiveFastEffects,
    ExpressiveDefaultEffects,
    ExpressiveSlowEffects,
}

impl CurveKind {
    pub fn spline(self) -> BezierSpline {
        match self {
            Self::Emphasized => BezierSpline::from_points(&[
                0.05,
                0.0,
                2.0 / 15.0,
                0.06,
                1.0 / 6.0,
                0.4,
                5.0 / 24.0,
                0.82,
                0.25,
                1.0,
                1.0,
                1.0,
            ]),
            Self::EmphasizedAccel => BezierSpline::from_points(&[0.3, 0.0, 0.8, 0.15, 1.0, 1.0]),
            Self::EmphasizedDecel => BezierSpline::from_points(&[0.05, 0.7, 0.1, 1.0, 1.0, 1.0]),
            Self::Standard => BezierSpline::from_points(&[0.2, 0.0, 0.0, 1.0, 1.0, 1.0]),
            Self::StandardAccel => BezierSpline::from_points(&[0.3, 0.0, 1.0, 1.0, 1.0, 1.0]),
            Self::StandardDecel => BezierSpline::from_points(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]),
            Self::ExpressiveFastSpatial => {
                BezierSpline::from_points(&[0.42, 1.67, 0.21, 0.9, 1.0, 1.0])
            }
            Self::ExpressiveDefaultSpatial => {
                BezierSpline::from_points(&[0.38, 1.21, 0.22, 1.0, 1.0, 1.0])
            }
            Self::ExpressiveSlowSpatial => {
                BezierSpline::from_points(&[0.39, 1.29, 0.35, 0.98, 1.0, 1.0])
            }
            Self::ExpressiveFastEffects => {
                BezierSpline::from_points(&[0.31, 0.94, 0.34, 1.0, 1.0, 1.0])
            }
            Self::ExpressiveDefaultEffects => {
                BezierSpline::from_points(&[0.34, 0.8, 0.34, 1.0, 1.0, 1.0])
            }
            Self::ExpressiveSlowEffects => {
                BezierSpline::from_points(&[0.34, 0.88, 0.34, 1.0, 1.0, 1.0])
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnimValue {
    current: f32,
    start: f32,
    target: f32,
    started_at: Option<Instant>,
    duration: Duration,
    spline: BezierSpline,
}

#[allow(dead_code)]
impl AnimValue {
    pub fn new(initial: f32, duration_ms: u64, curve: CurveKind) -> Self {
        Self {
            current: initial,
            start: initial,
            target: initial,
            started_at: None,
            duration: Duration::from_millis(duration_ms),
            spline: curve.spline(),
        }
    }

    pub fn set_target(&mut self, target: f32, now: Instant, scale: f32) {
        if (self.target - target).abs() < 1e-4 {
            return;
        }
        self.start = self.current;
        self.target = target;
        if scale <= 0.001 || self.duration.is_zero() {
            self.current = target;
            self.started_at = None;
        } else {
            self.started_at = Some(now);
        }
    }

    pub fn set_immediate(&mut self, val: f32) {
        self.current = val;
        self.start = val;
        self.target = val;
        self.started_at = None;
    }

    pub fn update(&mut self, now: Instant, scale: f32) -> bool {
        let Some(started_at) = self.started_at else {
            return false;
        };
        let dur = self.duration.as_secs_f32() * scale.max(0.01);
        let elapsed = now.saturating_duration_since(started_at).as_secs_f32();
        if elapsed >= dur {
            self.current = self.target;
            self.started_at = None;
            return true;
        }
        let t = (elapsed / dur).clamp(0.0, 1.0);
        let eased = self.spline.sample(t);
        self.current = self.start + (self.target - self.start) * eased;
        true
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_animating(&self) -> bool {
        self.started_at.is_some()
    }
}

#[allow(dead_code)]
pub mod rounding {
    pub const EXTRA_SMALL: f32 = 4.0;
    pub const SMALL: f32 = 8.0;
    pub const MEDIUM: f32 = 12.0;
    pub const LARGE: f32 = 16.0;
    pub const LARGE_INCREASED: f32 = 20.0;
    pub const EXTRA_LARGE: f32 = 28.0;
    pub const EXTRA_LARGE_INCREASED: f32 = 32.0;
    pub const EXTRA_EXTRA_LARGE: f32 = 48.0;
}

#[allow(dead_code)]
pub mod spacing {
    pub const EXTRA_SMALL: f32 = 4.0;
    pub const SMALL: f32 = 8.0;
    pub const MEDIUM: f32 = 12.0;
    pub const LARGE: f32 = 16.0;
    pub const LARGE_INCREASED: f32 = 20.0;
    pub const EXTRA_LARGE: f32 = 28.0;
    pub const EXTRA_LARGE_INCREASED: f32 = 32.0;
    pub const EXTRA_EXTRA_LARGE: f32 = 48.0;
}

#[allow(dead_code)]
pub mod padding {
    pub const EXTRA_SMALL: f32 = 4.0;
    pub const SMALL: f32 = 8.0;
    pub const MEDIUM: f32 = 12.0;
    pub const LARGE: f32 = 16.0;
    pub const LARGE_INCREASED: f32 = 20.0;
    pub const EXTRA_LARGE: f32 = 28.0;
    pub const EXTRA_LARGE_INCREASED: f32 = 32.0;
    pub const EXTRA_EXTRA_LARGE: f32 = 48.0;
}

#[allow(dead_code)]
pub mod font_size {
    pub const SMALL: f32 = 11.0;
    pub const SMALLER: f32 = 12.0;
    pub const NORMAL: f32 = 13.0;
    pub const LARGER: f32 = 15.0;
    pub const LARGE: f32 = 18.0;
    pub const EXTRA_LARGE: f32 = 28.0;
}

#[allow(dead_code)]
pub mod durations {
    pub const SMALL: u64 = 200;
    pub const NORMAL: u64 = 400;
    pub const LARGE: u64 = 600;
    pub const EXTRA_LARGE: u64 = 1000;
    pub const EXPRESSIVE_FAST_SPATIAL: u64 = 350;
    pub const EXPRESSIVE_DEFAULT_SPATIAL: u64 = 500;
    pub const EXPRESSIVE_SLOW_SPATIAL: u64 = 650;
    pub const EXPRESSIVE_FAST_EFFECTS: u64 = 150;
    pub const EXPRESSIVE_DEFAULT_EFFECTS: u64 = 200;
    pub const EXPRESSIVE_SLOW_EFFECTS: u64 = 300;
}

#[allow(dead_code)]
pub mod dashboard {
    pub const TAB_INDICATOR_HEIGHT: f32 = 3.0;
    pub const TAB_INDICATOR_SPACING: f32 = 5.0;
    pub const TAB_BAR_HEIGHT: f32 = 50.0;
    pub const FALLBACK_WIDTH: f32 = 854.0;

    pub const USER_WIDTH: f32 = 340.0;
    pub const LOGO_SIZE: f32 = 30.0;
    pub const UPTIME_SIZE: f32 = 30.0;
    pub const DATE_TIME_WIDTH: f32 = 110.0;
    pub const MEDIA_WIDTH: f32 = 200.0;
    pub const MEDIA_PROGRESS_SWEEP: f32 = 180.0;
    pub const MEDIA_PROGRESS_THICKNESS: f32 = 6.0;
    pub const RESOURCE_PROGRESS_THICKNESS: f32 = 6.0;

    pub const MEDIA_COVER_ART_SIZE: f32 = 200.0;
    pub const MEDIA_TAB_WIDTH: f32 = 1000.0;
    pub const MEDIA_TAB_HEIGHT: f32 = 320.0;
    pub const MEDIA_SECTION_WIDTH: f32 = 300.0;

    pub const PERF_HERO_CARD_WIDTH: f32 = 400.0;
    pub const PERF_USAGE_SHAPE_SIZE: f32 = 100.0;
    pub const PERF_STORAGE_TEXT_WIDTH: f32 = 160.0;
    pub const PERF_NETWORK_CARD_WIDTH: f32 = 390.0;
    pub const PERF_NETWORK_CARD_HEIGHT: f32 = 220.0;
    pub const PERF_BATT_WIDTH: f32 = 150.0;
    pub const PERF_BATT_WIDTH_SINGLE: f32 = 400.0;
    pub const PERF_BATT_HEIGHT: f32 = 160.0;

    pub const UTILITIES_WIDTH: f32 = 520.0;
}


/// Momentum-preserving damped harmonic spring for wave-like organic motion.
///
/// Unlike time-based Beziers, reversing target mid-flight preserves current velocity
/// for silky, iOS-grade continuous animation without harsh snaps.
#[derive(Debug, Clone)]
pub struct SpringValue {
    current: f32,
    velocity: f32,
    target: f32,
    stiffness: f32,
    damping: f32,
    epsilon: f32,
    last_tick: Option<Instant>,
    active: bool,
}

#[allow(dead_code)]
impl SpringValue {
    pub fn new(initial: f32, stiffness: f32, damping: f32, epsilon: f32) -> Self {
        Self {
            current: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
            epsilon,
            last_tick: None,
            active: false,
        }
    }

    /// Silky liquid-wave spring with subtle, organic overshoot (ideal for pill width/height/expansion).
    pub fn wave(initial: f32) -> Self {
        Self::new(initial, 235.0, 23.0, 0.002)
    }

    /// Crisp, responsive spring for hover smart-button stretches and metaball splits.
    pub fn snappy(initial: f32) -> Self {
        Self::new(initial, 310.0, 27.5, 0.002)
    }

    /// Critically-damped glide with zero bounce (ideal for seamless auto-hide & visibility).
    pub fn glide(initial: f32) -> Self {
        Self::new(initial, 185.0, 26.5, 0.002)
    }

    pub fn set_target(&mut self, target: f32, now: Instant, anim_scale: f32) {
        if (self.target - target).abs() < self.epsilon * 0.25 {
            return;
        }
        self.target = target;
        if anim_scale <= 0.001 {
            self.current = target;
            self.velocity = 0.0;
            self.active = false;
            self.last_tick = None;
        } else {
            if !self.active {
                self.last_tick = Some(now);
            }
            self.active = true;
        }
    }

    pub fn set_immediate(&mut self, val: f32) {
        self.current = val;
        self.target = val;
        self.velocity = 0.0;
        self.active = false;
        self.last_tick = None;
    }

    pub fn update(&mut self, now: Instant, anim_scale: f32) -> bool {
        if !self.active {
            return false;
        }
        if anim_scale <= 0.001 {
            self.current = self.target;
            self.velocity = 0.0;
            self.active = false;
            self.last_tick = None;
            return true;
        }

        let dt_raw = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0);
        self.last_tick = Some(now);

        // Clamp dt to 50ms and sub-step 4x so spring stays unconditionally smooth & stable
        let total_dt = (dt_raw.clamp(0.001, 0.05)) / anim_scale.max(0.2);
        let sub_dt = total_dt * 0.25;

        for _ in 0..4 {
            let disp = self.current - self.target;
            let accel = -self.stiffness * disp - self.damping * self.velocity;
            self.velocity += accel * sub_dt;
            self.current += self.velocity * sub_dt;
        }

        let err = (self.current - self.target).abs();
        let spd = self.velocity.abs();
        let pos_eps = self.epsilon.max(self.target.abs() * 0.0005);
        if err < pos_eps && spd < pos_eps * 4.0 {
            self.current = self.target;
            self.velocity = 0.0;
            self.active = false;
            self.last_tick = None;
        }
        true
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_animating(&self) -> bool {
        self.active
    }
}
