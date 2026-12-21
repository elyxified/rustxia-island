//! Direct Hyprland Unix-socket IPC (`$XDG_RUNTIME_DIR/hypr/$HIS/.socket.sock`)
//! with Niri fallback for the live Workspace Overview tab (zero `hyprctl` forks on Hyprland!).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use log::warn;

use crate::media_assets::RgbaImage;
use crate::win_capture::WindowCaptureManager;

#[derive(Debug, Clone)]
pub struct OverviewWindow {
    pub address: String,
    pub stable_id: u64,
    pub class: String,
    pub title: String,
    pub workspace_id: i32,
    pub at: (i32, i32),
    pub size: (i32, i32),
    pub floating: bool,
    pub focused: bool,
}

#[derive(Debug, Clone)]
pub struct OverviewSnapshot {
    pub active_workspace: i32,
    pub monitor_origin: (f32, f32),
    pub monitor_size: (f32, f32),
    pub windows: Vec<OverviewWindow>,
}

impl Default for OverviewSnapshot {
    fn default() -> Self {
        Self {
            active_workspace: 1,
            monitor_origin: (0.0, 0.0),
            monitor_size: (1920.0, 1080.0),
            windows: Vec::new(),
        }
    }
}

pub struct OverviewBackend {
    pub overview: Arc<Mutex<OverviewSnapshot>>,
    ov_busy: Arc<AtomicBool>,
    last_ov_poll: Instant,
    ov_hold_until: Option<Instant>,
    pub capture: WindowCaptureManager,
}

impl OverviewBackend {
    pub fn new() -> Self {
        Self {
            overview: Arc::new(Mutex::new(OverviewSnapshot::default())),
            ov_busy: Arc::new(AtomicBool::new(false)),
            last_ov_poll: Instant::now() - Duration::from_secs(30),
            ov_hold_until: None,
            capture: WindowCaptureManager::new(),
        }
    }

    pub fn refresh_if_due(&mut self, force: bool) {
        if !force {
            if let Some(hold) = self.ov_hold_until {
                if Instant::now() < hold {
                    return;
                }
                self.ov_hold_until = None;
            }
            if self.last_ov_poll.elapsed() < Duration::from_millis(650) {
                return;
            }
        }
        if self.ov_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.last_ov_poll = Instant::now();
        let slot = Arc::clone(&self.overview);
        let busy = Arc::clone(&self.ov_busy);
        thread::Builder::new()
            .name("rustxia-ov-poll".into())
            .spawn(move || {
                let snap = query_workspace_overview();
                if let Ok(mut g) = slot.lock() {
                    *g = snap;
                }
                busy.store(false, Ordering::SeqCst);
            })
            .ok();
    }

    pub fn set_capture_active(&mut self, active: bool) {
        self.capture.set_active(active);
    }

    pub fn capture_generation(&self) -> u64 {
        self.capture.generation()
    }

    pub fn window_preview(&self, w: &OverviewWindow) -> Option<Arc<RgbaImage>> {
        self.capture.get_preview(w.stable_id, &w.class, &w.title)
    }

    pub fn snapshot(&self) -> OverviewSnapshot {
        self.overview.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn switch_workspace(&mut self, ws_id: i32) {
        if let Ok(mut g) = self.overview.lock() {
            g.active_workspace = ws_id;
        }
        thread::Builder::new()
            .name("rustxia-ws-go".into())
            .spawn(move || {
                if hypr_socket_path().is_some() {
                    hypr_dispatch("workspace", &ws_id.to_string());
                } else if std::env::var_os("NIRI_SOCKET").is_some() {
                    let _ = Command::new("niri")
                        .args(["msg", "action", "focus-workspace", &ws_id.to_string()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            })
            .ok();
    }

    pub fn focus_window(&mut self, addr: String, ws_id: i32) {
        if let Ok(mut g) = self.overview.lock() {
            g.active_workspace = ws_id;
        }
        thread::Builder::new()
            .name("rustxia-ws-focus".into())
            .spawn(move || {
                if hypr_socket_path().is_some() {
                    let norm = normalize_hypr_addr(&addr);
                    hypr_dispatch("focuswindow", &format!("address:{norm}"));
                } else if std::env::var_os("NIRI_SOCKET").is_some() {
                    let _ = Command::new("niri")
                        .args(["msg", "action", "focus-window", "--id", &addr])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            })
            .ok();
    }

    pub fn move_window_to_workspace(&mut self, addr: String, ws_id: i32, follow: bool) {
        self.ov_hold_until = Some(Instant::now() + Duration::from_millis(900));
        let mut prev_ws = 1;
        if let Ok(mut g) = self.overview.lock() {
            prev_ws = g.active_workspace;
            if let Some(w) = g.windows.iter_mut().find(|w| w.address == addr) {
                w.workspace_id = ws_id;
            }
        }
        let slot = Arc::clone(&self.overview);
        thread::Builder::new()
            .name("rustxia-ws-move".into())
            .spawn(move || {
                if hypr_socket_path().is_some() {
                    let saved_cursor = query_cursor_pos();
                    let norm = normalize_hypr_addr(&addr);
                    let disp = if follow { "movetoworkspace" } else { "movetoworkspacesilent" };
                    hypr_dispatch(disp, &format!("{ws_id},address:{norm}"));
                    if !follow && prev_ws > 0 && prev_ws != ws_id {
                        // Some Hyprland Lua builds ignore `silent = true` on `hl.dsp.window.move`;
                        // restore `prev_ws` immediately if the active workspace changed.
                        let snap_check = query_workspace_overview();
                        if snap_check.active_workspace != prev_ws {
                            hypr_dispatch("workspace", &prev_ws.to_string());
                        }
                    }
                    if let Some((cx, cy)) = saved_cursor {
                        // Keep cursor right where the user left it instead of warping to workspace center!
                        hypr_dispatch("movecursor", &format!("{cx} {cy}"));
                    }
                    thread::sleep(Duration::from_millis(70));
                    let snap = query_workspace_overview();
                    if let Ok(mut g) = slot.lock() {
                        *g = snap;
                    }
                } else if std::env::var_os("NIRI_SOCKET").is_some() {
                    let _ = Command::new("niri")
                        .args([
                            "msg",
                            "action",
                            "move-window-to-workspace",
                            "--window-id",
                            &addr,
                            &ws_id.to_string(),
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            })
            .ok();
    }

    /// Rearrange/swap two windows in the same workspace via atomic Hyprland `[[BATCH]]` IPC!
    pub fn swap_windows(&mut self, src_addr: String, dst_addr: String) {
        if src_addr == dst_addr {
            return;
        }
        self.ov_hold_until = Some(Instant::now() + Duration::from_millis(900));
        let mut dir = "r";
        if let Ok(mut g) = self.overview.lock() {
            let src_i = g.windows.iter().position(|w| w.address == src_addr);
            let dst_i = g.windows.iter().position(|w| w.address == dst_addr);
            if let (Some(si), Some(di)) = (src_i, dst_i) {
                let s_at = g.windows[si].at;
                let s_sz = g.windows[si].size;
                let d_at = g.windows[di].at;
                let d_sz = g.windows[di].size;
                let dx = (d_at.0 + d_sz.0 / 2) - (s_at.0 + s_sz.0 / 2);
                let dy = (d_at.1 + d_sz.1 / 2) - (s_at.1 + s_sz.1 / 2);
                dir = if dx.abs() >= dy.abs() {
                    if dx >= 0 { "r" } else { "l" }
                } else if dy >= 0 {
                    "d"
                } else {
                    "u"
                };
                // Optimistically swap geometry in UI immediately
                g.windows[si].at = d_at;
                g.windows[si].size = d_sz;
                g.windows[di].at = s_at;
                g.windows[di].size = s_sz;
            }
        }
        let slot = Arc::clone(&self.overview);
        let dir_s = dir.to_string();
        thread::Builder::new()
            .name("rustxia-ws-swap".into())
            .spawn(move || {
                if hypr_socket_path().is_some() {
                    let norm = normalize_hypr_addr(&src_addr);
                    hypr_dispatch("focuswindow", &format!("address:{norm}"));
                    hypr_dispatch("swapwindow", &dir_s);
                    thread::sleep(Duration::from_millis(70));
                    let snap = query_workspace_overview();
                    if let Ok(mut g) = slot.lock() {
                        *g = snap;
                    }
                }
            })
            .ok();
    }

    pub fn close_window(&mut self, addr: String) {
        self.ov_hold_until = Some(Instant::now() + Duration::from_millis(800));
        if let Ok(mut g) = self.overview.lock() {
            g.windows.retain(|w| w.address != addr);
        }
        thread::Builder::new()
            .name("rustxia-ws-close".into())
            .spawn(move || {
                if hypr_socket_path().is_some() {
                    let norm = normalize_hypr_addr(&addr);
                    hypr_dispatch("closewindow", &format!("address:{norm}"));
                } else if std::env::var_os("NIRI_SOCKET").is_some() {
                    let _ = Command::new("niri")
                        .args(["msg", "action", "close-window", "--id", &addr])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            })
            .ok();
    }
}

fn normalize_hypr_addr(addr: &str) -> String {
    let trimmed = addr.trim();
    if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
        trimmed.to_string()
    } else {
        format!("0x{trimmed}")
    }
}

fn hypr_socket_path() -> Option<PathBuf> {
    let his = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if his.is_empty() {
        return None;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let p = PathBuf::from(runtime).join("hypr").join(his).join(".socket.sock");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

/// Direct blocking Hyprland IPC request over `.socket.sock` (1s timeout, zero forks).
fn hypr_request(cmd: &str) -> Option<String> {
    let path = hypr_socket_path()?;
    let mut stream = UnixStream::connect(path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    stream.write_all(cmd.as_bytes()).ok()?;
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    Some(out)
}

static HYPR_LUA_IPC: AtomicBool = AtomicBool::new(false);

fn is_ok_reply(reply: &str) -> bool {
    let t = reply.trim();
    !t.is_empty() && t.split_whitespace().all(|tok| tok.eq_ignore_ascii_case("ok"))
}

fn to_lua_dispatch(dispatcher: &str, arg: &str) -> String {
    match dispatcher {
        "workspace" => format!("dispatch hl.dsp.focus({{ workspace = {arg} }})"),
        "focuswindow" => format!("dispatch hl.dsp.focus({{ window = \"{arg}\" }})"),
        "closewindow" => format!("dispatch hl.dsp.window.close({{ window = \"{arg}\" }})"),
        "movetoworkspacesilent" | "movetoworkspace" => {
            let silent = if dispatcher == "movetoworkspacesilent" { "true" } else { "false" };
            if let Some((ws, win)) = arg.split_once(',') {
                format!(
                    "dispatch hl.dsp.window.move({{ workspace = {}, silent = {silent}, follow = {}, window = \"{}\" }})",
                    ws.trim(),
                    if dispatcher == "movetoworkspace" { "true" } else { "false" },
                    win.trim()
                )
            } else {
                format!("dispatch hl.dsp.window.move({{ workspace = {arg}, silent = {silent} }})")
            }
        }
        "movecursor" => {
            let mut parts = arg.split_whitespace();
            let x = parts.next().unwrap_or("0");
            let y = parts.next().unwrap_or("0");
            format!("dispatch hl.dsp.cursor.move({{ x = {x}, y = {y} }})")
        }
        "swapwindow" => {
            let dir = match arg.trim() {
                "l" => "left",
                "r" => "right",
                "u" => "up",
                "d" => "down",
                other => other,
            };
            format!("dispatch hl.dsp.window.swap({{ direction = \"{dir}\" }})")
        }
        _ => format!("dispatch {dispatcher} {arg}"),
    }
}

fn hypr_dispatch(dispatcher: &str, arg: &str) {
    let lua_cmd = to_lua_dispatch(dispatcher, arg);
    let classic_cmd = format!("[[BATCH]]dispatch {dispatcher} {arg}");

    if HYPR_LUA_IPC.load(Ordering::Relaxed) {
        match hypr_request(&lua_cmd) {
            Some(reply) if is_ok_reply(&reply) => return,
            Some(reply) => warn!("Hyprland Lua IPC `{lua_cmd}` returned: {}", reply.trim()),
            None => warn!("Hyprland Lua IPC `{lua_cmd}` failed to connect"),
        }
        return;
    }

    match hypr_request(&classic_cmd) {
        Some(reply) if is_ok_reply(&reply) => {}
        Some(reply) if reply.contains("hl.dispatch(") || reply.contains("dispatch in lua") => {
            HYPR_LUA_IPC.store(true, Ordering::Relaxed);
            match hypr_request(&lua_cmd) {
                Some(r2) if is_ok_reply(&r2) => {}
                Some(r2) => warn!("Hyprland Lua IPC `{lua_cmd}` returned: {}", r2.trim()),
                None => warn!("Hyprland Lua IPC `{lua_cmd}` failed to connect"),
            }
        }
        Some(reply) => warn!("Hyprland IPC `{classic_cmd}` returned: {}", reply.trim()),
        None => warn!("Hyprland IPC `{classic_cmd}` failed to connect"),
    }
}

fn query_cursor_pos() -> Option<(i32, i32)> {
    let raw = hypr_request("j/cursorpos")?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let x = v.get("x")?.as_i64()? as i32;
    let y = v.get("y")?.as_i64()? as i32;
    Some((x, y))
}

fn parse_hex_u64(s: &str) -> u64 {
    let hex = s
        .trim()
        .strip_prefix("0x")
        .or_else(|| s.trim().strip_prefix("0X"))
        .unwrap_or(s.trim());
    u64::from_str_radix(hex, 16).unwrap_or(0)
}

fn query_workspace_overview() -> OverviewSnapshot {
    let mut snap = OverviewSnapshot::default();

    if hypr_socket_path().is_some() {
        let mut active_mon_id: i64 = -1;
        if let Some(raw) = hypr_request("j/activeworkspace") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                snap.active_workspace = v.get("id").and_then(|i| i.as_i64()).unwrap_or(1) as i32;
                active_mon_id = v.get("monitorID").and_then(|i| i.as_i64()).unwrap_or(-1);
            }
        }
        if let Some(raw) = hypr_request("j/monitors") {
            if let Ok(mons) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                let chosen = mons
                    .iter()
                    .find(|m| m.get("id").and_then(|i| i.as_i64()) == Some(active_mon_id))
                    .or_else(|| {
                        mons.iter()
                            .find(|m| m.get("focused").and_then(|b| b.as_bool()) == Some(true))
                    })
                    .or_else(|| mons.first());
                if let Some(m) = chosen {
                    let mx = m.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let my = m.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let mw = m.get("width").and_then(|v| v.as_f64()).unwrap_or(1920.0) as f32;
                    let mh = m.get("height").and_then(|v| v.as_f64()).unwrap_or(1080.0) as f32;
                    let sc = m.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0).max(0.5) as f32;
                    snap.monitor_origin = (mx, my);
                    snap.monitor_size = ((mw / sc).max(640.0), (mh / sc).max(360.0));
                }
            }
        }
        if let Some(raw) = hypr_request("j/clients") {
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
                for c in arr {
                    let mapped = c.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true);
                    if !mapped {
                        continue;
                    }
                    let ws_id = c
                        .get("workspace")
                        .and_then(|w| w.get("id"))
                        .and_then(|i| i.as_i64())
                        .unwrap_or(-1) as i32;
                    if !(1..=10).contains(&ws_id) {
                        continue;
                    }
                    let address = c
                        .get("address")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string();
                    let stable_id = c
                        .get("stableId")
                        .and_then(|s| s.as_str())
                        .map(parse_hex_u64)
                        .unwrap_or(0);
                    let class = c
                        .get("class")
                        .and_then(|s| s.as_str())
                        .unwrap_or("App")
                        .to_string();
                    let title = c
                        .get("title")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string();
                    let at_arr = c.get("at").and_then(|v| v.as_array());
                    let sz_arr = c.get("size").and_then(|v| v.as_array());
                    let ax = at_arr.and_then(|a| a.first()).and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let ay = at_arr.and_then(|a| a.get(1)).and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let sw = sz_arr.and_then(|a| a.first()).and_then(|v| v.as_i64()).unwrap_or(800) as i32;
                    let sh = sz_arr.and_then(|a| a.get(1)).and_then(|v| v.as_i64()).unwrap_or(600) as i32;
                    let floating = c.get("floating").and_then(|v| v.as_bool()).unwrap_or(false);
                    let focused = c.get("focusHistoryID").and_then(|v| v.as_i64()) == Some(0);
                    if !address.is_empty() {
                        snap.windows.push(OverviewWindow {
                            address,
                            stable_id,
                            class,
                            title,
                            workspace_id: ws_id,
                            at: (ax, ay),
                            size: (sw.max(40), sh.max(30)),
                            floating,
                            focused,
                        });
                    }
                }
            }
        }
    } else if std::env::var_os("NIRI_SOCKET").is_some() {
        let mut ws_map: Vec<(i64, i32)> = Vec::new();
        if let Ok(out) = Command::new("niri").args(["msg", "-j", "workspaces"]).output() {
            if let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout) {
                for w in arr {
                    let id = w.get("id").and_then(|i| i.as_i64()).unwrap_or(-1);
                    let idx = w.get("idx").and_then(|i| i.as_i64()).unwrap_or(1) as i32;
                    ws_map.push((id, idx));
                    if w.get("is_focused").and_then(|v| v.as_bool()) == Some(true) {
                        snap.active_workspace = idx;
                    }
                }
            }
        }
        if let Ok(out) = Command::new("niri").args(["msg", "-j", "windows"]).output() {
            if let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout) {
                for (i, w) in arr.iter().enumerate() {
                    let raw_ws = w.get("workspace_id").and_then(|v| v.as_i64()).unwrap_or(-1);
                    let ws_idx = ws_map
                        .iter()
                        .find(|(id, _)| *id == raw_ws)
                        .map(|(_, idx)| *idx)
                        .unwrap_or(1);
                    if !(1..=10).contains(&ws_idx) {
                        continue;
                    }
                    let id = w.get("id").and_then(|v| v.as_i64()).unwrap_or(0).to_string();
                    let app_id = w.get("app_id").and_then(|s| s.as_str()).unwrap_or("App").to_string();
                    let title = w.get("title").and_then(|s| s.as_str()).unwrap_or("").to_string();
                    let focused = w.get("is_focused").and_then(|v| v.as_bool()).unwrap_or(false);
                    snap.windows.push(OverviewWindow {
                        address: id,
                        stable_id: 0,
                        class: app_id,
                        title,
                        workspace_id: ws_idx,
                        at: ((i as i32 % 2) * 960, 0),
                        size: (940, 1040),
                        floating: false,
                        focused,
                    });
                }
            }
        }
    }

    snap.windows.sort_by_key(|w| w.floating);
    snap
}
