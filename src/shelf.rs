//! Session File Shelf (DynamicLake / Dropover style) for iOS Dynamic Island mode.
//!
//! Holds dropped files, folders, and text snippets in memory for the current session:
//! - Drag files from Dolphin / Zen Browser / Desktop onto the Dynamic Island pill to hold them
//! - Drag held files back OUT onto Discord, browsers, editors, or file managers
//! - One-click Copy (`wl-copy` with `text/uri-list`), Paste from clipboard (`wl-paste`), Open, Remove

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct ShelfItem {
    pub path: PathBuf,
    pub display_name: String,
    pub ext_badge: String,
    pub size_label: String,
    pub is_dir: bool,
}

impl ShelfItem {
    pub fn from_path(path: PathBuf) -> Option<Self> {
        let meta = fs::metadata(&path).ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.display().to_string());

        let ext_badge = if is_dir {
            "DIR".into()
        } else {
            path.extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .filter(|s| !s.is_empty() && s.len() <= 5)
                .unwrap_or_else(|| "FILE".into())
        };

        let size_label = if is_dir {
            "Folder".into()
        } else if let Some(m) = meta {
            format_bytes(m.len())
        } else {
            "File".into()
        };

        Some(Self {
            path,
            display_name,
            ext_badge,
            size_label,
            is_dir,
        })
    }

    pub fn file_uri(&self) -> String {
        path_to_file_uri(&self.path)
    }
}

#[derive(Debug, Default)]
pub struct FileShelf {
    pub items: Vec<ShelfItem>,
    pub status_hint: Option<String>,
}

impl FileShelf {
    pub fn add_path(&mut self, path: PathBuf) -> bool {
        if self.items.iter().any(|i| i.path == path) {
            return false;
        }
        if let Some(item) = ShelfItem::from_path(path) {
            self.items.push(item);
            if self.items.len() > 24 {
                self.items.remove(0);
            }
            self.status_hint = None;
            return true;
        }
        false
    }

    pub fn add_uri_list(&mut self, raw: &str) -> usize {
        let mut added = 0;
        for line in raw.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let path = if let Some(rest) = l.strip_prefix("file://") {
                // Handle optional localhost prefix (`file://localhost/home/...`)
                let stripped = rest.strip_prefix("localhost").unwrap_or(rest);
                PathBuf::from(percent_decode(stripped))
            } else if l.starts_with('/') {
                PathBuf::from(l)
            } else {
                continue;
            };
            if self.add_path(path) {
                added += 1;
            }
        }
        if added > 0 {
            self.status_hint = Some(format!("Added {added} item(s) to shelf"));
        }
        added
    }

    /// Reads files currently copied in Dolphin/Nautilus/clipboard via `wl-paste`.
    pub fn paste_from_clipboard(&mut self) -> usize {
        if let Ok(out) = Command::new("wl-paste")
            .args(["-t", "text/uri-list"])
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                let count = self.add_uri_list(&s);
                if count > 0 {
                    return count;
                }
            }
        }
        // Fallback: plain text absolute file path on clipboard
        if let Ok(out) = Command::new("wl-paste")
            .args(["--no-newline"])
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if s.starts_with('/') && Path::new(&s).exists() {
                    if self.add_path(PathBuf::from(s)) {
                        self.status_hint = Some("Added clipboard path".into());
                        return 1;
                    }
                }
            }
        }
        self.status_hint = Some("No files found on clipboard".into());
        0
    }

    pub fn copy_item_to_clipboard(&mut self, index: usize) {
        if let Some(item) = self.items.get(index) {
            let uri = format!("{}\r\n", item.file_uri());
            copy_uri_list(&uri);
            self.status_hint = Some(format!("Copied {}", item.display_name));
        }
    }

    pub fn copy_all_to_clipboard(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let payload = self.all_uri_list();
        copy_uri_list(&payload);
        self.status_hint = Some(format!("Copied {} file(s) to clipboard", self.items.len()));
    }

    pub fn all_uri_list(&self) -> String {
        let mut out = String::new();
        for item in &self.items {
            out.push_str(&item.file_uri());
            out.push_str("\r\n");
        }
        out
    }

    pub fn open_item(&self, index: usize) {
        if let Some(item) = self.items.get(index) {
            let _ = Command::new("xdg-open")
                .arg(&item.path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.status_hint = Some("Shelf cleared".into());
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

fn copy_uri_list(uri_list: &str) {
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["-t", "text/uri-list"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(uri_list.as_bytes());
        }
    }
}

pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 16);
    encoded.push_str("file://");
    for b in raw.as_bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'/' => encoded.push(*b as char),
            _ => encoded.push_str(&format!("%{:02X}", b)),
        }
    }
    encoded
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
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

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
