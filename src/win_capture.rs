//! On-demand pure-Rust Wayland live window preview capture engine.
//!
//! Uses the exact same standard Wayland protocols as Tide Island (`capture.cpp`):
//! - `ext_foreign_toplevel_list_v1` (maps window `identifier` <-> Hyprland `stableId`)
//! - `ext_foreign_toplevel_image_capture_source_manager_v1`
//! - `ext_image_copy_capture_manager_v1` (damage-only `wl_shm` copies, box-downscaled to <=220px)
//!
//! Zero extra crates, runs on a background thread ONLY while the Overview tab is open,
//! and drops all sessions + SHM buffers + trims heap immediately when Overview closes.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};

use crate::media_assets::RgbaImage;

// =============================================================================
// Minimal Linux libc FFI for memfd_create / mmap / munmap / sendmsg (SCM_RIGHTS)
// =============================================================================

#[cfg(target_os = "linux")]
mod sys {
    use super::*;

    pub const MFD_CLOEXEC: u32 = 1;
    pub const PROT_READ: c_int = 1;
    pub const PROT_WRITE: c_int = 2;
    pub const MAP_SHARED: c_int = 1;
    pub const SOL_SOCKET: c_int = 1;
    pub const SCM_RIGHTS: c_int = 1;
    pub const MSG_NOSIGNAL: c_int = 0x4000;

    #[repr(C)]
    pub struct IoVec {
        pub iov_base: *mut c_void,
        pub iov_len: usize,
    }

    #[repr(C)]
    pub struct MsgHdr {
        pub msg_name: *mut c_void,
        pub msg_namelen: u32,
        pub msg_iov: *mut IoVec,
        pub msg_iovlen: usize,
        pub msg_control: *mut c_void,
        pub msg_controllen: usize,
        pub msg_flags: c_int,
    }

    #[repr(C)]
    pub struct CMsgHdr {
        pub cmsg_len: usize,
        pub cmsg_level: c_int,
        pub cmsg_type: c_int,
    }

    extern "C" {
        pub fn memfd_create(name: *const c_char, flags: u32) -> c_int;
        pub fn ftruncate(fd: c_int, length: i64) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        pub fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, length: usize) -> c_int;
        pub fn sendmsg(sockfd: c_int, msg: *const MsgHdr, flags: c_int) -> isize;
    }

    pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;
}

// =============================================================================
// Public Capture Store & Controller
// =============================================================================

#[derive(Default)]
struct CaptureStore {
    by_stable_id: HashMap<u64, Arc<RgbaImage>>,
    by_app_title: HashMap<(String, String), Arc<RgbaImage>>,
    by_app: HashMap<String, Arc<RgbaImage>>,
}

pub struct WindowCaptureManager {
    active: Arc<AtomicBool>,
    store: Arc<Mutex<CaptureStore>>,
    generation: Arc<AtomicU64>,
    running: bool,
}

impl WindowCaptureManager {
    pub fn new() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            store: Arc::new(Mutex::new(CaptureStore::default())),
            generation: Arc::new(AtomicU64::new(0)),
            running: false,
        }
    }

    pub fn set_active(&mut self, enable: bool) {
        if enable == self.running {
            return;
        }
        self.running = enable;
        if enable {
            self.active.store(true, Ordering::SeqCst);
            let active = Arc::clone(&self.active);
            let store = Arc::clone(&self.store);
            let gen = Arc::clone(&self.generation);
            thread::Builder::new()
                .name("rustxia-win-cap".into())
                .spawn(move || {
                    #[cfg(target_os = "linux")]
                    run_capture_loop(active, store, gen);
                })
                .ok();
        } else {
            self.active.store(false, Ordering::SeqCst);
            if let Ok(mut g) = self.store.lock() {
                g.by_stable_id.clear();
                g.by_app_title.clear();
                g.by_app.clear();
            }
            crate::trim_heap();
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub fn get_preview(
        &self,
        stable_id: u64,
        app_id: &str,
        title: &str,
    ) -> Option<Arc<RgbaImage>> {
        let g = self.store.lock().ok()?;
        if stable_id != 0 {
            if let Some(img) = g.by_stable_id.get(&stable_id) {
                return Some(Arc::clone(img));
            }
        }
        let app_low = app_id.to_ascii_lowercase();
        if let Some(img) = g.by_app_title.get(&(app_low.clone(), title.to_string())) {
            return Some(Arc::clone(img));
        }
        g.by_app.get(&app_low).cloned()
    }
}

// =============================================================================
// Minimal Wayland Wire-Protocol Client (Linux)
// =============================================================================

#[cfg(target_os = "linux")]
struct ShmBuf {
    wl_buffer_id: u32,
    fd: c_int,
    ptr: *mut u8,
    size: usize,
    width: u32,
    height: u32,
    format: u32, // 0 = ARGB8888, 1 = XRGB8888
}

#[cfg(target_os = "linux")]
impl ShmBuf {
    fn create(conn: &mut WlConn, shm_id: u32, width: u32, height: u32, format: u32) -> Option<Self> {
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return None;
        }
        let stride = width.checked_mul(4)?;
        let size = (stride as usize).checked_mul(height as usize)?;
        let name = CString::new("rustxia-cap").ok()?;
        let fd = unsafe { sys::memfd_create(name.as_ptr(), sys::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        if unsafe { sys::ftruncate(fd, size as i64) } != 0 {
            unsafe { sys::close(fd) };
            return None;
        }
        let ptr = unsafe {
            sys::mmap(
                std::ptr::null_mut(),
                size,
                sys::PROT_READ | sys::PROT_WRITE,
                sys::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == sys::MAP_FAILED {
            unsafe { sys::close(fd) };
            return None;
        }

        let pool_id = conn.alloc_id();
        let buf_id = conn.alloc_id();

        // wl_shm::create_pool (opcode 0): new_id, fd (ancillary), size (i32)
        let mut p1 = Vec::with_capacity(16);
        p1.extend_from_slice(&pool_id.to_ne_bytes());
        p1.extend_from_slice(&(size as i32).to_ne_bytes());
        if !conn.send_msg_with_fd(shm_id, 0, &p1, fd) {
            unsafe {
                sys::munmap(ptr, size);
                sys::close(fd);
            }
            return None;
        }

        // wl_shm_pool::create_buffer (opcode 0): new_id, offset, width, height, stride, format
        let mut p2 = Vec::with_capacity(24);
        p2.extend_from_slice(&buf_id.to_ne_bytes());
        p2.extend_from_slice(&0i32.to_ne_bytes());
        p2.extend_from_slice(&(width as i32).to_ne_bytes());
        p2.extend_from_slice(&(height as i32).to_ne_bytes());
        p2.extend_from_slice(&(stride as i32).to_ne_bytes());
        p2.extend_from_slice(&format.to_ne_bytes());
        conn.send_msg(pool_id, 0, &p2);

        // wl_shm_pool::destroy (opcode 1) — buffer holds its own reference
        conn.send_msg(pool_id, 1, &[]);

        Some(Self {
            wl_buffer_id: buf_id,
            fd,
            ptr: ptr as *mut u8,
            size,
            width,
            height,
            format,
        })
    }

    fn destroy(&mut self, conn: &mut WlConn) {
        if self.wl_buffer_id != 0 {
            conn.send_msg(self.wl_buffer_id, 0, &[]); // wl_buffer::destroy
            self.wl_buffer_id = 0;
        }
        if !self.ptr.is_null() && self.size > 0 {
            unsafe { sys::munmap(self.ptr as *mut c_void, self.size) };
            self.ptr = std::ptr::null_mut();
            self.size = 0;
        }
        if self.fd >= 0 {
            unsafe { sys::close(self.fd) };
            self.fd = -1;
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for ShmBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.size > 0 {
            unsafe { sys::munmap(self.ptr as *mut c_void, self.size) };
            self.ptr = std::ptr::null_mut();
        }
        if self.fd >= 0 {
            unsafe { sys::close(self.fd) };
            self.fd = -1;
        }
    }
}

#[cfg(target_os = "linux")]
struct WlConn {
    stream: UnixStream,
    next_id: u32,
    read_buf: Vec<u8>,
}

#[cfg(target_os = "linux")]
impl WlConn {
    fn connect() -> Option<Self> {
        let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
        let path = if display.starts_with('/') {
            PathBuf::from(display)
        } else {
            let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
            PathBuf::from(runtime).join(display)
        };
        let stream = UnixStream::connect(path).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
        Some(Self {
            stream,
            next_id: 2, // 1 is wl_display
            read_buf: Vec::with_capacity(16384),
        })
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(2);
        id
    }

    fn send_msg(&mut self, obj_id: u32, opcode: u16, payload: &[u8]) -> bool {
        let size = (8 + payload.len()) as u32;
        let hdr = (size << 16) | (opcode as u32);
        let mut msg = Vec::with_capacity(size as usize);
        msg.extend_from_slice(&obj_id.to_ne_bytes());
        msg.extend_from_slice(&hdr.to_ne_bytes());
        msg.extend_from_slice(payload);
        self.stream.write_all(&msg).is_ok()
    }

    fn send_msg_with_fd(&mut self, obj_id: u32, opcode: u16, payload: &[u8], fd: c_int) -> bool {
        let size = (8 + payload.len()) as u32;
        let hdr = (size << 16) | (opcode as u32);
        let mut msg_bytes = Vec::with_capacity(size as usize);
        msg_bytes.extend_from_slice(&obj_id.to_ne_bytes());
        msg_bytes.extend_from_slice(&hdr.to_ne_bytes());
        msg_bytes.extend_from_slice(payload);

        let mut iov = sys::IoVec {
            iov_base: msg_bytes.as_mut_ptr() as *mut c_void,
            iov_len: msg_bytes.len(),
        };

        // CMSG_SPACE(4) = 24 bytes on 64-bit Linux (16-byte CMsgHdr + 4-byte fd + 4-byte pad)
        #[repr(C, align(8))]
        struct CtrlBuf([u8; 24]);
        let mut ctrl = CtrlBuf([0u8; 24]);
        unsafe {
            let cmsg = ctrl.0.as_mut_ptr() as *mut sys::CMsgHdr;
            (*cmsg).cmsg_len = 20; // CMSG_LEN(sizeof(int))
            (*cmsg).cmsg_level = sys::SOL_SOCKET;
            (*cmsg).cmsg_type = sys::SCM_RIGHTS;
            std::ptr::copy_nonoverlapping(
                &fd as *const c_int as *const u8,
                ctrl.0.as_mut_ptr().add(16),
                std::mem::size_of::<c_int>(),
            );
        }

        let mh = sys::MsgHdr {
            msg_name: std::ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &mut iov,
            msg_iovlen: 1,
            msg_control: ctrl.0.as_mut_ptr() as *mut c_void,
            msg_controllen: 24,
            msg_flags: 0,
        };

        let n = unsafe { sys::sendmsg(self.stream.as_raw_fd(), &mh, sys::MSG_NOSIGNAL) };
        n == msg_bytes.len() as isize
    }

    fn bind_global(&mut self, reg_id: u32, name: u32, iface: &str, version: u32) -> u32 {
        let new_id = self.alloc_id();
        let mut p = Vec::with_capacity(32 + iface.len());
        p.extend_from_slice(&name.to_ne_bytes());
        encode_wl_string(&mut p, iface);
        p.extend_from_slice(&version.to_ne_bytes());
        p.extend_from_slice(&new_id.to_ne_bytes());
        self.send_msg(reg_id, 0, &p); // wl_registry::bind
        new_id
    }

    /// Reads any available bytes from the Wayland socket into `read_buf`.
    /// Returns `false` if the socket closed or errored fatally.
    fn pump_read(&mut self) -> bool {
        let mut tmp = [0u8; 8192];
        match self.stream.read(&mut tmp) {
            Ok(0) => false,
            Ok(n) => {
                self.read_buf.extend_from_slice(&tmp[..n]);
                true
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                true
            }
            Err(_) => false,
        }
    }

    fn pop_message(&mut self) -> Option<(u32, u16, Vec<u8>)> {
        if self.read_buf.len() < 8 {
            return None;
        }
        let obj_id = u32::from_ne_bytes(self.read_buf[0..4].try_into().ok()?);
        let hdr = u32::from_ne_bytes(self.read_buf[4..8].try_into().ok()?);
        let size = (hdr >> 16) as usize;
        let opcode = (hdr & 0xffff) as u16;
        if size < 8 || self.read_buf.len() < size {
            return None;
        }
        let payload = self.read_buf[8..size].to_vec();
        self.read_buf.drain(0..size);
        Some((obj_id, opcode, payload))
    }
}

#[cfg(target_os = "linux")]
fn encode_wl_string(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len_with_nul = (bytes.len() + 1) as u32;
    out.extend_from_slice(&len_with_nul.to_ne_bytes());
    out.extend_from_slice(bytes);
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

#[cfg(target_os = "linux")]
fn read_u32(p: &[u8], off: &mut usize) -> Option<u32> {
    if *off + 4 > p.len() {
        return None;
    }
    let v = u32::from_ne_bytes(p[*off..*off + 4].try_into().ok()?);
    *off += 4;
    Some(v)
}

#[cfg(target_os = "linux")]
fn read_wl_string(p: &[u8], off: &mut usize) -> Option<String> {
    let len = read_u32(p, off)? as usize;
    if len == 0 {
        return Some(String::new());
    }
    let padded = (len + 3) & !3;
    if *off + padded > p.len() {
        return None;
    }
    let raw = &p[*off..*off + len.saturating_sub(1)];
    *off += padded;
    Some(String::from_utf8_lossy(raw).into_owned())
}

#[cfg(target_os = "linux")]
fn parse_hex_u64(s: &str) -> u64 {
    let trimmed = s.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u64::from_str_radix(hex, 16).unwrap_or(0)
}

#[cfg(target_os = "linux")]
struct ToplevelEntry {
    handle_id: u32,
    stable_id: u64,
    app_id: String,
    title: String,
    source_id: u32,
    session_id: u32,
    frame_id: u32,
    pend_w: u32,
    pend_h: u32,
    has_argb: bool,
    has_xrgb: bool,
    ready_constraints: bool,
    buf: Option<ShmBuf>,
    buffer_stale: bool,
    captured_once: bool,
    next_capture: Instant,
}

#[cfg(target_os = "linux")]
fn start_session(
    conn: &mut WlConn,
    src_mgr: u32,
    copy_mgr: u32,
    tl: &mut ToplevelEntry,
) {
    if src_mgr == 0 || copy_mgr == 0 || tl.session_id != 0 {
        return;
    }
    let src_id = conn.alloc_id();
    let sess_id = conn.alloc_id();

    // ext_foreign_toplevel_image_capture_source_manager_v1::create_source (opcode 0): new_id, handle
    let mut p1 = Vec::with_capacity(8);
    p1.extend_from_slice(&src_id.to_ne_bytes());
    p1.extend_from_slice(&tl.handle_id.to_ne_bytes());
    conn.send_msg(src_mgr, 0, &p1);

    // ext_image_copy_capture_manager_v1::create_session (opcode 0): new_id, source, options(0)
    let mut p2 = Vec::with_capacity(12);
    p2.extend_from_slice(&sess_id.to_ne_bytes());
    p2.extend_from_slice(&src_id.to_ne_bytes());
    p2.extend_from_slice(&0u32.to_ne_bytes());
    conn.send_msg(copy_mgr, 0, &p2);

    tl.source_id = src_id;
    tl.session_id = sess_id;
    tl.ready_constraints = false;
    tl.has_argb = false;
    tl.has_xrgb = false;
    tl.pend_w = 0;
    tl.pend_h = 0;
}

#[cfg(target_os = "linux")]
fn trigger_frame(conn: &mut WlConn, shm_id: u32, tl: &mut ToplevelEntry) {
    if shm_id == 0 || tl.session_id == 0 || !tl.ready_constraints || tl.frame_id != 0 {
        return;
    }
    if tl.pend_w == 0 || tl.pend_h == 0 || (!tl.has_argb && !tl.has_xrgb) {
        return;
    }
    let want_fmt = if tl.has_argb { 0u32 } else { 1u32 };
    let need_alloc = match &tl.buf {
        Some(b) => b.width != tl.pend_w || b.height != tl.pend_h || b.format != want_fmt,
        None => true,
    };
    if need_alloc {
        if let Some(mut old) = tl.buf.take() {
            old.destroy(conn);
        }
        tl.buf = ShmBuf::create(conn, shm_id, tl.pend_w, tl.pend_h, want_fmt);
        tl.buffer_stale = true;
    }
    let Some(ref buf) = tl.buf else {
        return;
    };

    let frame_id = conn.alloc_id();
    // session::create_frame (opcode 0): new_id
    conn.send_msg(tl.session_id, 0, &frame_id.to_ne_bytes());
    // frame::attach_buffer (opcode 1): buffer_id
    conn.send_msg(frame_id, 1, &buf.wl_buffer_id.to_ne_bytes());
    if tl.buffer_stale {
        // frame::damage_buffer (opcode 2): x, y, w, h
        let mut dmg = Vec::with_capacity(16);
        dmg.extend_from_slice(&0i32.to_ne_bytes());
        dmg.extend_from_slice(&0i32.to_ne_bytes());
        dmg.extend_from_slice(&(buf.width as i32).to_ne_bytes());
        dmg.extend_from_slice(&(buf.height as i32).to_ne_bytes());
        conn.send_msg(frame_id, 2, &dmg);
    }
    // frame::capture (opcode 3)
    conn.send_msg(frame_id, 3, &[]);
    tl.frame_id = frame_id;
}

/// Fast integer box-averaging downscale from Wayland ARGB8888/XRGB8888 (BGRA bytes) -> RGBA8 thumbnail.
#[cfg(target_os = "linux")]
fn downscale_shm_to_rgba(buf: &ShmBuf, max_w: u32, max_h: u32) -> Option<RgbaImage> {
    if buf.ptr.is_null() || buf.width == 0 || buf.height == 0 {
        return None;
    }
    let sw = buf.width as usize;
    let sh = buf.height as usize;
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let dw = ((sw as f32 * scale).round() as usize).clamp(1, max_w as usize);
    let dh = ((sh as f32 * scale).round() as usize).clamp(1, max_h as usize);

    let src = unsafe { std::slice::from_raw_parts(buf.ptr, buf.size) };
    let has_alpha = buf.format == 0;
    let mut pixels = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let sy0 = dy * sh / dh;
        let sy1 = ((dy + 1) * sh / dh).max(sy0 + 1).min(sh);
        for dx in 0..dw {
            let sx0 = dx * sw / dw;
            let sx1 = ((dx + 1) * sw / dw).max(sx0 + 1).min(sw);
            let mut r_sum = 0u32;
            let mut g_sum = 0u32;
            let mut b_sum = 0u32;
            let mut a_sum = 0u32;
            let mut count = 0u32;
            // Sample stride for huge 4K windows so downscaling stays < 0.3ms!
            let y_step = ((sy1 - sy0) / 4).max(1);
            let x_step = ((sx1 - sx0) / 4).max(1);
            let mut sy = sy0;
            while sy < sy1 {
                let row_off = sy * sw * 4;
                let mut sx = sx0;
                while sx < sx1 {
                    let off = row_off + sx * 4;
                    if off + 3 < src.len() {
                        // Wayland WL_SHM_FORMAT_ARGB8888 / XRGB8888 on little-endian = [B, G, R, A]
                        b_sum += src[off] as u32;
                        g_sum += src[off + 1] as u32;
                        r_sum += src[off + 2] as u32;
                        a_sum += if has_alpha { src[off + 3] as u32 } else { 255 };
                        count += 1;
                    }
                    sx += x_step;
                }
                sy += y_step;
            }
            if count > 0 {
                let dst = (dy * dw + dx) * 4;
                let a = (a_sum / count).max(if has_alpha { 0 } else { 255 }) as u8;
                // Unpremultiply if ARGB8888 (Wayland buffers are premultiplied)
                if has_alpha && a > 0 && a < 255 {
                    let af = 255.0 / (a as f32);
                    pixels[dst] = (((r_sum / count) as f32 * af).min(255.0)) as u8;
                    pixels[dst + 1] = (((g_sum / count) as f32 * af).min(255.0)) as u8;
                    pixels[dst + 2] = (((b_sum / count) as f32 * af).min(255.0)) as u8;
                    pixels[dst + 3] = a;
                } else {
                    pixels[dst] = (r_sum / count) as u8;
                    pixels[dst + 1] = (g_sum / count) as u8;
                    pixels[dst + 2] = (b_sum / count) as u8;
                    pixels[dst + 3] = 255;
                }
            }
        }
    }

    Some(RgbaImage {
        width: dw as u32,
        height: dh as u32,
        pixels,
    })
}

#[cfg(target_os = "linux")]
fn run_capture_loop(
    active: Arc<AtomicBool>,
    store: Arc<Mutex<CaptureStore>>,
    generation: Arc<AtomicU64>,
) {
    let Some(mut conn) = WlConn::connect() else {
        warn!("WindowCapture: could not connect to Wayland display");
        return;
    };

    let reg_id = conn.alloc_id();
    conn.send_msg(1, 1, &reg_id.to_ne_bytes()); // wl_display::get_registry
    let sync_id = conn.alloc_id();
    conn.send_msg(1, 0, &sync_id.to_ne_bytes()); // wl_display::sync

    let mut shm_id = 0u32;
    let mut list_id = 0u32;
    let mut src_mgr_id = 0u32;
    let mut copy_mgr_id = 0u32;
    let mut reg_done = false;

    let mut toplevels: HashMap<u32, ToplevelEntry> = HashMap::new();
    let mut session_to_handle: HashMap<u32, u32> = HashMap::new();
    let mut frame_to_handle: HashMap<u32, u32> = HashMap::new();

    let started_at = Instant::now();
    let max_capture_window = Duration::from_millis(1600); // ~7 FPS live previews, super light on iGPU

    while active.load(Ordering::Relaxed) {
        if !conn.pump_read() {
            break;
        }

        while let Some((obj_id, opcode, payload)) = conn.pop_message() {
            let mut off = 0usize;
            if obj_id == 1 {
                // wl_display
                if opcode == 0 {
                    let err_obj = read_u32(&payload, &mut off).unwrap_or(0);
                    let err_code = read_u32(&payload, &mut off).unwrap_or(0);
                    let err_msg = read_wl_string(&payload, &mut off).unwrap_or_default();
                    warn!("WindowCapture wl_display error on obj {err_obj} ({err_code}): {err_msg}");
                    return;
                }
            } else if obj_id == sync_id && opcode == 0 {
                reg_done = true;
                if shm_id == 0 || list_id == 0 || src_mgr_id == 0 || copy_mgr_id == 0 {
                    info!(
                        "WindowCapture: compositor missing ext-image-copy-capture globals (shm={}, list={}, src={}, copy={})",
                        shm_id != 0, list_id != 0, src_mgr_id != 0, copy_mgr_id != 0
                    );
                    return;
                }
                debug!("WindowCapture: bound ext-image-copy-capture-v1 successfully");
            } else if obj_id == reg_id && opcode == 0 {
                let Some(name) = read_u32(&payload, &mut off) else { continue };
                let Some(iface) = read_wl_string(&payload, &mut off) else { continue };
                let Some(ver) = read_u32(&payload, &mut off) else { continue };
                match iface.as_str() {
                    "wl_shm" if shm_id == 0 => {
                        shm_id = conn.bind_global(reg_id, name, &iface, ver.min(1));
                    }
                    "ext_foreign_toplevel_list_v1" if list_id == 0 => {
                        list_id = conn.bind_global(reg_id, name, &iface, ver.min(1));
                    }
                    "ext_foreign_toplevel_image_capture_source_manager_v1" if src_mgr_id == 0 => {
                        src_mgr_id = conn.bind_global(reg_id, name, &iface, ver.min(1));
                    }
                    "ext_image_copy_capture_manager_v1" if copy_mgr_id == 0 => {
                        copy_mgr_id = conn.bind_global(reg_id, name, &iface, ver.min(1));
                    }
                    _ => {}
                }
            } else if obj_id == list_id {
                if opcode == 0 {
                    // toplevel(new_id)
                    if let Some(handle_id) = read_u32(&payload, &mut off) {
                        toplevels.insert(
                            handle_id,
                            ToplevelEntry {
                                handle_id,
                                stable_id: 0,
                                app_id: String::new(),
                                title: String::new(),
                                source_id: 0,
                                session_id: 0,
                                frame_id: 0,
                                pend_w: 0,
                                pend_h: 0,
                                has_argb: false,
                                has_xrgb: false,
                                ready_constraints: false,
                                buf: None,
                                buffer_stale: true,
                                captured_once: false,
                                next_capture: Instant::now(),
                            },
                        );
                    }
                }
            } else if let Some(tl) = toplevels.get_mut(&obj_id) {
                // ext_foreign_toplevel_handle_v1 events:
                // 0: closed, 1: done, 2: title(s), 3: app_id(s), 4: identifier(s)
                match opcode {
                    0 => {
                        let old_sid = tl.session_id;
                        let old_fid = tl.frame_id;
                        let old_src = tl.source_id;
                        if let Some(mut b) = tl.buf.take() {
                            b.destroy(&mut conn);
                        }
                        if old_fid != 0 {
                            frame_to_handle.remove(&old_fid);
                            conn.send_msg(old_fid, 0, &[]);
                        }
                        if old_sid != 0 {
                            session_to_handle.remove(&old_sid);
                            conn.send_msg(old_sid, 1, &[]);
                        }
                        if old_src != 0 {
                            conn.send_msg(old_src, 0, &[]);
                        }
                        conn.send_msg(obj_id, 0, &[]); // handle::destroy
                        toplevels.remove(&obj_id);
                    }
                    1 => {
                        if reg_done && tl.session_id == 0 {
                            start_session(&mut conn, src_mgr_id, copy_mgr_id, tl);
                            if tl.session_id != 0 {
                                session_to_handle.insert(tl.session_id, obj_id);
                            }
                        }
                    }
                    2 => {
                        if let Some(t) = read_wl_string(&payload, &mut off) {
                            tl.title = t;
                        }
                    }
                    3 => {
                        if let Some(a) = read_wl_string(&payload, &mut off) {
                            tl.app_id = a;
                        }
                    }
                    4 => {
                        if let Some(ident) = read_wl_string(&payload, &mut off) {
                            tl.stable_id = parse_hex_u64(&ident);
                        }
                    }
                    _ => {}
                }
            } else if let Some(&handle_id) = session_to_handle.get(&obj_id) {
                // ext_image_copy_capture_session_v1 events:
                // 0: buffer_size(u, u), 1: shm_format(u), 4: done, 5: stopped
                if let Some(tl) = toplevels.get_mut(&handle_id) {
                    match opcode {
                        0 => {
                            if let (Some(w), Some(h)) = (read_u32(&payload, &mut off), read_u32(&payload, &mut off)) {
                                tl.pend_w = w;
                                tl.pend_h = h;
                            }
                        }
                        1 => {
                            if let Some(fmt) = read_u32(&payload, &mut off) {
                                if fmt == 0 {
                                    tl.has_argb = true;
                                } else if fmt == 1 {
                                    tl.has_xrgb = true;
                                }
                            }
                        }
                        4 => {
                            tl.ready_constraints = true;
                            trigger_frame(&mut conn, shm_id, tl);
                            if tl.frame_id != 0 {
                                frame_to_handle.insert(tl.frame_id, handle_id);
                            }
                        }
                        5 => {
                            // Session stopped
                            session_to_handle.remove(&obj_id);
                            if tl.frame_id != 0 {
                                frame_to_handle.remove(&tl.frame_id);
                                conn.send_msg(tl.frame_id, 0, &[]);
                                tl.frame_id = 0;
                            }
                            conn.send_msg(obj_id, 1, &[]);
                            tl.session_id = 0;
                            if tl.source_id != 0 {
                                conn.send_msg(tl.source_id, 0, &[]);
                                tl.source_id = 0;
                            }
                            tl.ready_constraints = false;
                        }
                        _ => {}
                    }
                }
            } else if let Some(&handle_id) = frame_to_handle.get(&obj_id) {
                // ext_image_copy_capture_frame_v1 events:
                // 3: ready, 4: failed(u)
                if opcode == 3 || opcode == 4 {
                    frame_to_handle.remove(&obj_id);
                    conn.send_msg(obj_id, 0, &[]); // frame::destroy
                    if let Some(tl) = toplevels.get_mut(&handle_id) {
                        tl.frame_id = 0;
                        if opcode == 3 {
                            tl.buffer_stale = false;
                            if let Some(ref buf) = tl.buf {
                                if let Some(img) = downscale_shm_to_rgba(buf, 224, 140) {
                                    let arc = Arc::new(img);
                                    if let Ok(mut g) = store.lock() {
                                        if tl.stable_id != 0 {
                                            g.by_stable_id.insert(tl.stable_id, Arc::clone(&arc));
                                        }
                                        let app_low = tl.app_id.to_ascii_lowercase();
                                        if !app_low.is_empty() {
                                            g.by_app_title.insert(
                                                (app_low.clone(), tl.title.clone()),
                                                Arc::clone(&arc),
                                            );
                                            g.by_app.insert(app_low, arc);
                                        }
                                    }
                                    generation.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            // Static one-shot preview: free SHM buffer, session & source immediately!
                            tl.captured_once = true;
                            if let Some(mut b) = tl.buf.take() {
                                b.destroy(&mut conn);
                            }
                            if tl.session_id != 0 {
                                session_to_handle.remove(&tl.session_id);
                                conn.send_msg(tl.session_id, 1, &[]);
                                tl.session_id = 0;
                            }
                            if tl.source_id != 0 {
                                conn.send_msg(tl.source_id, 0, &[]);
                                tl.source_id = 0;
                            }
                            tl.ready_constraints = false;
                        } else {
                            // Failed (e.g. buffer_constraints changed) -> retry shortly
                            tl.buffer_stale = true;
                            tl.next_capture = Instant::now() + Duration::from_millis(120);
                        }
                    }
                }
            }
        }

        // Static one-shot capture: start sessions for uncaptured windows, exit once all done or timeout!
        if reg_done {
            let now = Instant::now();
            let mut remaining = 0usize;
            for (&hid, tl) in toplevels.iter_mut() {
                if tl.captured_once {
                    continue;
                }
                remaining += 1;
                if tl.session_id == 0 {
                    start_session(&mut conn, src_mgr_id, copy_mgr_id, tl);
                    if tl.session_id != 0 {
                        session_to_handle.insert(tl.session_id, hid);
                    }
                } else if tl.ready_constraints && tl.frame_id == 0 && now >= tl.next_capture {
                    trigger_frame(&mut conn, shm_id, tl);
                    if tl.frame_id != 0 {
                        frame_to_handle.insert(tl.frame_id, hid);
                    }
                }
            }
            if (remaining == 0 && !toplevels.is_empty()) || started_at.elapsed() >= max_capture_window {
                break;
            }
        }
    }

    // Clean teardown: unmap all SHM capture buffers & return RAM to OS
    for (_, mut tl) in toplevels {
        if let Some(mut b) = tl.buf.take() {
            b.destroy(&mut conn);
        }
    }
    crate::trim_heap();
}
