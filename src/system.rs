//! Lightweight, event-gated Linux system providers for Dash, Media, Performance & Utilities.
//!
//! Zero-dGPU-wake design:
//! - GPU stats read strictly from active integrated GPU DRM/sysfs nodes (never wakes sleeping NVIDIA dGPUs).
//! - All telemetry polling is paused while the island is closed (0.0% idle CPU).

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate};

pub const NET_HISTORY_LEN: usize = 1100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
}

#[derive(Debug, Clone)]
pub struct OsdState {
    pub kind: OsdKind,
    pub value: f32,
    pub muted: bool,
    pub expires_at: Instant,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderBackend {
    KdeSpectacle,
    GpuScreenRecorder,
    WlScreenrec,
    WfRecorder,
    None,
}

pub fn is_kde_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_uppercase()
        .contains("KDE")
}

impl RecorderBackend {
    pub fn detect() -> Self {
        // KWin (KDE Plasma 6) does not implement wlr-screencopy, so wf-recorder/wl-screenrec
        // cannot capture on KDE. Use built-in Spectacle or portal-based gpu-screen-recorder.
        if is_kde_session() {
            if cmd_exists("spectacle") {
                return Self::KdeSpectacle;
            }
            if cmd_exists("gpu-screen-recorder") {
                return Self::GpuScreenRecorder;
            }
            return Self::None;
        }
        if cmd_exists("gpu-screen-recorder") {
            Self::GpuScreenRecorder
        } else if cmd_exists("wl-screenrec") {
            Self::WlScreenrec
        } else if cmd_exists("wf-recorder") {
            Self::WfRecorder
        } else {
            Self::None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::KdeSpectacle => "spectacle (KDE)",
            Self::GpuScreenRecorder => "gpu-screen-recorder",
            Self::WlScreenrec => "wl-screenrec",
            Self::WfRecorder => "wf-recorder",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DashTelemetry {
    pub wm_name: String,
    pub uptime_short: String,
    pub cpu_name: String,
    pub cpu_pct: f32,
    pub cpu_temp_c: f32,
    pub gpu_name: String,
    pub gpu_pct: f32,
    pub gpu_temp_c: f32,
    pub mem_pct: f32,
    pub mem_used_gib: f32,
    pub mem_total_gib: f32,
    pub storage_pct: f32,
    pub storage_used_gib: f32,
    pub storage_total_gib: f32,
    pub net_down_bps: f64,
    pub net_up_bps: f64,
    pub cpu_hist: VecDeque<f32>,
    pub gpu_hist: VecDeque<f32>,
    pub mem_hist: VecDeque<f32>,
    pub net_down_hist: VecDeque<f32>,
    pub net_up_hist: VecDeque<f32>,
    pub battery_present: bool,
    pub battery_pct: f32,
    pub battery_charging: bool,
    pub battery_full: bool,
    pub battery_time_str: String,
    pub media_title: String,
    pub media_artist: String,
    pub media_album: String,
    pub media_art_url: String,
    pub media_playing: bool,
    pub media_pos_sec: f64,
    pub media_len_sec: f64,
    pub media_progress: f32,
    pub media_polled_at: Instant,
    pub mpris_players: Vec<String>,
    pub active_mpris_player: String,
    pub fullscreen_active: bool,
}

impl Default for DashTelemetry {
    fn default() -> Self {
        Self {
            wm_name: read_wm_name(),
            uptime_short: read_uptime_short(),
            cpu_name: read_cpu_model(),
            cpu_pct: 0.0,
            cpu_temp_c: 0.0,
            gpu_name: read_igpu_name(),
            gpu_pct: 0.0,
            gpu_temp_c: 0.0,
            mem_pct: 0.0,
            mem_used_gib: 0.0,
            mem_total_gib: 0.0,
            storage_pct: 0.0,
            storage_used_gib: 0.0,
            storage_total_gib: 0.0,
            net_down_bps: 0.0,
            net_up_bps: 0.0,
            cpu_hist: VecDeque::with_capacity(NET_HISTORY_LEN),
            gpu_hist: VecDeque::with_capacity(NET_HISTORY_LEN),
            mem_hist: VecDeque::with_capacity(NET_HISTORY_LEN),
            net_down_hist: VecDeque::with_capacity(NET_HISTORY_LEN),
            net_up_hist: VecDeque::with_capacity(NET_HISTORY_LEN),
            battery_present: false,
            battery_pct: 1.0,
            battery_charging: false,
            battery_full: false,
            battery_time_str: "...".into(),
            media_title: "Nothing Playing".into(),
            media_artist: "No media active".into(),
            media_album: String::new(),
            media_art_url: String::new(),
            media_playing: false,
            media_pos_sec: 0.0,
            media_len_sec: 0.0,
            media_progress: 0.0,
            media_polled_at: Instant::now(),
            mpris_players: Vec::new(),
            active_mpris_player: String::new(),
            fullscreen_active: false,
        }
    }
}

impl DashTelemetry {
    /// Smoothly interpolated playback position (for synced lyrics & wavy seekbar at 60 FPS).
    pub fn live_media_pos_sec(&self) -> f64 {
        let base = if self.media_playing {
            self.media_pos_sec + self.media_polled_at.elapsed().as_secs_f64()
        } else {
            self.media_pos_sec
        };
        if self.media_len_sec > 0.0 {
            base.clamp(0.0, self.media_len_sec)
        } else {
            base.max(0.0)
        }
    }

    pub fn live_media_progress(&self) -> f32 {
        if self.media_len_sec > 0.0 {
            (self.live_media_pos_sec() / self.media_len_sec).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    pub fn mpris_badge_label(&self, preferred: &str) -> String {
        let pref = preferred.trim();
        let active = friendly_player_name(&self.active_mpris_player);
        if pref.is_empty() || pref.eq_ignore_ascii_case("auto") {
            if active.is_empty() {
                "Auto".into()
            } else {
                format!("Auto · {active}")
            }
        } else if active.is_empty() {
            format!("{} (idle)", friendly_player_name(pref))
        } else {
            active
        }
    }
}

#[derive(Debug, Clone)]
pub struct UtilitiesState {
    pub wifi_enabled: bool,
    pub bluetooth_enabled: bool,
    pub mic_muted: bool,
    pub volume_pct: f32,
    pub volume_muted: bool,
    pub brightness_pct: f32,
    pub idle_inhibit: bool,
    pub idle_since: Option<String>,
    pub game_mode: bool,
    pub dnd: bool,
    pub recording: bool,
    pub selecting_region: bool,
    pub record_region: bool,
    pub record_audio: bool,
    pub record_started: Option<Instant>,
    pub recorder_backend: RecorderBackend,
    pub record_status: String,
}

impl UtilitiesState {
    pub fn record_elapsed_str(&self) -> Option<String> {
        let started = self.record_started?;
        let secs = started.elapsed().as_secs();
        Some(format!("{:02}:{:02}", secs / 60, secs % 60))
    }
}

impl Default for UtilitiesState {
    fn default() -> Self {
        let backend = RecorderBackend::detect();
        let status = match backend {
            RecorderBackend::None => "Install gpu-screen-recorder or wf-recorder".into(),
            b => format!("Ready ({})", b.name()),
        };
        Self {
            wifi_enabled: true,
            bluetooth_enabled: false,
            mic_muted: false,
            volume_pct: 0.65,
            volume_muted: false,
            brightness_pct: 0.80,
            idle_inhibit: false,
            idle_since: None,
            game_mode: false,
            dnd: false,
            recording: false,
            selecting_region: false,
            record_region: false,
            record_audio: false,
            record_started: None,
            recorder_backend: backend,
            record_status: status,
        }
    }
}

struct SharedRecorder {
    child: Option<Child>,
    started: Option<Instant>,
    selecting: bool,
    output_path: Option<PathBuf>,
    status: String,
}

pub struct SystemBackend {
    pub dash: DashTelemetry,
    pub utils: UtilitiesState,
    pub calendar_year: i32,
    pub calendar_month: u32,
    prev_cpu: Option<(u64, u64)>,
    prev_net: Option<(u64, u64, Instant)>,
    last_dash_poll: Instant,
    last_storage_poll: Instant,
    last_utils_poll: Instant,
    inhibit_child: Option<Child>,
    shared_rec: Arc<Mutex<SharedRecorder>>,
    pending_shelf_paths: Arc<Mutex<Vec<PathBuf>>>,
    bg_dash: Arc<Mutex<Option<DashTelemetry>>>,
    bg_dash_busy: Arc<std::sync::atomic::AtomicBool>,
    pub preferred_player: String,
    pub ignore_browsers: bool,
    pub active_osd: Option<OsdState>,
    last_known_vol: Option<(f32, bool)>,
    last_known_bri: Option<f32>,
    bg_osd: Arc<Mutex<Option<(Option<(f32, bool)>, Option<f32>, bool)>>>,
}

impl SystemBackend {
    pub fn new() -> Self {
        let now = Local::now();
        let utils = UtilitiesState::default();
        let initial_status = utils.record_status.clone();
        let mut backend = Self {
            dash: DashTelemetry::default(),
            utils,
            calendar_year: now.year(),
            calendar_month: now.month(),
            prev_cpu: read_cpu_ticks(),
            prev_net: read_net_bytes().map(|(rx, tx)| (rx, tx, Instant::now())),
            last_dash_poll: Instant::now() - Duration::from_secs(10),
            last_storage_poll: Instant::now() - Duration::from_secs(30),
            last_utils_poll: Instant::now() - Duration::from_secs(10),
            inhibit_child: None,
            pending_shelf_paths: Arc::new(Mutex::new(Vec::new())),
            shared_rec: Arc::new(Mutex::new(SharedRecorder {
                child: None,
                started: None,
                selecting: false,
                output_path: None,
                status: initial_status,
            })),
            bg_dash: Arc::new(Mutex::new(None)),
            bg_dash_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            preferred_player: "auto".into(),
            ignore_browsers: false,
            active_osd: None,
            last_known_vol: None,
            last_known_bri: None,
            bg_osd: Arc::new(Mutex::new(None)),
        };
        backend.refresh_dash_now();
        backend.refresh_utils_now();
        backend
    }

    pub fn step_calendar_month(&mut self, delta: i32) {
        let mut m = self.calendar_month as i32 + delta;
        let mut y = self.calendar_year;
        while m > 12 {
            m -= 12;
            y += 1;
        }
        while m < 1 {
            m += 12;
            y -= 1;
        }
        self.calendar_year = y;
        self.calendar_month = m as u32;
    }

    pub fn reset_calendar_today(&mut self) {
        let now = Local::now();
        self.calendar_year = now.year();
        self.calendar_month = now.month();
    }

    pub fn calendar_title(&self) -> String {
        let date = NaiveDate::from_ymd_opt(self.calendar_year, self.calendar_month, 1)
            .unwrap_or_else(|| Local::now().date_naive());
        date.format("%B %Y").to_string()
    }

    pub fn calendar_cells(&self) -> Vec<(u32, bool, bool, bool)> {
        let today = Local::now().date_naive();
        let first = NaiveDate::from_ymd_opt(self.calendar_year, self.calendar_month, 1)
            .unwrap_or(today);
        let offset = first.weekday().num_days_from_sunday() as i64;
        let start = first - chrono::Duration::days(offset);

        let mut cells = Vec::with_capacity(42);
        for i in 0..42 {
            let d = start + chrono::Duration::days(i);
            let is_curr = d.month() == self.calendar_month && d.year() == self.calendar_year;
            let is_today = d == today;
            let wd = d.weekday().num_days_from_sunday();
            let is_weekend = wd == 0 || wd == 6;
            cells.push((d.day(), is_curr, is_today, is_weekend));
        }
        cells
    }

    /// Non-blocking telemetry poll: syncs latest background snapshot without stalling 60 FPS frames.
    /// When `need_hw_stats` is false (iOS pill mode), skips `/proc` & `df` completely to minimize CPU!
    pub fn poll_dash_if_due(&mut self, need_hw_stats: bool, interval_ms: u64, low_profile: bool) -> bool {
        let mut updated = false;
        if let Ok(mut bg) = self.bg_dash.lock() {
            if let Some(snap) = bg.take() {
                self.dash.media_title = snap.media_title;
                self.dash.media_artist = snap.media_artist;
                self.dash.media_album = snap.media_album;
                self.dash.media_art_url = snap.media_art_url;
                self.dash.media_playing = snap.media_playing;
                self.dash.media_pos_sec = snap.media_pos_sec;
                self.dash.media_len_sec = snap.media_len_sec;
                self.dash.media_progress = snap.media_progress;
                self.dash.media_polled_at = snap.media_polled_at;
                self.dash.mpris_players = snap.mpris_players;
                self.dash.active_mpris_player = snap.active_mpris_player;
                self.dash.storage_pct = snap.storage_pct;
                self.dash.storage_used_gib = snap.storage_used_gib;
                self.dash.storage_total_gib = snap.storage_total_gib;
                updated = true;
            }
        }

        let osd_snap = self.bg_osd.lock().ok().and_then(|mut g| g.take());
        if let Some((vol_opt, bri_opt, is_fs)) = osd_snap {
                self.dash.fullscreen_active = is_fs;
                if let Some((v, m)) = vol_opt {
                    if let Some((pv, pm)) = self.last_known_vol {
                        if (v - pv).abs() > 0.015 || m != pm {
                            self.utils.volume_pct = v;
                            self.utils.volume_muted = m;
                            self.trigger_osd(OsdKind::Volume, v, m);
                            updated = true;
                        }
                    } else {
                        self.utils.volume_pct = v;
                        self.utils.volume_muted = m;
                    }
                    self.last_known_vol = Some((v, m));
                }
                if let Some(b) = bri_opt {
                    if let Some(pb) = self.last_known_bri {
                        if (b - pb).abs() > 0.015 {
                            self.utils.brightness_pct = b;
                            self.trigger_osd(OsdKind::Brightness, b, false);
                            updated = true;
                        }
                    } else {
                        self.utils.brightness_pct = b;
                    }
                    self.last_known_bri = Some(b);
                }
        }

        if let Some(ref osd) = self.active_osd {
            if Instant::now() >= osd.expires_at {
                self.active_osd = None;
                updated = true;
            }
        }

        if self.last_dash_poll.elapsed() < Duration::from_millis(interval_ms) {
            return updated;
        }

        let now = Instant::now();
        self.last_dash_poll = now;
        if need_hw_stats {
        self.dash.uptime_short = read_uptime_short();
        if let Some((idle, total)) = read_cpu_ticks() {
            if let Some((prev_idle, prev_total)) = self.prev_cpu {
                let d_total = total.saturating_sub(prev_total);
                let d_idle = idle.saturating_sub(prev_idle);
                if d_total > 0 {
                    self.dash.cpu_pct =
                        ((d_total.saturating_sub(d_idle)) as f32 / d_total as f32).clamp(0.0, 1.0);
                }
            }
            self.prev_cpu = Some((idle, total));
        }
        self.dash.cpu_temp_c = read_cpu_temp();
        let (gpu_pct, gpu_temp) = read_igpu_stats();
        self.dash.gpu_pct = gpu_pct;
        self.dash.gpu_temp_c = if gpu_temp > 1.0 { gpu_temp } else { self.dash.cpu_temp_c };
        let (m_pct, m_used, m_tot) = read_mem_stats();
        self.dash.mem_pct = m_pct;
        self.dash.mem_used_gib = m_used;
        self.dash.mem_total_gib = m_tot;
        if self.dash.cpu_hist.len() >= NET_HISTORY_LEN {
            self.dash.cpu_hist.pop_front();
        }
        if self.dash.gpu_hist.len() >= NET_HISTORY_LEN {
            self.dash.gpu_hist.pop_front();
        }
        if self.dash.mem_hist.len() >= NET_HISTORY_LEN {
            self.dash.mem_hist.pop_front();
        }
        self.dash.cpu_hist.push_back(self.dash.cpu_pct);
        self.dash.gpu_hist.push_back(self.dash.gpu_pct);
        self.dash.mem_hist.push_back(self.dash.mem_pct);
        if let Some((rx, tx)) = read_net_bytes() {
            if let Some((prx, ptx, pt)) = self.prev_net {
                let dt = now.saturating_duration_since(pt).as_secs_f64().max(0.1);
                let down = rx.saturating_sub(prx) as f64 / dt;
                let up = tx.saturating_sub(ptx) as f64 / dt;
                self.dash.net_down_bps = down;
                self.dash.net_up_bps = up;
                if self.dash.net_down_hist.len() >= NET_HISTORY_LEN {
                    self.dash.net_down_hist.pop_front();
                }
                if self.dash.net_up_hist.len() >= NET_HISTORY_LEN {
                    self.dash.net_up_hist.pop_front();
                }
                self.dash.net_down_hist.push_back(down as f32);
                self.dash.net_up_hist.push_back(up as f32);
            }
            self.prev_net = Some((rx, tx, now));
        }
        poll_battery(&mut self.dash);
        }

        let need_df = need_hw_stats && self.last_storage_poll.elapsed() >= Duration::from_secs(15);
        if need_df {
            self.last_storage_poll = now;
        }
        let prev_storage = (
            self.dash.storage_pct,
            self.dash.storage_used_gib,
            self.dash.storage_total_gib,
        );

        // Spawn non-blocking background fetch: single `playerctl -a` + zero-fork sysfs brightness!
        if !self.bg_dash_busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let slot = Arc::clone(&self.bg_dash);
            let osd_slot = Arc::clone(&self.bg_osd);
            let busy = Arc::clone(&self.bg_dash_busy);
            let pref = self.preferred_player.clone();
            let ign_br = self.ignore_browsers;
            thread::Builder::new()
                .name("rustxia-dash-poll".into())
                .spawn(move || {
                    let mut tmp = DashTelemetry::default();
                    if need_df {
                        let (sp, su, st) = read_storage_stats();
                        tmp.storage_pct = sp;
                        tmp.storage_used_gib = su;
                        tmp.storage_total_gib = st;
                    } else {
                        tmp.storage_pct = prev_storage.0;
                        tmp.storage_used_gib = prev_storage.1;
                        tmp.storage_total_gib = prev_storage.2;
                    }
                    poll_mpris(&mut tmp, &pref, ign_br);
                    let (vol, bri) = if low_profile {
                        (None, None)
                    } else {
                        (read_volume_quick(), read_brightness_quick())
                    };
                    let is_fs = query_fullscreen_active();
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(tmp);
                    }
                    if let Ok(mut og) = osd_slot.lock() {
                        *og = Some((vol, bri, is_fs));
                    }
                    busy.store(false, std::sync::atomic::Ordering::SeqCst);
                })
                .ok();
        }
        true
    }

    pub fn refresh_dash_now(&mut self) {
        let now = Instant::now();
        self.last_dash_poll = now;
        self.dash.uptime_short = read_uptime_short();

        if let Some((idle, total)) = read_cpu_ticks() {
            if let Some((prev_idle, prev_total)) = self.prev_cpu {
                let d_total = total.saturating_sub(prev_total);
                let d_idle = idle.saturating_sub(prev_idle);
                if d_total > 0 {
                    self.dash.cpu_pct =
                        ((d_total.saturating_sub(d_idle)) as f32 / d_total as f32).clamp(0.0, 1.0);
                }
            }
            self.prev_cpu = Some((idle, total));
        }
        self.dash.cpu_temp_c = read_cpu_temp();

        let (gpu_pct, gpu_temp) = read_igpu_stats();
        self.dash.gpu_pct = gpu_pct;
        self.dash.gpu_temp_c = if gpu_temp > 1.0 {
            gpu_temp
        } else {
            self.dash.cpu_temp_c
        };

        let (m_pct, m_used, m_tot) = read_mem_stats();
        self.dash.mem_pct = m_pct;
        self.dash.mem_used_gib = m_used;
        self.dash.mem_total_gib = m_tot;

        let (s_pct, s_used, s_tot) = read_storage_stats();
        self.dash.storage_pct = s_pct;
        self.dash.storage_used_gib = s_used;
        self.dash.storage_total_gib = s_tot;

        // Network throughput sparkline buffer
        if let Some((rx, tx)) = read_net_bytes() {
            if let Some((prx, ptx, pt)) = self.prev_net {
                let dt = now.saturating_duration_since(pt).as_secs_f64().max(0.1);
                let down = rx.saturating_sub(prx) as f64 / dt;
                let up = tx.saturating_sub(ptx) as f64 / dt;
                self.dash.net_down_bps = down;
                self.dash.net_up_bps = up;
                if self.dash.net_down_hist.len() >= NET_HISTORY_LEN {
                    self.dash.net_down_hist.pop_front();
                }
                if self.dash.net_up_hist.len() >= NET_HISTORY_LEN {
                    self.dash.net_up_hist.pop_front();
                }
                self.dash.net_down_hist.push_back(down as f32);
                self.dash.net_up_hist.push_back(up as f32);
            }
            self.prev_net = Some((rx, tx, now));
        }

        poll_battery(&mut self.dash);
        poll_mpris(&mut self.dash, &self.preferred_player, self.ignore_browsers);
    }

    pub fn sync_recorder_state(&mut self) {
        if let Ok(mut rec) = self.shared_rec.lock() {
            if let Some(child) = &mut rec.child {
                if let Ok(Some(exit)) = child.try_wait() {
                    rec.child = None;
                    rec.started = None;
                    if exit.success() {
                        if let Some(path) = rec.output_path.take() {
                            let fname = path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "recording.mp4".into());
                            rec.status = format!("Saved {fname}");
                        }
                    } else {
                        rec.status = format!("Recorder exited ({exit})");
                    }
                }
            }
            self.utils.recording = rec.child.is_some();
            self.utils.selecting_region = rec.selecting;
            self.utils.record_started = rec.started;
            self.utils.record_status = rec.status.clone();
        }
    }

    pub fn poll_utils_if_due(&mut self) -> bool {
        self.sync_recorder_state();
        if self.last_utils_poll.elapsed() < Duration::from_millis(1500) {
            return false;
        }
        self.refresh_utils_now();
        true
    }

    pub fn refresh_utils_now(&mut self) {
        self.last_utils_poll = Instant::now();
        self.sync_recorder_state();

        if let Ok(out) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                self.utils.volume_muted = s.contains("[MUTED]");
                if let Some(val) = s
                    .split_whitespace()
                    .nth(1)
                    .and_then(|v| v.parse::<f32>().ok())
                {
                    self.utils.volume_pct = val.clamp(0.0, 1.5);
                }
            }
        }

        if let Ok(out) = Command::new("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                self.utils.mic_muted = s.contains("[MUTED]");
            }
        }

        if let (Ok(cur), Ok(max)) = (
            Command::new("brightnessctl").arg("g").output(),
            Command::new("brightnessctl").arg("m").output(),
        ) {
            if cur.status.success() && max.status.success() {
                let c = String::from_utf8_lossy(&cur.stdout)
                    .trim()
                    .parse::<f32>()
                    .unwrap_or(0.0);
                let m = String::from_utf8_lossy(&max.stdout)
                    .trim()
                    .parse::<f32>()
                    .unwrap_or(1.0)
                    .max(1.0);
                self.utils.brightness_pct = (c / m).clamp(0.02, 1.0);
            }
        }

        if let Ok(out) = Command::new("nmcli").args(["radio", "wifi"]).output() {
            if out.status.success() {
                self.utils.wifi_enabled =
                    String::from_utf8_lossy(&out.stdout).trim() == "enabled";
            }
        }

        if let Ok(out) = Command::new("bluetoothctl").arg("show").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                self.utils.bluetooth_enabled = s.contains("Powered: yes");
            }
        }
    }

    pub fn set_media_prefs(&mut self, preferred_player: String, ignore_browsers: bool) {
        self.preferred_player = if preferred_player.trim().is_empty() {
            "auto".into()
        } else {
            preferred_player.trim().to_string()
        };
        self.ignore_browsers = ignore_browsers;
        poll_mpris(&mut self.dash, &self.preferred_player, self.ignore_browsers);
        self.last_dash_poll = Instant::now();
    }

    /// Cycles active MPRIS source: `auto` -> each detected player -> `auto`.
    /// Returns the newly selected `preferred_player` value (for saving into config.toml).
    pub fn cycle_mpris_source(&mut self) -> String {
        let players = list_mpris_players();
        self.dash.mpris_players = players.clone();

        if players.is_empty() {
            self.preferred_player = "auto".into();
            poll_mpris(&mut self.dash, &self.preferred_player, self.ignore_browsers);
            return self.preferred_player.clone();
        }

        // Build cycle options: ["auto", p0, p1, ...]
        let mut options = Vec::with_capacity(players.len() + 1);
        options.push("auto".to_string());
        for p in players {
            if !options.iter().any(|o| o.eq_ignore_ascii_case(&p)) {
                options.push(p);
            }
        }

        let cur_idx = options
            .iter()
            .position(|o| {
                o.eq_ignore_ascii_case(&self.preferred_player)
                    || (!self.preferred_player.eq_ignore_ascii_case("auto")
                        && o.to_ascii_lowercase()
                            .starts_with(&self.preferred_player.to_ascii_lowercase()))
            })
            .unwrap_or(0);

        let next = options[(cur_idx + 1) % options.len()].clone();
        self.preferred_player = next.clone();
        poll_mpris(&mut self.dash, &self.preferred_player, self.ignore_browsers);
        self.last_dash_poll = Instant::now();
        next
    }

    pub fn media_cmd(&mut self, action: &str) {
        let mut cmd = Command::new("playerctl");
        if !self.dash.active_mpris_player.is_empty() {
            cmd.args(["-p", &self.dash.active_mpris_player]);
        }
        let _ = cmd.arg(action).spawn();
        if action == "play-pause" {
            self.dash.media_playing = !self.dash.media_playing;
            self.dash.media_pos_sec = self.dash.live_media_pos_sec();
            self.dash.media_polled_at = Instant::now();
        }
    }

    pub fn seek_media(&mut self, fraction: f32) {
        if self.dash.media_len_sec <= 0.0 {
            return;
        }
        let target = (fraction.clamp(0.0, 1.0) as f64) * self.dash.media_len_sec;
        self.dash.media_pos_sec = target;
        self.dash.media_progress = fraction.clamp(0.0, 1.0);
        self.dash.media_polled_at = Instant::now();
        let mut cmd = Command::new("playerctl");
        if !self.dash.active_mpris_player.is_empty() {
            cmd.args(["-p", &self.dash.active_mpris_player]);
        }
        let _ = cmd.args(["position", &format!("{target:.1}")]).spawn();
    }

    pub fn toggle_wifi(&mut self) {
        let next = !self.utils.wifi_enabled;
        self.utils.wifi_enabled = next;
        let _ = Command::new("nmcli")
            .args(["radio", "wifi", if next { "on" } else { "off" }])
            .spawn();
    }

    pub fn toggle_bluetooth(&mut self) {
        let next = !self.utils.bluetooth_enabled;
        self.utils.bluetooth_enabled = next;
        let _ = Command::new("bluetoothctl")
            .args(["power", if next { "on" } else { "off" }])
            .spawn();
    }

    pub fn toggle_mic(&mut self) {
        self.utils.mic_muted = !self.utils.mic_muted;
        let _ = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
            .spawn();
    }

    pub fn trigger_osd(&mut self, kind: OsdKind, value: f32, muted: bool) {
        self.active_osd = Some(OsdState {
            kind,
            value: value.clamp(0.0, 1.0),
            muted,
            expires_at: Instant::now() + Duration::from_millis(1850),
        });
    }

    pub fn active_osd_live(&self) -> Option<&OsdState> {
        self.active_osd
            .as_ref()
            .filter(|o| Instant::now() < o.expires_at)
    }

    pub fn set_volume(&mut self, pct: f32) {
        let clamped = pct.clamp(0.0, 1.0);
        self.utils.volume_pct = clamped;
        self.last_known_vol = Some((clamped, self.utils.volume_muted));
        let _ = Command::new("wpctl")
            .args([
                "set-volume",
                "@DEFAULT_AUDIO_SINK@",
                &format!("{:.2}", clamped),
            ])
            .spawn();
    }

    pub fn set_brightness(&mut self, pct: f32) {
        let clamped = pct.clamp(0.02, 1.0);
        self.utils.brightness_pct = clamped;
        self.last_known_bri = Some(clamped);
        let _ = Command::new("brightnessctl")
            .args(["set", &format!("{}%", (clamped * 100.0).round() as u32)])
            .spawn();
    }

    pub fn toggle_idle_inhibit(&mut self) {
        if self.utils.idle_inhibit {
            if let Some(mut child) = self.inhibit_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            self.utils.idle_inhibit = false;
            self.utils.idle_since = None;
        } else {
            let child = Command::new("systemd-inhibit")
                .args([
                    "--what=idle:sleep",
                    "--who=rustxia-island",
                    "--why=Keep awake toggled",
                    "sleep",
                    "infinity",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
            self.inhibit_child = child;
            self.utils.idle_inhibit = true;
            self.utils.idle_since = Some(Local::now().format("%H:%M").to_string());
        }
    }

    pub fn toggle_game_mode(&mut self) {
        self.utils.game_mode = !self.utils.game_mode;
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            let val = if self.utils.game_mode { "0" } else { "1" };
            let _ = Command::new("hyprctl")
                .args([
                    "--batch",
                    &format!(
                        "keyword animations:enabled {val}; keyword decoration:blur:enabled {val}"
                    ),
                ])
                .spawn();
        } else if cmd_exists("powerprofilesctl") {
            let profile = if self.utils.game_mode {
                "performance"
            } else {
                "balanced"
            };
            let _ = Command::new("powerprofilesctl")
                .args(["set", profile])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }

    /// Drains any newly saved screenshot or screen-recording paths to auto-add to the Session File Shelf.
    pub fn take_pending_shelf_paths(&self) -> Vec<PathBuf> {
        if let Ok(mut q) = self.pending_shelf_paths.lock() {
            std::mem::take(&mut *q)
        } else {
            Vec::new()
        }
    }

    /// Captures a screen region to clipboard + ~/Pictures using grim+slurp (wlroots/Hyprland) or spectacle (KDE).
    pub fn screenshot_region(&self) {
        let shelf_q = Arc::clone(&self.pending_shelf_paths);
        thread::Builder::new()
            .name("rustxia-screenshot".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(180));
                let pics = dirs::picture_dir()
                    .or_else(|| dirs::home_dir().map(|h| h.join("Pictures")))
                    .unwrap_or_else(|| PathBuf::from("/tmp"));
                let _ = fs::create_dir_all(&pics);
                let ts = Local::now().format("%Y-%m-%d_%H-%M-%S");
                let out_path = pics.join(format!("screenshot_{ts}.png"));

                if is_kde_session() && cmd_exists("spectacle") {
                    let ok = Command::new("spectacle")
                        .args(["-r", "-b", "-c", "-o"])
                        .arg(&out_path)
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    if ok && out_path.is_file() {
                        if let Ok(mut q) = shelf_q.lock() {
                            q.push(out_path);
                        }
                    }
                    return;
                }
                if cmd_exists("grim") && cmd_exists("slurp") {
                    if let Ok(slurp) = Command::new("slurp").output() {
                        if slurp.status.success() {
                            let geom = String::from_utf8_lossy(&slurp.stdout).trim().to_string();
                            if !geom.is_empty() {
                                let ok = Command::new("grim")
                                    .args(["-g", &geom])
                                    .arg(&out_path)
                                    .status()
                                    .map(|s| s.success())
                                    .unwrap_or(false);
                                if ok {
                                    if let Ok(bytes) = fs::read(&out_path) {
                                        if let Ok(mut child) = Command::new("wl-copy")
                                            .args(["-t", "image/png"])
                                            .stdin(Stdio::piped())
                                            .spawn()
                                        {
                                            if let Some(mut stdin) = child.stdin.take() {
                                                use std::io::Write;
                                                let _ = stdin.write_all(&bytes);
                                            }
                                        }
                                    }
                                    notify_send("Screenshot saved & copied", &out_path.display().to_string());
                                    if let Ok(mut q) = shelf_q.lock() {
                                        q.push(out_path);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    notify_send("Screenshot tool missing", "Install grim + slurp (or spectacle on KDE)");
                }
            })
            .ok();
    }

    /// Launches hyprpicker (copy hex color to clipboard) with a notification toast.
    pub fn pick_color(&self) {
        thread::Builder::new()
            .name("rustxia-colorpicker".into())
            .spawn(|| {
                thread::sleep(Duration::from_millis(180));
                if cmd_exists("hyprpicker") {
                    if let Ok(out) = Command::new("hyprpicker").args(["-a"]).output() {
                        if out.status.success() {
                            let hex = String::from_utf8_lossy(&out.stdout).trim().to_string();
                            if !hex.is_empty() {
                                notify_send("Color copied", &hex);
                            }
                        }
                    }
                } else {
                    notify_send("Color picker missing", "Install hyprpicker (`pacman -S hyprpicker`)");
                }
            })
            .ok();
    }

    pub fn toggle_dnd(&mut self) {
        self.utils.dnd = !self.utils.dnd;
        if cmd_exists("noctalia") {
            let _ = Command::new("noctalia")
                .args(["msg", "dnd-toggle"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        } else if cmd_exists("swaync-client") {
            let _ = Command::new("swaync-client")
                .args(["-d", "-sw"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        } else if is_kde_session() {
            let _ = Command::new("busctl")
                .args([
                    "--user",
                    "call",
                    "org.kde.kglobalaccel",
                    "/component/plasmashell",
                    "org.kde.kglobalaccel.Component",
                    "invokeShortcut",
                    "s",
                    "toggle do not disturb",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        } else if cmd_exists("makoctl") {
            let _ = Command::new("makoctl")
                .args([
                    "mode",
                    if self.utils.dnd { "-a" } else { "-r" },
                    "do-not-disturb",
                ])
                .spawn();
        }
    }

    pub fn toggle_recording(&mut self) -> bool {
        self.sync_recorder_state();

        if self.utils.recording {
            if let Ok(mut rec) = self.shared_rec.lock() {
                if let Some(mut child) = rec.child.take() {
                    let pid = child.id().to_string();
                    let _ = Command::new("kill").args(["-INT", &pid]).status();
                    let _ = child.wait();
                }
                rec.started = None;
                let saved = rec.output_path.take();
                if let Some(path) = saved {
                    let fname = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "recording.mp4".into());
                    rec.status = format!("Saved {fname}");
                    notify_send("Screen recording saved", &path.display().to_string());
                    if let Ok(mut q) = self.pending_shelf_paths.lock() {
                        q.push(path);
                    }
                } else {
                    rec.status = format!("Ready ({})", self.utils.recorder_backend.name());
                }
            }
            self.sync_recorder_state();
            return false;
        }

        if self.utils.selecting_region {
            return false;
        }

        let backend = RecorderBackend::detect();
        self.utils.recorder_backend = backend;
        if backend == RecorderBackend::None {
            let msg = "No recorder found (install gpu-screen-recorder or wf-recorder)".to_string();
            if let Ok(mut rec) = self.shared_rec.lock() {
                rec.status = msg.clone();
            }
            self.utils.record_status = msg;
            notify_send(
                "Screen recorder unavailable",
                "Install gpu-screen-recorder, wl-screenrec, or wf-recorder",
            );
            return false;
        }

        let region = self.utils.record_region;
        let audio = self.utils.record_audio;
        let shared = Arc::clone(&self.shared_rec);

        if backend == RecorderBackend::KdeSpectacle {
            // Spectacle natively handles both fullscreen (`-R s`) and interactive region (`-R r`) on KWin Wayland.
            let mode = if region { "r" } else { "s" };
            let videos = dirs::video_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Videos")))
                .unwrap_or_else(|| PathBuf::from("/tmp"));
            let _ = fs::create_dir_all(&videos);
            let ts = Local::now().format("%Y-%m-%d_%H-%M-%S");
            let out_file = videos.join(format!("recording_{ts}.webm"));

            let mut c = Command::new("spectacle");
            c.args(["-b", "-R", mode, "-o"]).arg(&out_file);
            if let Ok(child) = c
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Ok(mut rec) = shared.lock() {
                    rec.child = Some(child);
                    rec.started = Some(Instant::now());
                    rec.output_path = Some(out_file);
                    rec.status = "Recording (Spectacle)".into();
                }
            }
            self.sync_recorder_state();
            return region; // Hide island if picking a region
        }

        if region {
            if !cmd_exists("slurp") {
                let msg = "Install slurp for region recording".to_string();
                if let Ok(mut rec) = shared.lock() {
                    rec.status = msg.clone();
                }
                self.utils.record_status = msg;
                return false;
            }
            if let Ok(mut rec) = shared.lock() {
                rec.selecting = true;
                rec.status = "Select region...".into();
            }
            self.sync_recorder_state();

            thread::Builder::new()
                .name("island-recorder-slurp".into())
                .spawn(move || {
                    thread::sleep(Duration::from_millis(180));
                    let slurp_out = Command::new("slurp").output();
                    let geom = match slurp_out {
                        Ok(o) if o.status.success() => {
                            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                            if s.is_empty() { None } else { Some(s) }
                        }
                        _ => None,
                    };

                    if let Some(g) = geom {
                        start_recorder_process(backend, Some(g), audio, &shared);
                    } else if let Ok(mut rec) = shared.lock() {
                        rec.selecting = false;
                        rec.status = format!("Ready ({})", backend.name());
                    }
                })
                .ok();

            return true;
        }

        start_recorder_process(backend, None, audio, &shared);
        self.sync_recorder_state();
        false
    }
}

fn start_recorder_process(
    backend: RecorderBackend,
    slurp_geom: Option<String>,
    audio: bool,
    shared: &Arc<Mutex<SharedRecorder>>,
) {
    let videos = dirs::video_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Videos")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let _ = fs::create_dir_all(&videos);
    let ts = Local::now().format("%Y-%m-%d_%H-%M-%S");
    let out_file = videos.join(format!("recording_{ts}.mp4"));

    let mut cmd = match backend {
        RecorderBackend::KdeSpectacle => return,
        RecorderBackend::GpuScreenRecorder => {
            let mut c = Command::new("gpu-screen-recorder");
            if is_kde_session() {
                c.args(["-w", "portal"]);
            } else if let Some(ref g) = slurp_geom {
                if let Some(gsr_reg) = slurp_to_gsr_region(g) {
                    c.args(["-w", "region", "-region", &gsr_reg]);
                } else {
                    c.args(["-w", "screen"]);
                }
            } else {
                c.args(["-w", "screen"]);
            }
            c.args(["-f", "60"]);
            if audio {
                c.args(["-a", "default_output"]);
            }
            c.arg("-o").arg(&out_file);
            c
        }
        RecorderBackend::WlScreenrec => {
            let mut c = Command::new("wl-screenrec");
            if let Some(ref g) = slurp_geom {
                c.args(["-g", g]);
            }
            if audio {
                c.arg("--audio");
            }
            c.arg("-f").arg(&out_file);
            c
        }
        RecorderBackend::WfRecorder => {
            let mut c = Command::new("wf-recorder");
            if let Some(ref g) = slurp_geom {
                c.args(["-g", g]);
            }
            if audio {
                c.arg("-a");
            }
            c.arg("-f").arg(&out_file);
            c
        }
        RecorderBackend::None => return,
    };

    let spawn_res = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if let Ok(mut rec) = shared.lock() {
        rec.selecting = false;
        match spawn_res {
            Ok(child) => {
                rec.child = Some(child);
                rec.started = Some(Instant::now());
                rec.output_path = Some(out_file.clone());
                rec.status = format!("Recording ({})", backend.name());
                notify_send(
                    "Screen recording started",
                    &format!("Using {} -> {}", backend.name(), out_file.display()),
                );
            }
            Err(e) => {
                rec.status = format!("Failed: {e}");
            }
        }
    }
}

fn slurp_to_gsr_region(slurp: &str) -> Option<String> {
    let mut parts = slurp.split_whitespace();
    let xy = parts.next()?;
    let wh = parts.next()?;
    let (x, y) = xy.split_once(',')?;
    Some(format!("{wh}+{x}+{y}"))
}

fn cmd_exists(bin: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

fn notify_send(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "rustxia-island", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

impl Drop for SystemBackend {
    fn drop(&mut self) {
        if let Some(mut child) = self.inhibit_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(mut rec) = self.shared_rec.lock() {
            if let Some(mut child) = rec.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

pub fn format_throughput(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

pub fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn read_wm_name() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("DESKTOP_SESSION"))
        .unwrap_or_else(|_| "Hyprland".into())
}

fn read_cpu_model() -> String {
    if let Ok(raw) = fs::read_to_string("/proc/cpuinfo") {
        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("model name") {
                if let Some((_, val)) = rest.split_once(':') {
                    let clean = val
                        .trim()
                        .replace("(R)", "")
                        .replace("(TM)", "")
                        .replace("CPU", "")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    return clean;
                }
            }
        }
    }
    "Processor".into()
}

fn read_igpu_name() -> String {
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let vendor = fs::read_to_string(entry.path().join("device/vendor"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            match vendor.as_str() {
                "0x8086" => return "Intel Integrated Graphics".into(),
                "0x1002" => return "AMD Radeon Graphics".into(),
                _ => {}
            }
        }
    }
    "Integrated GPU".into()
}

fn read_igpu_stats() -> (f32, f32) {
    let mut usage = 0.0_f32;
    let mut temp = 0.0_f32;
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return (0.0, 0.0);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let vendor = fs::read_to_string(dev.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        // Strictly skip discrete NVIDIA GPUs so runtime PM is never woken
        if vendor == "0x10de" {
            continue;
        }
        // AMD gpu_busy_percent
        if let Ok(s) = fs::read_to_string(dev.join("gpu_busy_percent")) {
            if let Ok(pct) = s.trim().parse::<f32>() {
                usage = (pct / 100.0).clamp(0.0, 1.0);
            }
        } else {
            // Intel i915 / xe frequency ratio fallback
            let cur = fs::read_to_string(entry.path().join("gt_act_freq_mhz"))
                .or_else(|_| fs::read_to_string(entry.path().join("gt_cur_freq_mhz")))
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok());
            let max = fs::read_to_string(entry.path().join("gt_max_freq_mhz"))
                .or_else(|_| fs::read_to_string(entry.path().join("gt_RP0_freq_mhz")))
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok());
            if let (Some(c), Some(m)) = (cur, max) {
                if m > 0.0 {
                    usage = (c / m).clamp(0.0, 1.0);
                }
            }
        }

        // GPU hwmon temp if present
        if let Ok(hwmons) = fs::read_dir(dev.join("hwmon")) {
            for h in hwmons.flatten() {
                if let Ok(t_raw) = fs::read_to_string(h.path().join("temp1_input")) {
                    if let Ok(mc) = t_raw.trim().parse::<f32>() {
                        temp = mc / 1000.0;
                        break;
                    }
                }
            }
        }
        break;
    }
    (usage, temp)
}

fn read_cpu_temp() -> f32 {
    if let Ok(hwmons) = fs::read_dir("/sys/class/hwmon") {
        let mut fallback = 0.0_f32;
        for h in hwmons.flatten() {
            let name = fs::read_to_string(h.path().join("name"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let temp = fs::read_to_string(h.path().join("temp1_input"))
                .ok()
                .and_then(|s| s.trim().parse::<f32>().ok())
                .map(|v| v / 1000.0)
                .unwrap_or(0.0);
            if temp > 5.0 && temp < 130.0 {
                if matches!(name.as_str(), "coretemp" | "k10temp" | "zenpower" | "x86_pkg_temp") {
                    return temp;
                }
                if fallback <= 0.0 {
                    fallback = temp;
                }
            }
        }
        if fallback > 0.0 {
            return fallback;
        }
    }
    if let Ok(zones) = fs::read_dir("/sys/class/thermal") {
        for z in zones.flatten() {
            if let Ok(raw) = fs::read_to_string(z.path().join("temp")) {
                if let Ok(mc) = raw.trim().parse::<f32>() {
                    let c = mc / 1000.0;
                    if c > 5.0 && c < 130.0 {
                        return c;
                    }
                }
            }
        }
    }
    0.0
}

fn read_uptime_short() -> String {
    let Ok(raw) = fs::read_to_string("/proc/uptime") else {
        return "0m".into();
    };
    let secs = raw
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d, {hours}h")
    } else if hours > 0 {
        format!("{hours}h, {mins}m")
    } else {
        format!("{mins}m")
    }
}

fn read_cpu_ticks() -> Option<(u64, u64)> {
    let raw = fs::read_to_string("/proc/stat").ok()?;
    let line = raw.lines().next()?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    Some((idle, total))
}

fn read_mem_stats() -> (f32, f32, f32) {
    let Ok(raw) = fs::read_to_string("/proc/meminfo") else {
        return (0.0, 0.0, 0.0);
    };
    let mut total_kib = 0.0_f32;
    let mut avail_kib = 0.0_f32;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kib = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kib = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
        }
    }
    if total_kib > 0.0 {
        let used_kib = (total_kib - avail_kib).max(0.0);
        let kib_to_gib = 1.0 / (1024.0 * 1024.0);
        (
            (used_kib / total_kib).clamp(0.0, 1.0),
            used_kib * kib_to_gib,
            total_kib * kib_to_gib,
        )
    } else {
        (0.0, 0.0, 0.0)
    }
}

fn read_storage_stats() -> (f32, f32, f32) {
    let Ok(out) = Command::new("df").args(["-k", "-P", "/"]).output() else {
        return (0.0, 0.0, 0.0);
    };
    if !out.status.success() {
        return (0.0, 0.0, 0.0);
    }
    let s = String::from_utf8_lossy(&out.stdout);
    if let Some(line) = s.lines().nth(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5 {
            let total_kib = cols[1].parse::<f32>().unwrap_or(0.0);
            let used_kib = cols[2].parse::<f32>().unwrap_or(0.0);
            let kib_to_gib = 1.0 / (1024.0 * 1024.0);
            if total_kib > 0.0 {
                return (
                    (used_kib / total_kib).clamp(0.0, 1.0),
                    used_kib * kib_to_gib,
                    total_kib * kib_to_gib,
                );
            }
        }
    }
    (0.0, 0.0, 0.0)
}

fn read_net_bytes() -> Option<(u64, u64)> {
    let raw = fs::read_to_string("/proc/net/dev").ok()?;
    let mut rx_sum = 0_u64;
    let mut tx_sum = 0_u64;
    for line in raw.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = iface.trim();
        if iface == "lo" || iface.starts_with("docker") || iface.starts_with("veth") {
            continue;
        }
        let cols: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        if cols.len() >= 9 {
            rx_sum = rx_sum.saturating_add(cols[0]);
            tx_sum = tx_sum.saturating_add(cols[8]);
        }
    }
    Some((rx_sum, tx_sum))
}

fn poll_battery(dash: &mut DashTelemetry) {
    let ps_dir = Path::new("/sys/class/power_supply");
    let Ok(entries) = fs::read_dir(ps_dir) else {
        dash.battery_present = false;
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("BAT") {
            continue;
        }
        let p = entry.path();
        let cap = fs::read_to_string(p.join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(100.0);
        let status = fs::read_to_string(p.join("status"))
            .unwrap_or_default()
            .trim()
            .to_string();
        dash.battery_present = true;
        dash.battery_pct = (cap / 100.0).clamp(0.0, 1.0);
        dash.battery_full = status.eq_ignore_ascii_case("Full");
        dash.battery_charging = status.eq_ignore_ascii_case("Charging");

        if dash.battery_full {
            dash.battery_time_str = "Full".into();
        } else if dash.battery_charging {
            dash.battery_time_str = "Charging".into();
        } else {
            // Estimate remaining time from energy_now / power_now (or charge_now / current_now)
            let now_val = fs::read_to_string(p.join("energy_now"))
                .or_else(|_| fs::read_to_string(p.join("charge_now")))
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok());
            let rate = fs::read_to_string(p.join("power_now"))
                .or_else(|_| fs::read_to_string(p.join("current_now")))
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok());
            if let (Some(e), Some(r)) = (now_val, rate) {
                if r > 100.0 {
                    let mins_total = ((e / r) * 60.0).round() as u64;
                    let hr = mins_total / 60;
                    let min = mins_total % 60;
                    dash.battery_time_str = if hr > 0 {
                        format!("{hr}h {min}m")
                    } else {
                        format!("{min}m")
                    };
                } else {
                    dash.battery_time_str = "Discharging".into();
                }
            } else {
                dash.battery_time_str = "Discharging".into();
            }
        }
        return;
    }
    dash.battery_present = false;
}

pub fn friendly_player_name(raw: &str) -> String {
    let base = raw
        .split('.')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return String::new();
    }
    match base.as_str() {
        "spotify" | "spotifyd" | "ncspot" => "Spotify".into(),
        "firefox" => "Firefox / Zen".into(),
        "zen" | "zen-browser" => "Zen Browser".into(),
        "chromium" | "chrome" | "google-chrome" => "Chromium".into(),
        "brave" => "Brave".into(),
        "vlc" => "VLC".into(),
        "mpv" => "mpv".into(),
        "lastwave" | "rustwave" => "RustWave".into(),
        "cider" => "Cider".into(),
        "mpd" => "MPD".into(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

pub fn is_browser_player(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("firefox")
        || lower.starts_with("zen")
        || lower.starts_with("chromium")
        || lower.starts_with("chrome")
        || lower.starts_with("google-chrome")
        || lower.starts_with("brave")
        || lower.starts_with("vivaldi")
        || lower.starts_with("opera")
        || lower.starts_with("edge")
        || lower.starts_with("plasma-browser-integration")
}

fn is_dedicated_music_player(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("spotify")
        || lower.starts_with("ncspot")
        || lower.starts_with("lastwave")
        || lower.starts_with("rustwave")
        || lower.starts_with("cider")
        || lower.starts_with("mpd")
        || lower.starts_with("rhythmbox")
        || lower.starts_with("strawberry")
        || lower.starts_with("elisa")
        || lower.starts_with("tidal")
}

pub fn list_mpris_players() -> Vec<String> {
    let Ok(out) = Command::new("playerctl").arg("-l").output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

struct MprisEntry {
    player: String,
    status: String,
    title: String,
    artist: String,
    album: String,
    art_url: String,
    pos_sec: f64,
    len_sec: f64,
}

/// Queries ALL active MPRIS players, statuses, and metadata in ONE single `playerctl -a` subprocess
/// instead of spawning 4-6 separate processes per poll!
fn poll_mpris(dash: &mut DashTelemetry, preferred: &str, ignore_browsers: bool) {
    let Ok(out) = Command::new("playerctl")
        .args([
            "-a",
            "metadata",
            "--format",
            "{{playerInstance}}\t{{status}}\t{{title}}\t{{artist}}\t{{album}}\t{{mpris:artUrl}}\t{{position}}\t{{mpris:length}}",
        ])
        .output()
    else {
        dash.mpris_players.clear();
        clear_media(dash);
        return;
    };

    if !out.status.success() {
        dash.mpris_players.clear();
        clear_media(dash);
        return;
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut entries: Vec<MprisEntry> = Vec::new();
    let mut players: Vec<String> = Vec::new();

    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 6 {
            continue;
        }
        let player = parts[0].trim().to_string();
        if player.is_empty() {
            continue;
        }
        if !players.iter().any(|p| p == &player) {
            players.push(player.clone());
        }
        let pos_us = parts.get(6).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let len_us = parts.get(7).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        entries.push(MprisEntry {
            player,
            status: parts[1].trim().to_string(),
            title: parts[2].to_string(),
            artist: parts[3].to_string(),
            album: parts[4].to_string(),
            art_url: parts[5].to_string(),
            pos_sec: pos_us / 1_000_000.0,
            len_sec: len_us / 1_000_000.0,
        });
    }

    dash.mpris_players = players;
    if entries.is_empty() {
        clear_media(dash);
        return;
    }

    let pref = preferred.trim();
    let chosen: Option<&MprisEntry> = if !pref.is_empty() && !pref.eq_ignore_ascii_case("auto") {
        let pref_l = pref.to_ascii_lowercase();
        entries
            .iter()
            .find(|e| e.player.to_ascii_lowercase() == pref_l)
            .or_else(|| {
                entries.iter().find(|e| {
                    let pl = e.player.to_ascii_lowercase();
                    pl.starts_with(&pref_l) || pl.contains(&pref_l)
                })
            })
    } else {
        let pool: Vec<&MprisEntry> = entries
            .iter()
            .filter(|e| !ignore_browsers || !is_browser_player(&e.player))
            .collect();
        if pool.is_empty() {
            None
        } else {
            pool.iter()
                .copied()
                .find(|e| is_dedicated_music_player(&e.player) && e.status.eq_ignore_ascii_case("Playing"))
                .or_else(|| pool.iter().copied().find(|e| e.status.eq_ignore_ascii_case("Playing")))
                .or_else(|| pool.iter().copied().find(|e| is_dedicated_music_player(&e.player)))
                .or_else(|| pool.first().copied())
        }
    };

    let Some(e) = chosen else {
        clear_media(dash);
        return;
    };

    dash.active_mpris_player = e.player.clone();
    dash.media_playing = e.status.eq_ignore_ascii_case("Playing");
    dash.media_title = if e.title.is_empty() {
        "Unknown Title".into()
    } else {
        e.title.clone()
    };
    dash.media_artist = if e.artist.is_empty() {
        "Unknown Artist".into()
    } else {
        e.artist.clone()
    };
    dash.media_album = e.album.clone();
    dash.media_art_url = e.art_url.clone();
    dash.media_pos_sec = e.pos_sec;
    dash.media_len_sec = e.len_sec;
    dash.media_progress = if e.len_sec > 0.0 {
        (e.pos_sec / e.len_sec).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    dash.media_polled_at = Instant::now();
}

fn clear_media(dash: &mut DashTelemetry) {
    dash.active_mpris_player.clear();
    dash.media_title = "Nothing Playing".into();
    dash.media_artist = "No media active".into();
    dash.media_album.clear();
    dash.media_art_url.clear();
    dash.media_playing = false;
    dash.media_pos_sec = 0.0;
    dash.media_len_sec = 0.0;
    dash.media_progress = 0.0;
}

fn read_volume_quick() -> Option<(f32, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let muted = s.contains("[MUTED]");
    let val = s
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<f32>().ok())?
        .clamp(0.0, 1.5);
    Some((val, muted))
}

/// Reads screen brightness directly from `/sys/class/backlight` (0 forks, ~10us!).
fn read_brightness_quick() -> Option<f32> {
    if let Ok(entries) = fs::read_dir("/sys/class/backlight") {
        for entry in entries.flatten() {
            let p = entry.path();
            if let (Ok(cur_s), Ok(max_s)) = (
                fs::read_to_string(p.join("brightness")),
                fs::read_to_string(p.join("max_brightness")),
            ) {
                if let (Ok(c), Ok(m)) = (cur_s.trim().parse::<f32>(), max_s.trim().parse::<f32>()) {
                    if m > 0.0 {
                        return Some((c / m).clamp(0.02, 1.0));
                    }
                }
            }
        }
    }
    None
}

/// Checks if the focused window is true-fullscreen on Hyprland or Niri (runs off the UI thread).
pub fn query_fullscreen_active() -> bool {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        if let Ok(out) = Command::new("hyprctl").args(["activewindow", "-j"]).output() {
            if out.status.success() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                    if let Some(fs) = val.get("fullscreen") {
                        // Hyprland 0.42+: 0 = none, 1 = maximize (keeps bars), 2 = fullscreen, 3 = both
                        if fs.as_bool() == Some(true) || fs.as_i64().unwrap_or(0) >= 2 {
                            return true;
                        }
                    }
                    if val.get("fullscreenClient").and_then(|v| v.as_i64()).unwrap_or(0) >= 2 {
                        return true;
                    }
                }
            }
        }
    } else if std::env::var_os("NIRI_SOCKET").is_some() {
        if let Ok(out) = Command::new("niri").args(["msg", "-j", "focused-window"]).output() {
            if out.status.success() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                    if val.get("is_fullscreen").and_then(|v| v.as_bool()) == Some(true) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
