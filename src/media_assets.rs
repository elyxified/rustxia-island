//! Lightweight background image fetcher + pre-baked masked cover art cache.
//!
//! CPU/RAM optimization (v0.7.0):
//! - Decodes covers at 192x192 (~144 KB RAM) and drops pixels when playback stops.
//! - Pre-bakes masked premultiplied ARGB8888 textures (Cookie9Sided / RoundedRect / Circle)
//!   ONCE per song/size/rounding so 60 FPS rendering does a pure integer scanline blit
//!   instead of 33,000 `atan2 + cos + bilinear` evaluations every frame!

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;

use image::imageops::FilterType;

use crate::blob::math::cpu_smoothstep;
use crate::blob::sd_rounded_box4;
use crate::shapes::M3ShapeKind;

static ART_GEN: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BakedMaskKind {
    Circle,
    Shape(M3ShapeKind),
    RoundedRect { radius_tenths: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BakedKey {
    art_gen: u64,
    phys_size: u32,
    mask: BakedMaskKind,
}

/// Premultiplied ARGB8888 sprite baked at exact physical pixel size for ultra-fast 60 FPS blitting.
pub struct BakedSprite {
    pub size: u32,
    pub argb: Vec<u32>,
}

struct SharedArt {
    url: String,
    generation: u64,
    image: Option<Arc<RgbaImage>>,
}

pub struct MediaAssets {
    face: Option<Arc<RgbaImage>>,
    art: Arc<Mutex<SharedArt>>,
    requested_url: String,
    /// Small 2-slot pre-baked cache (compact pill thumbnail + expanded cover art)
    baked_cache: Mutex<Vec<(BakedKey, Arc<BakedSprite>)>>,
}

impl MediaAssets {
    pub fn new() -> Self {
        let face = dirs::home_dir()
            .map(|h| h.join(".face"))
            .filter(|p| p.exists())
            .and_then(|p| decode_square_thumbnail(&p, 112))
            .map(Arc::new);

        Self {
            face,
            art: Arc::new(Mutex::new(SharedArt {
                url: String::new(),
                generation: 0,
                image: None,
            })),
            requested_url: String::new(),
            baked_cache: Mutex::new(Vec::with_capacity(2)),
        }
    }

    pub fn face_image(&self) -> Option<Arc<RgbaImage>> {
        self.face.clone()
    }

    #[allow(dead_code)]
    pub fn cover_image(&self) -> Option<Arc<RgbaImage>> {
        self.art.lock().ok().and_then(|g| g.image.clone())
    }

    /// Returns a pre-baked premultiplied ARGB8888 cover sprite, baking it ONCE per track/size/mask!
    pub fn baked_cover(&self, phys_size: u32, mask: BakedMaskKind) -> Option<Arc<BakedSprite>> {
        let (art_gen, img) = {
            let g = self.art.lock().ok()?;
            (g.generation, g.image.clone()?)
        };
        let sz = phys_size.clamp(8, 512);
        let key = BakedKey {
            art_gen,
            phys_size: sz,
            mask,
        };

        if let Ok(cache) = self.baked_cache.lock() {
            if let Some((_, sprite)) = cache.iter().find(|(k, _)| *k == key) {
                return Some(Arc::clone(sprite));
            }
        }

        let sprite = Arc::new(bake_sprite(&img, sz, mask));
        if let Ok(mut cache) = self.baked_cache.lock() {
            if cache.len() >= 3 {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&sprite)));
        }
        Some(sprite)
    }

    pub fn update_art_url(&mut self, art_url: &str) {
        let clean = art_url.trim();
        if clean == self.requested_url {
            return;
        }
        self.requested_url = clean.to_string();

        if clean.is_empty() {
            if let Ok(mut g) = self.art.lock() {
                g.url.clear();
                g.generation = ART_GEN.fetch_add(1, Ordering::Relaxed);
                g.image = None;
            }
            if let Ok(mut c) = self.baked_cache.lock() {
                c.clear();
            }
            return;
        }

        let url = clean.to_string();
        let shared = Arc::clone(&self.art);
        thread::Builder::new()
            .name("rustxia-art-fetch".into())
            .spawn(move || {
                let img = fetch_and_decode_art(&url, 192).map(Arc::new);
                crate::trim_heap();
                if let Ok(mut g) = shared.lock() {
                    g.url = url;
                    g.generation = ART_GEN.fetch_add(1, Ordering::Relaxed);
                    g.image = img;
                }
            })
            .ok();
    }
}

fn bake_sprite(img: &RgbaImage, phys_size: u32, mask: BakedMaskKind) -> BakedSprite {
    let n = phys_size as usize;
    let mut argb = vec![0u32; n * n];
    let size_f = phys_size as f32;
    let half = size_f * 0.5;
    let aa = 0.65_f32;

    for iy in 0..n {
        let py = (iy as f32 + 0.5) - half;
        let v = (iy as f32 + 0.5) / size_f;
        let row = iy * n;
        for ix in 0..n {
            let px = (ix as f32 + 0.5) - half;
            let d = match mask {
                BakedMaskKind::Circle => px.hypot(py) - half,
                BakedMaskKind::Shape(kind) => kind.sdf(px, py, half),
                BakedMaskKind::RoundedRect { radius_tenths } => {
                    let rad = (radius_tenths as f32 * 0.1).min(half);
                    sd_rounded_box4(px, py, 0.0, 0.0, half, half, [rad; 4])
                }
            };
            if d < aa {
                let cov = if d <= -aa {
                    1.0
                } else {
                    1.0 - cpu_smoothstep(-aa, aa, d)
                };
                let u = (ix as f32 + 0.5) / size_f;
                let s = img.sample_bilinear(u, v);
                let a = (s[3] * cov).clamp(0.0, 1.0);
                let a8 = (a * 255.0 + 0.5) as u32;
                let r8 = ((s[0] * a) * 255.0 + 0.5) as u32;
                let g8 = ((s[1] * a) * 255.0 + 0.5) as u32;
                let b8 = ((s[2] * a) * 255.0 + 0.5) as u32;
                argb[row + ix] = (a8 << 24) | (r8 << 16) | (g8 << 8) | b8;
            }
        }
    }

    BakedSprite {
        size: phys_size,
        argb,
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
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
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
