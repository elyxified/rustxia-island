//! Dual-mode Island State Machine with Wave Spring Physics, Smart Compact Actions,
//! Detached Smart Action Capsule, and Seamless Auto-Hide / Wake.

use std::time::{Duration, Instant};

use crate::config::{Config, IslandMode, PerfLayout, TabId};
use crate::interaction::PanelGeometry;
use crate::tokens::{
    dashboard, durations, font_size, padding, rounding, spacing, AnimValue, CurveKind, SpringValue,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondaryActivity {
    Recording,
    Timer,
    Shelf,
    IdleInhibit,
}

/// Cached word-wrapped lyric run so 60 FPS lyrics never re-allocate strings per frame.
#[derive(Debug, Clone)]
pub struct CachedWrappedRun {
    pub syl_idx: Option<usize>,
    pub is_background: bool,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct CachedWrappedRow {
    pub runs: Vec<CachedWrappedRun>,
}

pub struct LyricsWrapCache {
    pub version: u64,
    pub active_idx: usize,
    pub inner_w_px: i32,
    pub layouts: Vec<(usize, Vec<CachedWrappedRow>, f32, f32)>,
    pub active_center_y: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IosTab {
    Media,
    Overview,
    Performance,
    Shelf,
    Tools,
    Settings,
}

impl IosTab {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Media => "Media",
            Self::Overview => "WS",
            Self::Performance => "Perf",
            Self::Shelf => "Shelf",
            Self::Tools => "Tools",
            Self::Settings => "Settings",
        }
    }

    pub fn expanded_size(self) -> (f32, f32) {
        match self {
            Self::Media => (680.0, 304.0),
            Self::Overview => (940.0, 356.0),
            Self::Performance => (856.0, 410.0),
            Self::Shelf => (624.0, 296.0),
            Self::Tools => (624.0, 308.0),
            Self::Settings => (756.0, 396.0),
        }
    }
}

/// Summary of active live activities feeding the iOS Dynamic Island wave & auto-hide logic.
#[derive(Debug, Clone, Copy)]
pub struct IosActivitySnapshot {
    pub has_media: bool,
    pub media_playing: bool,
    pub has_secondary: bool,
    pub recording: bool,
    pub timer_active: bool,
    pub timer_running: bool,
    pub shelf_non_empty: bool,
    pub idle_inhibit: bool,
    pub has_osd: bool,
    pub fullscreen_active: bool,
    pub pointer_engaged: bool,
    pub hovering_pill: bool,
    pub hovering_bubble: bool,
    pub hovering_wake: bool,
}

impl IosActivitySnapshot {
    pub fn has_any_live_activity(&self) -> bool {
        self.media_playing
            || self.recording
            || self.timer_running
            || self.shelf_non_empty
            || self.idle_inhibit
            || self.has_osd
    }

    #[allow(dead_code)]
    pub fn active_secondaries(&self) -> Vec<SecondaryActivity> {
        let mut out = Vec::with_capacity(4);
        if self.recording {
            out.push(SecondaryActivity::Recording);
        }
        if self.timer_active {
            out.push(SecondaryActivity::Timer);
        }
        if self.shelf_non_empty {
            out.push(SecondaryActivity::Shelf);
        }
        if self.idle_inhibit {
            out.push(SecondaryActivity::IdleInhibit);
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct RippleEffect {
    pub target_id: InteractiveId,
    pub local_x: f32,
    pub local_y: f32,
    pub started_at: Instant,
    pub end_radius: f32,
}

impl RippleEffect {
    pub fn new(
        target_id: InteractiveId,
        bounds: Rect,
        press_x: f32,
        press_y: f32,
        now: Instant,
    ) -> Self {
        let local_x = (press_x - bounds.x).clamp(0.0, bounds.w);
        let local_y = (press_y - bounds.y).clamp(0.0, bounds.h);
        let d1 = local_x.hypot(local_y);
        let d2 = (bounds.w - local_x).hypot(local_y);
        let d3 = local_x.hypot(bounds.h - local_y);
        let d4 = (bounds.w - local_x).hypot(bounds.h - local_y);
        let end_radius = d1.max(d2).max(d3).max(d4) * 1.3;
        Self {
            target_id,
            local_x,
            local_y,
            started_at: now,
            end_radius,
        }
    }

    pub fn sample(&self, now: Instant) -> Option<(f32, f32)> {
        let dur = Duration::from_millis(durations::EXPRESSIVE_SLOW_EFFECTS * 2).as_secs_f32();
        let elapsed = now.saturating_duration_since(self.started_at).as_secs_f32();
        if elapsed >= dur {
            return None;
        }
        let t = (elapsed / dur).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let rad = self.end_radius * ease;
        let alpha = if t < 0.65 {
            0.12
        } else {
            0.12 * (1.0 - (t - 0.65) / 0.35)
        };
        Some((rad, alpha))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum InteractiveId {
    Tab(usize),
    ToggleSettings,
    IosSwitchTab(IosTab),
    IosExpandHub,
    IosBubbleClick,
    SwitchMode(IslandMode),
    // Settings controls
    SliderOpacity,
    OpacityPreset(u8),
    ToggleTranslucentCards,
    SliderRounding,
    SliderTopOffset,
    ToggleHoverOpen,
    ToggleSmartAutoHide,
    ToggleOverviewFollow,
    ToggleBgShapes,
    SetPerfLayout(PerfLayout),
    #[allow(dead_code)]
    SetPerfWindow(u16),
    PerfWindowDec,
    PerfWindowInc,
    PerfWindowInput,
    ToggleHideInFullscreen,
    Toggle12hClock,
    ToggleClockSeconds,
    SyncNoctaliaNow,
    CycleMprisSource,
    CycleLyricsProvider,
    ToggleLowProfile,
    ToggleIgnoreBrowsers,
    // Dashboard & Media
    CalPrevMonth,
    CalNextMonth,
    CalToday,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    SliderMediaSeek,
    LyricSeekMs(i64),
    // Utilities & Tools
    ToggleWifi,
    ToggleBluetooth,
    ToggleMic,
    ToggleGameMode,
    ToggleDnd,
    ToggleIdleInhibit,
    ToggleRecord,
    ToggleRecordRegion,
    ToggleRecordAudio,
    SliderVolume,
    SliderBrightness,
    ToolScreenshot,
    ToolColorPicker,
    // Pomodoro / Timer
    TimerPreset(u64),
    TimerToggle,
    TimerReset,
    // File Shelf
    ShelfItem(usize),
    ShelfCopyItem(usize),
    ShelfRemoveItem(usize),
    ShelfPasteClipboard,
    ShelfCopyAll,
    ShelfClear,
    OverviewFocusWs(i32),
    OverviewWinItem(usize),
    OverviewCloseWin(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct HitTarget {
    pub id: InteractiveId,
    pub rect: Rect,
    pub radius: f32,
}

pub struct IslandState {
    pub is_open: bool,
    pub active_tab: usize,
    pub settings_open: bool,
    pub ios_tab: IosTab,
    pub drag_over_active: bool,

    pub hovered_target: Option<InteractiveId>,
    pub active_slider: Option<InteractiveId>,
    pub ripples: Vec<RippleEffect>,
    pub hit_targets: Vec<HitTarget>,

    /// Last time any activity or user hover kept the iOS island awake.
    pub last_awake_at: Instant,

    /// Caelestia mode slide scale (0.0 open <-> 1.0 closed)
    pub offset_scale: AnimValue,
    /// iOS Dynamic Island expansion wave spring (0.0 compact pill <-> 1.0 expanded hub)
    pub ios_expand: SpringValue,
    /// iOS Dynamic Island seamless visibility spring (1.0 visible <-> 0.0 smart-hidden)
    pub ios_visibility: SpringValue,
    /// iOS compact pill hover smart-actions wave stretch (0.0 calm <-> 1.0 smart buttons shown)
    pub pill_hover: SpringValue,
    /// iOS secondary metaball bubble separation (0.0 tucked <-> 1.0 detached)
    pub bubble_sep: SpringValue,
    /// iOS detached bubble hover stretch into inline Smart Action Capsule (0.0 circle <-> 1.0 pill)
    pub bubble_expand: SpringValue,

    pub width: SpringValue,
    pub height: SpringValue,
    pub indicator_pos: AnimValue,
    pub indicator_width: AnimValue,
    pub cpu_anim: AnimValue,
    pub mem_anim: AnimValue,
    pub storage_anim: AnimValue,

    pub ios_lyrics_mode: bool,
    /// `(win_idx, address, class, origin_pos, drag_pos, is_dragging)`
    pub dragging_overview_win: Option<(usize, String, String, (f32, f32), (f32, f32), bool)>,
    pub shelf_scroll_offset: usize,
    pub perf_win_editing: bool,
    pub perf_win_buf: String,
    pub perf_win_select_all: bool,
    pub manual_hidden: bool,
    pub active_secondary_idx: usize,
    pub last_scroll_toggle: Option<Instant>,

    pub lyrics_scroll_y: f32,
    pub lyrics_scroll_initialized: bool,
    pub lyrics_wrap_cache: Option<LyricsWrapCache>,
}

impl IslandState {
    pub fn new(cfg: &Config) -> Self {
        let tab_idx = cfg.default_tab_index();
        let (init_w, init_h) = if cfg.mode.style == IslandMode::DynamicIsland {
            (184.0, 34.0)
        } else {
            Self::total_size_for_tab(cfg, tab_idx, false)
        };

        Self {
            is_open: false,
            active_tab: tab_idx,
            settings_open: false,
            ios_tab: IosTab::Media,
            drag_over_active: false,
            hovered_target: None,
            active_slider: None,
            ripples: Vec::new(),
            hit_targets: Vec::with_capacity(48),
            last_awake_at: Instant::now(),
            offset_scale: AnimValue::new(
                1.0,
                durations::EXPRESSIVE_DEFAULT_SPATIAL,
                CurveKind::ExpressiveDefaultSpatial,
            ),
            ios_expand: SpringValue::wave(0.0),
            ios_visibility: SpringValue::glide(1.0),
            pill_hover: SpringValue::snappy(0.0),
            bubble_sep: SpringValue::wave(0.0),
            bubble_expand: SpringValue::snappy(0.0),
            width: SpringValue::wave(init_w),
            height: SpringValue::wave(init_h),
            indicator_pos: AnimValue::new(
                tab_idx as f32,
                durations::EXPRESSIVE_FAST_SPATIAL,
                CurveKind::ExpressiveFastSpatial,
            ),
            indicator_width: AnimValue::new(
                72.0,
                durations::EXPRESSIVE_FAST_SPATIAL,
                CurveKind::ExpressiveFastSpatial,
            ),
            cpu_anim: AnimValue::new(0.0, durations::NORMAL, CurveKind::Emphasized),
            mem_anim: AnimValue::new(0.0, durations::NORMAL, CurveKind::Emphasized),
            storage_anim: AnimValue::new(0.0, durations::NORMAL, CurveKind::Emphasized),
            ios_lyrics_mode: false,
            dragging_overview_win: None,
            shelf_scroll_offset: 0,
            perf_win_editing: false,
            perf_win_buf: String::new(),
            perf_win_select_all: false,
            manual_hidden: false,
            active_secondary_idx: 0,
            last_scroll_toggle: None,
            lyrics_scroll_y: 0.0,
            lyrics_scroll_initialized: false,
            lyrics_wrap_cache: None,
        }
    }

    pub fn total_size_for_tab(cfg: &Config, tab_index: usize, settings_open: bool) -> (f32, f32) {
        let (cw, ch) = if settings_open {
            (680.0, 400.0)
        } else {
            let tab = cfg
                .tabs
                .order
                .get(tab_index)
                .copied()
                .unwrap_or(TabId::Dash);
            tab.content_size()
        };
        let margin = padding::LARGE;
        let tabs_top_margin = (margin - cfg.appearance.border_thickness).clamp(0.0, margin);
        let total_w = cw + margin * 2.0;
        let total_h = dashboard::TAB_BAR_HEIGHT + tabs_top_margin + ch + margin * 2.0;
        (total_w, total_h)
    }

    pub fn max_island_size(cfg: &Config) -> (f32, f32) {
        let mut max_w = dashboard::FALLBACK_WIDTH;
        let mut max_h = 400.0_f32;
        for i in 0..cfg.tabs.order.len() {
            let (w, h) = Self::total_size_for_tab(cfg, i, false);
            max_w = max_w.max(w);
            max_h = max_h.max(h);
        }
        (max_w, max_h)
    }

    /// Updates iOS Dynamic Island wave spring targets:
    /// - Smart Auto-Hide & Fullscreen Auto-Hide (`ios_visibility`)
    /// - Compact Smart Buttons stretch (`pill_hover`)
    /// - Detached Metaball Smart Action Capsule (`bubble_sep` & `bubble_expand`)
    pub fn sync_ios_targets(&mut self, cfg: &Config, act: IosActivitySnapshot, now: Instant) {
        if cfg.mode.style != IslandMode::DynamicIsland {
            return;
        }
        let scale = cfg.effective_anim_scale();
        let expanded = self.is_open || self.drag_over_active;

        // Track last active moment so smart auto-hide waits calmly before tucking away
        if expanded || act.pointer_engaged || act.hovering_wake || act.has_any_live_activity() {
            self.last_awake_at = now;
        }

        // Seamless visibility rule:
        // 1. Always visible when expanded, dragging files, hovering wake/pill/bubble, or OSD peeking.
        // 2. Hidden in fullscreen if `hide_in_fullscreen` is on (unless user intentionally wakes it!).
        // 3. Hidden when completely idle for `auto_hide_delay_secs` if `smart_auto_hide` is on.
        let user_woke = expanded || act.pointer_engaged || act.hovering_wake;
        let want_visible = if self.manual_hidden {
            false
        } else if user_woke || act.has_osd {
            true
        } else if cfg.trigger.hide_in_fullscreen && act.fullscreen_active {
            false
        } else if cfg.trigger.smart_auto_hide && !act.has_any_live_activity() {
            now.saturating_duration_since(self.last_awake_at).as_secs_f32()
                < cfg.trigger.auto_hide_delay_secs.max(0.5)
        } else {
            true
        };

        self.ios_visibility
            .set_target(if want_visible { 1.0 } else { 0.0 }, now, scale);
        self.ios_expand
            .set_target(if expanded { 1.0 } else { 0.0 }, now, scale);

        let want_pill_hover = !expanded && want_visible && act.hovering_pill && !act.has_osd;
        self.pill_hover
            .set_target(if want_pill_hover { 1.0 } else { 0.0 }, now, scale);

        // When media is NOT active, primary recording/timer/shelf sits inside the main pill itself;
        // when media IS active (or multiple live activities coexist), secondary splits into the metaball bubble!
        let show_bubble = !expanded && want_visible && !act.has_osd && act.has_secondary;
        self.bubble_sep
            .set_target(if show_bubble { 1.0 } else { 0.0 }, now, scale);

        let want_bub_expand = show_bubble && act.hovering_bubble;
        self.bubble_expand
            .set_target(if want_bub_expand { 1.0 } else { 0.0 }, now, scale);

        let (tw, th) = if expanded {
            let tab = if self.drag_over_active {
                IosTab::Shelf
            } else {
                self.ios_tab
            };
            tab.expanded_size()
        } else if act.has_osd {
            (274.0, 40.0)
        } else if self.ios_lyrics_mode && act.has_media {
            // One-Line Glowing Lyrics Pill: spacious for full lyric line, stretches on hover for [⏮ ⏯ ⏭]
            if want_pill_hover {
                (520.0, 44.0)
            } else {
                (452.0, 40.0)
            }
        } else if act.has_media {
            // Compact media pill: smoothly stretches on hover for [⏮ ⏯ ⏭] smart controls
            if want_pill_hover {
                (332.0, 42.0)
            } else {
                (292.0, 38.0)
            }
        } else if act.recording || act.timer_active || act.shelf_non_empty {
            if want_pill_hover {
                (252.0, 40.0)
            } else {
                (216.0, 36.0)
            }
        } else if want_pill_hover {
            (236.0, 40.0)
        } else {
            (176.0, 34.0)
        };

        self.width.set_target(tw, now, scale);
        self.height.set_target(th, now, scale);
    }

    pub fn cycle_secondary(&mut self, delta: isize, count: usize, now: Instant, cfg: &Config) {
        if count < 2 {
            return;
        }
        let next = ((self.active_secondary_idx as isize + delta).rem_euclid(count as isize)) as usize;
        self.active_secondary_idx = next;
        // Subtle wave pulse so switching between Pomodoro <-> Recording feels physical!
        let cur_sep = self.bubble_sep.value();
        self.bubble_sep.set_immediate((cur_sep - 0.14).max(0.2));
        self.bubble_sep.set_target(1.0, now, cfg.effective_anim_scale());
        self.last_awake_at = now;
    }

    pub fn set_manual_hidden(&mut self, hidden: bool, now: Instant, cfg: &Config) {
        self.manual_hidden = hidden;
        if hidden {
            self.is_open = false;
            self.ios_expand.set_target(0.0, now, cfg.effective_anim_scale());
            self.ios_visibility.set_target(0.0, now, cfg.effective_anim_scale());
            self.offset_scale.set_target(1.0, now, cfg.effective_anim_scale());
        } else {
            self.last_awake_at = now;
            self.ios_visibility.set_target(1.0, now, cfg.effective_anim_scale());
        }
    }

    pub fn set_open(&mut self, open: bool, now: Instant, cfg: &Config) {
        if self.is_open == open {
            return;
        }
        self.is_open = open;
        self.last_awake_at = now;
        if cfg.mode.style == IslandMode::DynamicIsland {
            self.ios_expand
                .set_target(if open { 1.0 } else { 0.0 }, now, cfg.effective_anim_scale());
            if open {
                self.ios_visibility.set_target(1.0, now, cfg.effective_anim_scale());
            }
        } else {
            self.offset_scale
                .set_target(if open { 0.0 } else { 1.0 }, now, cfg.effective_anim_scale());
        }
    }

    pub fn set_tab(&mut self, index: usize, now: Instant, cfg: &Config) {
        let count = cfg.tabs.order.len();
        if count == 0 {
            return;
        }
        let clamped = index.min(count - 1);
        if self.active_tab != clamped || self.settings_open {
            self.ripples.clear();
        }
        self.active_tab = clamped;
        self.settings_open = false;
        if cfg.mode.style == IslandMode::Caelestia {
            let (w, h) = Self::total_size_for_tab(cfg, clamped, false);
            self.width.set_target(w, now, cfg.effective_anim_scale());
            self.height.set_target(h, now, cfg.effective_anim_scale());
        }
        self.indicator_pos
            .set_target(clamped as f32, now, cfg.effective_anim_scale());
        let label = cfg.tabs.order[clamped].label();
        let target_ind_w = (label.len() as f32 * (font_size::NORMAL * 0.56)).max(46.0);
        self.indicator_width
            .set_target(target_ind_w, now, cfg.effective_anim_scale());
    }

    pub fn set_ios_tab(&mut self, tab: IosTab, now: Instant, cfg: &Config) {
        if self.ios_tab != tab {
            self.ripples.clear();
        }
        self.ios_tab = tab;
        self.settings_open = tab == IosTab::Settings;
        if cfg.mode.style == IslandMode::DynamicIsland && self.is_open {
            let (w, h) = tab.expanded_size();
            self.width.set_target(w, now, cfg.effective_anim_scale());
            self.height.set_target(h, now, cfg.effective_anim_scale());
        }
    }

    pub fn toggle_settings(&mut self, now: Instant, cfg: &Config) {
        self.ripples.clear();
        if cfg.mode.style == IslandMode::DynamicIsland {
            if self.is_open && self.ios_tab == IosTab::Settings {
                self.set_ios_tab(IosTab::Media, now, cfg);
            } else {
                self.set_open(true, now, cfg);
                self.set_ios_tab(IosTab::Settings, now, cfg);
            }
        } else {
            self.settings_open = !self.settings_open;
            self.set_open(true, now, cfg);
            let (w, h) = Self::total_size_for_tab(cfg, self.active_tab, self.settings_open);
            self.width.set_target(w, now, cfg.effective_anim_scale());
            self.height.set_target(h, now, cfg.effective_anim_scale());
        }
    }

    pub fn step_tab(&mut self, delta: isize, now: Instant, cfg: &Config) {
        if cfg.mode.style == IslandMode::DynamicIsland {
            let order = [IosTab::Media, IosTab::Performance, IosTab::Shelf, IosTab::Tools, IosTab::Overview, IosTab::Settings];
            let cur = order.iter().position(|&t| t == self.ios_tab).unwrap_or(0) as isize;
            let next = (cur + delta).clamp(0, (order.len() - 1) as isize) as usize;
            self.set_ios_tab(order[next], now, cfg);
            return;
        }
        let count = cfg.tabs.order.len() as isize;
        if count == 0 {
            return;
        }
        let next = (self.active_tab as isize + delta).clamp(0, count - 1) as usize;
        self.set_tab(next, now, cfg);
    }

    pub fn sync_config(&mut self, cfg: &Config, now: Instant) {
        let count = cfg.tabs.order.len().max(1);
        if self.active_tab >= count {
            self.active_tab = count - 1;
        }
        self.last_awake_at = now;
        if cfg.mode.style == IslandMode::Caelestia {
            let (w, h) = Self::total_size_for_tab(cfg, self.active_tab, self.settings_open);
            self.width.set_target(w, now, cfg.effective_anim_scale());
            self.height.set_target(h, now, cfg.effective_anim_scale());
            self.offset_scale.set_target(
                if self.is_open { 0.0 } else { 1.0 },
                now,
                cfg.effective_anim_scale(),
            );
        } else {
            self.offset_scale.set_immediate(0.0);
            self.ios_visibility.set_target(1.0, now, cfg.effective_anim_scale());
            self.ios_expand.set_target(
                if self.is_open { 1.0 } else { 0.0 },
                now,
                cfg.effective_anim_scale(),
            );
            let (w, h) = if self.is_open {
                self.ios_tab.expanded_size()
            } else {
                (176.0, 34.0)
            };
            self.width.set_target(w, now, cfg.effective_anim_scale());
            self.height.set_target(h, now, cfg.effective_anim_scale());
        }
        self.indicator_pos
            .set_target(self.active_tab as f32, now, cfg.effective_anim_scale());
    }

    pub fn trigger_ripple(&mut self, id: InteractiveId, rect: Rect, px: f32, py: f32, now: Instant) {
        self.ripples
            .push(RippleEffect::new(id, rect, px, py, now));
        if self.ripples.len() > 6 {
            self.ripples.remove(0);
        }
    }

    pub fn update(&mut self, now: Instant, cfg: &Config) -> bool {
        let scale = cfg.effective_anim_scale();
        let mut changed = false;
        changed |= self.offset_scale.update(now, scale);
        changed |= self.ios_expand.update(now, scale);
        changed |= self.ios_visibility.update(now, scale);
        changed |= self.pill_hover.update(now, scale);
        changed |= self.bubble_sep.update(now, scale);
        changed |= self.bubble_expand.update(now, scale);
        changed |= self.width.update(now, scale);
        changed |= self.height.update(now, scale);
        changed |= self.indicator_pos.update(now, scale);
        changed |= self.indicator_width.update(now, scale);
        changed |= self.cpu_anim.update(now, scale);
        changed |= self.mem_anim.update(now, scale);
        changed |= self.storage_anim.update(now, scale);

        let before = self.ripples.len();
        self.ripples.retain(|r| r.sample(now).is_some());
        if !self.ripples.is_empty() || self.ripples.len() != before {
            changed = true;
        }
        changed
    }

    pub fn is_animating(&self) -> bool {
        self.offset_scale.is_animating()
            || self.ios_expand.is_animating()
            || self.ios_visibility.is_animating()
            || self.pill_hover.is_animating()
            || self.bubble_sep.is_animating()
            || self.bubble_expand.is_animating()
            || self.width.is_animating()
            || self.height.is_animating()
            || self.indicator_pos.is_animating()
            || self.indicator_width.is_animating()
            || self.cpu_anim.is_animating()
            || self.mem_anim.is_animating()
            || self.storage_anim.is_animating()
            || !self.ripples.is_empty()
    }

    pub fn is_visible(&self, cfg: &Config) -> bool {
        if cfg.mode.style == IslandMode::DynamicIsland {
            self.ios_visibility.value() > 0.01
        } else {
            self.offset_scale.value() < 0.999
        }
    }

    pub fn opacity(&self, cfg: &Config) -> f32 {
        if cfg.mode.style == IslandMode::DynamicIsland {
            self.ios_visibility.value().clamp(0.0, 1.0)
        } else {
            (1.0 - self.offset_scale.value()).clamp(0.0, 1.0)
        }
    }

    pub fn island_rect(&self, surface_w: f32, cfg: &Config) -> Rect {
        let base_w = self.width.value().max(1.0);
        let base_h = self.height.value().max(1.0);
        if cfg.mode.style == IslandMode::DynamicIsland {
            let vis = self.ios_visibility.value().clamp(0.0, 1.0);
            // Smooth wave shrink & upward glide when smart-hiding
            let w = base_w * (0.68 + 0.32 * vis);
            let h = base_h * (0.55 + 0.45 * vis);
            let x = (surface_w - w) * 0.5;
            let rest_y = cfg.appearance.ios_top_offset.clamp(0.0, 48.0);
            let hidden_y = -h - 8.0;
            let y = hidden_y + (rest_y - hidden_y) * vis;
            Rect { x, y, w, h }
        } else {
            let x = (surface_w - base_w) * 0.5;
            let y = cfg.appearance.border_thickness + (-base_h - 5.0) * self.offset_scale.value();
            Rect {
                x,
                y,
                w: base_w,
                h: base_h,
            }
        }
    }

    /// Detached Smart Action Capsule geometry `(cx, cy, hw, hh)` in iOS Dynamic Island mode.
    /// Starts as a compact circular metaball (`hw == hh`) and smoothly stretches into an interactive
    /// action capsule (`hw ~ 60px`) when hovered so you can click Stop / Pause directly!
    pub fn ios_bubble_capsule(&self, surface_w: f32, cfg: &Config) -> Option<(f32, f32, f32, f32)> {
        if cfg.mode.style != IslandMode::DynamicIsland {
            return None;
        }
        let vis = self.ios_visibility.value().clamp(0.0, 1.0);
        let sep = self.bubble_sep.value().clamp(0.0, 1.2);
        if sep <= 0.01 || vis <= 0.02 {
            return None;
        }
        let pill = self.island_rect(surface_w, cfg);
        let b_exp = self.bubble_expand.value().clamp(0.0, 1.15);
        let hh = (pill.h * 0.5).min(19.0) * sep.clamp(0.0, 1.0);
        let hw = hh + b_exp.max(0.0) * 42.0; // 19 -> 61 (width 38px -> 122px action pill!)
        let base_gap = if cfg.appearance.ios_top_offset <= 0.5 { 20.0 } else { 10.0 };
        let gap = base_gap * sep.clamp(0.0, 1.0);
        let cx = pill.x + pill.w + gap + hw - (1.0 - sep.clamp(0.0, 1.0)) * 12.0;
        let cy = pill.y + pill.h * 0.5;
        Some((cx, cy, hw, hh))
    }

    pub fn panel_geometry(&self, surface_w: f32, cfg: &Config) -> PanelGeometry {
        let r = self.island_rect(surface_w, cfg);
        let bubble_rect = self
            .ios_bubble_capsule(surface_w, cfg)
            .map(|(cx, cy, hw, hh)| Rect {
                x: cx - hw,
                y: cy - hh,
                w: hw * 2.0,
                h: hh * 2.0,
            });
        PanelGeometry {
            x: r.x,
            y: r.y,
            width: r.w,
            height: r.h,
            offset_scale: if cfg.mode.style == IslandMode::DynamicIsland {
                0.0
            } else {
                self.offset_scale.value()
            },
            bubble_rect,
        }
    }

    pub fn tab_rects(&self, surface_w: f32, cfg: &Config) -> Vec<Rect> {
        let count = cfg.tabs.order.len();
        if count == 0 {
            return Vec::new();
        }
        let island = self.island_rect(surface_w, cfg);
        let margin = padding::LARGE;
        let top_margin = (margin - cfg.appearance.border_thickness).clamp(0.0, margin);
        let bar_x = island.x + margin;
        let bar_y = island.y + top_margin;
        let bar_w = (island.w - margin * 2.0 - 44.0).max(1.0);
        let slot_w = bar_w / count as f32;

        (0..count)
            .map(|i| Rect {
                x: bar_x + slot_w * i as f32,
                y: bar_y,
                w: slot_w,
                h: dashboard::TAB_BAR_HEIGHT - 4.0,
            })
            .collect()
    }

    pub fn caelestia_settings_btn_rect(&self, surface_w: f32, cfg: &Config) -> Rect {
        let island = self.island_rect(surface_w, cfg);
        let margin = padding::LARGE;
        let top_margin = (margin - cfg.appearance.border_thickness).clamp(0.0, margin);
        Rect {
            x: island.x + island.w - margin - 36.0,
            y: island.y + top_margin + 4.0,
            w: 36.0,
            h: 36.0,
        }
    }

    pub fn content_rect(&self, surface_w: f32, cfg: &Config) -> Rect {
        let island = self.island_rect(surface_w, cfg);
        let margin = padding::LARGE;
        let top_margin = (margin - cfg.appearance.border_thickness).clamp(0.0, margin);
        let y = island.y + top_margin + dashboard::TAB_BAR_HEIGHT + spacing::MEDIUM;
        let h = (island.y + island.h - margin - y).max(0.0);
        Rect {
            x: island.x + margin,
            y,
            w: (island.w - margin * 2.0).max(0.0),
            h,
        }
    }

    pub fn input_region(&self, surface_w: f32, surface_h: f32, cfg: &Config) -> (i32, i32, i32, i32) {
        if cfg.mode.style == IslandMode::DynamicIsland {
            // When manually hidden via IPC, leave zero input region (100% click-through!)
            if self.manual_hidden && self.ios_visibility.value() <= 0.02 {
                return (0, 0, 0, 0);
            }
            // When smart-hidden, keep a sleek centered top-edge wake strip so hovering top-center glides it down!
            if self.ios_visibility.value() <= 0.05 {
                let wake_w = 240.0_f32.min(surface_w);
                let x0 = ((surface_w - wake_w) * 0.5).max(0.0);
                let wake_h = cfg.trigger.hover_strip_height.max(6) as f32;
                return (
                    x0.floor() as i32,
                    0,
                    wake_w.ceil().max(1.0) as i32,
                    wake_h.ceil().max(1.0) as i32,
                );
            }

            let pill = self.island_rect(surface_w, cfg);
            let ear_pad = if cfg.appearance.ios_top_offset <= 0.5 { 26.0 } else { 10.0 };
            let mut x0 = (pill.x - ear_pad).max(0.0);
            let mut x1 = (pill.x + pill.w + ear_pad).min(surface_w);
            if let Some((bcx, _, bhw, _)) = self.ios_bubble_capsule(surface_w, cfg) {
                x0 = x0.min((bcx - bhw - 10.0).max(0.0));
                x1 = x1.max((bcx + bhw + 10.0).min(surface_w));
            }
            let h = (pill.y + pill.h + 12.0).clamp(8.0, surface_h);
            return (
                x0.floor() as i32,
                0,
                (x1 - x0).ceil().max(1.0) as i32,
                h.ceil().max(1.0) as i32,
            );
        }

        let pad = cfg.trigger.horizontal_padding.max(cfg.appearance.rounding);
        let w = self.width.value();
        let x0 = ((surface_w - w) * 0.5 - pad).max(0.0);
        let x1 = ((surface_w + w) * 0.5 + pad).min(surface_w);

        let min_h = if cfg.trigger.show_on_hover {
            cfg.trigger.hover_strip_height.max(2) as f32
        } else {
            cfg.trigger.hover_strip_height.max(10) as f32
        };
        let visible_h = self.height.value() * (1.0 - self.offset_scale.value());
        let h = if self.is_visible(cfg) {
            (cfg.appearance.border_thickness + visible_h + rounding::SMALL).min(surface_h)
        } else {
            min_h.max(cfg.appearance.border_thickness)
        };

        (
            x0.floor() as i32,
            0,
            (x1 - x0).ceil().max(1.0) as i32,
            h.ceil().max(1.0) as i32,
        )
    }
}
