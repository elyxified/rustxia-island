//! Lightweight background image fetcher & RGBA thumbnail cache (< 320 KB RAM total).
//!
//! Handles:
//! - MPRIS `mpris:artUrl` (`file://` and `https://` Spotify/YouTube thumbnails via `curl`)
//! - User profile picture `~/.face`

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use image::imageops::FilterType;

#[derive(Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixels (`width * height * 4`).
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    #[inline]
    pub fn sample_bilinear(&self, u: f32, v: f32) -> [f32; 4] {
        let fx = (u.clamp(0.0, 1.0) * (self.width.saturating_sub(1)) as f32).max(0.0);
        let fy = (v.clamp(0.0, 1.0) * (self.height.saturating_sub(1)) as f32).max(0.0);
        let x0 = (fx.floor() as u32).min(self.width - 1);
        let y0 = (fy.floor() as u32).min(self.height - 1);
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let px = |x: u32, y: u32| -> [f32; 4] {
            let i = ((y * self.width + x) * 4) as usize;
            [
                self.pixels[i] as f32 / 255.0,
                self.pixels[i + 1] as f32 / 255.0,
                self.pixels[i + 2] as f32 / 255.0,
                self.pixels[i + 3] as f32 / 255.0,
            ]
        };

        let c00 = px(x0, y0);
        let c10 = px(x1, y0);
        let c01 = px(x0, y1);
        let c11 = px(x1, y1);

        let mut out = [0.0_f32; 4];
        for k in 0..4 {
            let top = c00[k] + (c10[k] - c00[k]) * tx;
            let bot = c01[k] + (c11[k] - c01[k]) * tx;
            out[k] = top + (bot - top) * ty;
        }
        out
    }
}

struct SharedArt {
    url: String,
    image: Option<Arc<RgbaImage>>,
}

pub struct MediaAssets {
    face: Option<Arc<RgbaImage>>,
    art: Arc<Mutex<SharedArt>>,
    requested_url: String,
}

impl MediaAssets {
    pub fn new() -> Self {
        let face = dirs::home_dir()
            .map(|h| h.join(".face"))
            .filter(|p| p.exists())
            .and_then(|p| decode_square_thumbnail(&p, 128))
            .map(Arc::new);

        Self {
            face,
            art: Arc::new(Mutex::new(SharedArt {
                url: String::new(),
                image: None,
            })),
            requested_url: String::new(),
        }
    }

    pub fn face_image(&self) -> Option<Arc<RgbaImage>> {
        self.face.clone()
    }

    pub fn cover_image(&self) -> Option<Arc<RgbaImage>> {
        self.art.lock().ok().and_then(|g| g.image.clone())
    }

    /// Triggers an async fetch/decode if `art_url` changed. Never blocks the UI thread.
    pub fn update_art_url(&mut self, art_url: &str) {
        let clean = art_url.trim();
        if clean == self.requested_url {
            return;
        }
        self.requested_url = clean.to_string();

        if clean.is_empty() {
            if let Ok(mut g) = self.art.lock() {
                g.url.clear();
                g.image = None;
            }
            return;
        }

        let url = clean.to_string();
        let shared = Arc::clone(&self.art);
        thread::Builder::new()
            .name("island-art-fetch".into())
            .spawn(move || {
                let img = fetch_and_decode_art(&url, 220).map(Arc::new);
                if let Ok(mut g) = shared.lock() {
                    g.url = url;
                    g.image = img;
                }
            })
            .ok();
    }
}

fn fetch_and_decode_art(url: &str, target_size: u32) -> Option<RgbaImage> {
    if let Some(path_str) = url.strip_prefix("file://") {
        let decoded = url_decode_minimal(path_str);
        return decode_square_thumbnail(&PathBuf::from(decoded), target_size);
    }

    if url.starts_with("http://") || url.starts_with("https://") {
        let cache_dir = PathBuf::from("/tmp/rustxia-island-art");
        let _ = fs::create_dir_all(&cache_dir);
        let mut hasher = DefaultHasher::new();
        url.hash(&mut hasher);
        let cache_path = cache_dir.join(format!("{:016x}.img", hasher.finish()));

        if !cache_path.exists() {
            let status = Command::new("curl")
                .args(["-fsSL", "--max-time", "6", "-o"])
                .arg(&cache_path)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()?;
            if !status.success() {
                let _ = fs::remove_file(&cache_path);
                return None;
            }
        }
        return decode_square_thumbnail(&cache_path, target_size);
    }

    // Direct filesystem path
    let p = PathBuf::from(url);
    if p.exists() {
        return decode_square_thumbnail(&p, target_size);
    }
    None
}

fn decode_square_thumbnail(path: &PathBuf, target_size: u32) -> Option<RgbaImage> {
    let bytes = fs::read(path).ok()?;
    let dyn_img = image::load_from_memory(&bytes).ok()?;
    let cropped = dyn_img.resize_to_fill(target_size, target_size, FilterType::Triangle);
    let rgba = cropped.to_rgba8();
    Some(RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    })
}

fn url_decode_minimal(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Ok(hex_str),) = (std::str::from_utf8(&bytes[i + 1..i + 3]),) {
                if let Ok(b) = u8::from_str_radix(hex_str, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
