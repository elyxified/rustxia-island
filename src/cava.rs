//! On-demand `cava` raw audio visualiser matching Caelestia's `cavaprovider.cpp`.
//!
//! Spawns `cava` ONLY while the Media tab is visible and kills it immediately
//! when the island closes or switches tabs -> 0% idle CPU and 0 MB idle RAM.

use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;

pub const CAVA_BARS: usize = 48;

pub struct CavaEngine {
    active: bool,
    stop_flag: Arc<AtomicBool>,
    child: Option<Child>,
    bars: Arc<Mutex<[f32; CAVA_BARS]>>,
    smoothed: [f32; CAVA_BARS],
}

impl CavaEngine {
    pub fn new() -> Self {
        Self {
            active: false,
            stop_flag: Arc::new(AtomicBool::new(false)),
            child: None,
            bars: Arc::new(Mutex::new([0.0; CAVA_BARS])),
            smoothed: [0.0; CAVA_BARS],
        }
    }

    pub fn set_active(&mut self, want_active: bool) {
        if want_active == self.active {
            return;
        }
        if want_active {
            self.start();
        } else {
            self.stop();
        }
    }

    fn start(&mut self) {
        let conf_path = "/tmp/rustxia-island-cava.conf";
        let conf = format!(
            "[general]\nframerate = 60\nbars = {CAVA_BARS}\nsensitivity = 100\nautosens = 1\n\
             [output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = binary\nbit_format = 8bit\n\
             [smoothing]\nmonstercat = 0\ngravity = 120\nnoise_reduction = 72\n"
        );
        if fs::write(conf_path, conf).is_err() {
            return;
        }

        let mut child = match Command::new("cava")
            .args(["-p", conf_path])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return,
        };

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            return;
        };

        self.stop_flag.store(false, Ordering::Relaxed);
        let stop = Arc::clone(&self.stop_flag);
        let bars_shared = Arc::clone(&self.bars);

        thread::Builder::new()
            .name("island-cava-reader".into())
            .spawn(move || {
                let mut raw = [0u8; CAVA_BARS];
                while !stop.load(Ordering::Relaxed) {
                    if stdout.read_exact(&mut raw).is_err() {
                        break;
                    }
                    // Exact Caelestia `cavaprovider.cpp` monstercat smoothing pass (inv = 1/1.5)
                    let mut vals = [0.0_f32; CAVA_BARS];
                    let inv = 1.0_f32 / 1.5;
                    let mut carry = 0.0_f32;
                    for i in 0..CAVA_BARS {
                        let v = raw[i] as f32 / 255.0;
                        carry = v.max(carry * inv);
                        vals[i] = carry;
                    }
                    carry = 0.0;
                    for i in (0..CAVA_BARS).rev() {
                        let v = raw[i] as f32 / 255.0;
                        carry = v.max(carry * inv);
                        vals[i] = vals[i].max(carry);
                    }
                    if let Ok(mut g) = bars_shared.lock() {
                        *g = vals;
                    }
                }
            })
            .ok();

        self.child = Some(child);
        self.active = true;
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(mut g) = self.bars.lock() {
            *g = [0.0; CAVA_BARS];
        }
        self.smoothed = [0.0; CAVA_BARS];
        self.active = false;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Returns frame-smoothed bar magnitudes `0.0..=1.0`.
    pub fn sample_bars(&mut self) -> &[f32; CAVA_BARS] {
        if let Ok(g) = self.bars.lock() {
            for i in 0..CAVA_BARS {
                let target = g[i];
                let alpha = if target > self.smoothed[i] { 0.45 } else { 0.22 };
                self.smoothed[i] += (target - self.smoothed[i]) * alpha;
            }
        }
        &self.smoothed
    }
}

impl Drop for CavaEngine {
    fn drop(&mut self) {
        self.stop();
    }
}
