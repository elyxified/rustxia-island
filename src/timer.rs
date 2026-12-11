//! Lightweight Pomodoro / Countdown Timer utility for iOS Dynamic Island mode.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct FocusTimer {
    pub total: Duration,
    pub remaining: Duration,
    pub running: bool,
    pub finished: bool,
    last_tick: Option<Instant>,
}

impl Default for FocusTimer {
    fn default() -> Self {
        let d = Duration::from_secs(25 * 60);
        Self {
            total: d,
            remaining: d,
            running: false,
            finished: false,
            last_tick: None,
        }
    }
}

impl FocusTimer {
    pub fn set_minutes(&mut self, mins: u64, auto_start: bool) {
        let d = Duration::from_secs(mins.clamp(1, 240) * 60);
        self.total = d;
        self.remaining = d;
        self.finished = false;
        self.running = auto_start;
        self.last_tick = if auto_start { Some(Instant::now()) } else { None };
    }

    pub fn toggle(&mut self) {
        if self.finished {
            self.remaining = self.total;
            self.finished = false;
        }
        self.running = !self.running;
        self.last_tick = if self.running { Some(Instant::now()) } else { None };
    }

    pub fn reset(&mut self) {
        self.running = false;
        self.finished = false;
        self.remaining = self.total;
        self.last_tick = None;
    }

    pub fn is_active(&self) -> bool {
        self.running || self.finished || self.remaining < self.total
    }

    pub fn progress(&self) -> f32 {
        let tot = self.total.as_secs_f32().max(1.0);
        (1.0 - self.remaining.as_secs_f32() / tot).clamp(0.0, 1.0)
    }

    pub fn formatted(&self) -> String {
        let secs = self.remaining.as_secs();
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.running {
            return false;
        }
        let Some(prev) = self.last_tick else {
            self.last_tick = Some(now);
            return false;
        };
        let dt = now.saturating_duration_since(prev);
        self.last_tick = Some(now);
        if dt >= self.remaining {
            self.remaining = Duration::ZERO;
            self.running = false;
            self.finished = true;
            self.last_tick = None;
            let _ = Command::new("notify-send")
                .args([
                    "-a",
                    "rustxia-island",
                    "-u",
                    "normal",
                    "Timer Finished!",
                    "Your focus session is complete.",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            return true;
        }
        self.remaining -= dt;
        true
    }
}
