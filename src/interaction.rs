//! Smart Hover Intent, drag, and shortcut handoff logic.
//!
//! Key UX fix for iOS Dynamic Island mode:
//! - Hovering the compact pill or detached metaball bubble NEVER blows open the full hub before you can click!
//! - Hovering the pill smoothly widens it to reveal inline Smart Action Buttons (`⏮ ⏯ ⏭ ⤢`, `■ Stop`, `⏸/▶`).
//! - Hovering the detached bubble morphs it into a direct Smart Action Capsule (`● 00:42 ■`, `⏱ 24:46 ⏸`, `📂 3 📋`).
//! - Clicking the pill body / cover art / `[⤢]` (or dragging down) smoothly wave-expands the full hub.
//! - Leaving the expanded hub uses a gentle 220ms hysteresis grace period so tiny edge slips don't slam it shut.

use std::time::Instant;

use crate::config::{Config, IslandMode};
use crate::island::Rect;

#[derive(Debug, Clone, Copy)]
pub struct PanelGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub offset_scale: f32,
    pub bubble_rect: Option<Rect>,
}

#[derive(Debug, Default)]
pub struct InteractionState {
    pub pointer_inside: bool,
    pub pointer_x: f32,
    pub pointer_y: f32,
    pub pressed: bool,
    pub drag_start: (f32, f32),
    pub shortcut_active: bool,
    pub tab_drag_active: bool,
    pub tab_drag_start_x: f32,
    pub shelf_drag_candidate: Option<usize>,
    /// Left-drag on detached bubble or multi-activity pill to cycle Pomodoro <-> Recording.
    pub secondary_drag_active: bool,
    pub secondary_drag_origin: (f32, f32),
    /// True when pointer is hovering the iOS compact pill (triggers smart-buttons wave stretch).
    pub hovering_ios_pill: bool,
    /// True when pointer is hovering the iOS detached metaball bubble (morphs bubble into action capsule).
    pub hovering_ios_bubble: bool,
    /// True when pointer is touching the top wake zone while the island is smart-hidden.
    pub hovering_wake_strip: bool,
    /// Grace timer before collapsing an expanded iOS hub after pointer leaves.
    pub ios_leave_grace_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionAction {
    None,
    SetOpen(bool),
}

impl InteractionState {
    pub fn within_panel_width(&self, panel: PanelGeometry, x: f32, cfg: &Config) -> bool {
        let pad = cfg.trigger.horizontal_padding.max(cfg.appearance.rounding);
        let in_main = x >= panel.x - pad && x <= panel.x + panel.width + pad;
        let in_bub = panel
            .bubble_rect
            .map(|b| x >= b.x - 10.0 && x <= b.x + b.w + 10.0)
            .unwrap_or(false);
        in_main || in_bub
    }

    pub fn in_top_panel(&self, panel: PanelGeometry, x: f32, y: f32, cfg: &Config) -> bool {
        if cfg.mode.style == IslandMode::DynamicIsland {
            let main_hit = x >= panel.x - 10.0
                && x <= panel.x + panel.width + 10.0
                && y >= 0.0
                && y <= panel.y + panel.height + 14.0;
            let bub_hit = panel
                .bubble_rect
                .map(|b| {
                    x >= b.x - 10.0
                        && x <= b.x + b.w + 10.0
                        && y >= 0.0
                        && y <= b.y + b.h + 14.0
                })
                .unwrap_or(false);
            return main_hit || bub_hit;
        }

        let min_thickness = if cfg.trigger.show_on_hover {
            cfg.trigger.hover_strip_height.max(2) as f32
        } else {
            cfg.trigger.hover_strip_height.max(10) as f32
        };
        let panel_height = panel.height * (1.0 - panel.offset_scale);
        let active_y = min_thickness.max(cfg.appearance.border_thickness + panel_height);
        y <= active_y && self.within_panel_width(panel, x, cfg)
    }

    pub fn on_pointer_enter(
        &mut self,
        x: f32,
        y: f32,
        panel: PanelGeometry,
        cfg: &Config,
        now: Instant,
    ) -> InteractionAction {
        self.pointer_inside = true;
        self.pointer_x = x;
        self.pointer_y = y;
        self.ios_leave_grace_at = None;
        self.evaluate_motion(x, y, panel, cfg, now)
    }

    pub fn on_pointer_leave(&mut self, cfg: &Config, now: Instant) -> InteractionAction {
        self.pointer_inside = false;
        self.pressed = false;
        self.tab_drag_active = false;
        self.shelf_drag_candidate = None;
        self.secondary_drag_active = false;
        self.hovering_ios_pill = false;
        self.hovering_ios_bubble = false;
        self.hovering_wake_strip = false;

        if cfg.mode.style == IslandMode::DynamicIsland {
            if !self.shortcut_active {
                // Smooth 220ms grace period before collapsing expanded iOS hub
                self.ios_leave_grace_at = Some(now);
            }
            return InteractionAction::None;
        }

        if !self.shortcut_active {
            InteractionAction::SetOpen(false)
        } else {
            InteractionAction::None
        }
    }

    pub fn on_pointer_motion(
        &mut self,
        x: f32,
        y: f32,
        panel: PanelGeometry,
        cfg: &Config,
        now: Instant,
    ) -> InteractionAction {
        self.pointer_x = x;
        self.pointer_y = y;
        self.evaluate_motion(x, y, panel, cfg, now)
    }

    pub fn on_pointer_press(&mut self, x: f32, y: f32) {
        self.pressed = true;
        self.drag_start = (x, y);
        self.pointer_x = x;
        self.pointer_y = y;
        self.ios_leave_grace_at = None;
    }

    pub fn on_pointer_release(&mut self) {
        self.pressed = false;
        self.tab_drag_active = false;
        self.shelf_drag_candidate = None;
        self.secondary_drag_active = false;
    }

    pub fn on_external_open_changed(&mut self, is_open: bool, panel: PanelGeometry, cfg: &Config) {
        self.ios_leave_grace_at = None;
        if is_open {
            let in_area = self.pointer_inside
                && self.in_top_panel(panel, self.pointer_x, self.pointer_y, cfg);
            if !in_area {
                self.shortcut_active = true;
            }
        } else {
            self.shortcut_active = false;
        }
    }

    fn evaluate_motion(
        &mut self,
        x: f32,
        y: f32,
        panel: PanelGeometry,
        cfg: &Config,
        now: Instant,
    ) -> InteractionAction {
        // === iOS Dynamic Island Smart Hover Intent ===
        if cfg.mode.style == IslandMode::DynamicIsland {
            let on_bub = panel
                .bubble_rect
                .map(|b| {
                    x >= b.x - 8.0
                        && x <= b.x + b.w + 8.0
                        && y >= 0.0
                        && y <= b.y + b.h + 10.0
                })
                .unwrap_or(false);
            let on_pill = !on_bub
                && x >= panel.x - 10.0
                && x <= panel.x + panel.width + 10.0
                && y >= 0.0
                && y <= panel.y + panel.height + 12.0;

            self.hovering_ios_bubble = on_bub;
            self.hovering_ios_pill = on_pill;
            self.hovering_wake_strip = y <= 18.0;

            if on_pill || on_bub {
                self.ios_leave_grace_at = None;
                if self.shortcut_active {
                    self.shortcut_active = false;
                }
            } else if !self.pressed && !self.shortcut_active && self.ios_leave_grace_at.is_none() {
                self.ios_leave_grace_at = Some(now);
            }

            // Still allow explicit vertical drag down/up to open/close!
            if self.pressed && self.shelf_drag_candidate.is_none() && !self.secondary_drag_active && (on_pill || self.within_panel_width(panel, x, cfg)) {
                let drag_y = y - self.drag_start.1;
                if drag_y > 22.0 {
                    self.shortcut_active = false;
                    return InteractionAction::SetOpen(true);
                } else if drag_y < -28.0 {
                    self.shortcut_active = false;
                    return InteractionAction::SetOpen(false);
                }
            }

            // NEVER auto-blow-open on simple hover in iOS mode — let the user click Smart Buttons cleanly!
            return InteractionAction::None;
        }

        // === Caelestia Dashboard Mode (Classic Hover / Drag) ===
        if cfg.trigger.show_on_hover {
            let show = self.in_top_panel(panel, x, y, cfg);
            if !self.shortcut_active {
                if !self.pressed {
                    return InteractionAction::SetOpen(show);
                }
            } else if show {
                self.shortcut_active = false;
            }
        }

        if self.pressed
            && self.shelf_drag_candidate.is_none()
            && self.in_top_panel(panel, self.drag_start.0, self.drag_start.1, cfg)
            && self.within_panel_width(panel, x, cfg)
        {
            let drag_y = y - self.drag_start.1;
            let open_thresh = cfg.trigger.drag_threshold.min(24.0);
            if drag_y > open_thresh {
                self.shortcut_active = false;
                return InteractionAction::SetOpen(true);
            } else if drag_y < -cfg.trigger.drag_threshold {
                self.shortcut_active = false;
                return InteractionAction::SetOpen(false);
            }
        }

        InteractionAction::None
    }
}
