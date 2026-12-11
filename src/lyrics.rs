//! RustWave-architecture multi-provider syllable & character-level synced lyrics engine.
//!
//! Optimizations & Fixes (v0.7.0):
//! - Zero-copy `Arc<LyricsSnapshot>` snapshots (eliminates 60 FPS deep cloning of the entire song!)
//! - Fixed missing first-word bugs across ALL parsers:
//!   * QQ Karaoke / QRC: handles BOTH `word(start,dur)` and `(start,dur)word`
//!   * Enhanced LRC: preserves un-tagged leading word before first `<mm:ss.xx>`
//!   * TTML: preserves leading text before first `<span>` & untimed spans (skips `x-translation`/`x-roman`)
//!   * LyricsPlus: handles `syllabus` / `syllables`, float timestamps, & reconciles missing leading prefixes
//!   * Standard LRC: supports multi-timestamp lines (`[mm:ss.xx][mm:ss.xx]text`)

use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;

#[derive(Debug, Clone)]
pub struct LyricSyllable {
    pub time_ms: i64,
    pub duration_ms: i64,
    pub text: String,
    pub is_background: bool,
}

#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub syllables: Vec<LyricSyllable>,
}

impl LyricLine {
    /// Normalizes missing syllable and line durations (`min 120ms` per syllable, `min 200ms` per line)
    /// and guarantees no leading word from `self.text` is ever dropped when syllable arrays omit it.
    pub fn normalize_syllable_durations(&mut self, next_line_ms: Option<i64>) {
        if self.end_ms <= self.time_ms {
            self.end_ms = match next_line_ms {
                Some(next) if next > self.time_ms => next,
                _ => self.time_ms + 3500,
            };
        }
        if self.end_ms - self.time_ms < 200 {
            self.end_ms = self.time_ms + 200;
        }

        if self.syllables.is_empty() {
            return;
        }

        // Defensive check: if provider sent full `self.text` AND `self.syllables` omitted a leading word
        // (common in some LyricsPlus / QRC responses), prepend the missing prefix at `self.time_ms`!
        let joined: String = self.syllables.iter().map(|s| s.text.as_str()).collect();
        let trimmed_text = self.text.trim();
        let trimmed_joined = joined.trim();
        if !trimmed_text.is_empty()
            && !trimmed_joined.is_empty()
            && trimmed_text.len() > trimmed_joined.len()
        {
            if let Some(prefix) = trimmed_text.strip_suffix(trimmed_joined) {
                let pref_clean = prefix.trim_start();
                if !pref_clean.trim().is_empty() {
                    let first_syl_t = self.syllables[0].time_ms;
                    let start_t = self.time_ms.min(first_syl_t);
                    let dur = (first_syl_t - start_t).max(160);
                    self.syllables.insert(
                        0,
                        LyricSyllable {
                            time_ms: start_t,
                            duration_ms: dur,
                            text: pref_clean.to_string(),
                            is_background: false,
                        },
                    );
                }
            }
        }

        let len = self.syllables.len();
        for i in 0..len {
            if self.syllables[i].duration_ms <= 0 {
                let next_t = if i + 1 < len {
                    self.syllables[i + 1].time_ms
                } else {
                    self.end_ms
                };
                self.syllables[i].duration_ms = (next_t - self.syllables[i].time_ms).max(120);
            }
        }

        if let Some(last) = self.syllables.last() {
            let syl_end = last.time_ms + last.duration_ms;
            if syl_end > self.end_ms {
                self.end_ms = syl_end;
            }
        }

        if self.text.trim().is_empty() {
            let mut combined = String::new();
            for s in &self.syllables {
                combined.push_str(&s.text);
            }
            self.text = combined.trim().to_string();
        }
    }

    /// Exact RustWave `syllable_progress(idx, pos_ms) -> f32`.
    #[inline]
    pub fn syllable_progress(&self, idx: usize, pos_ms: i64) -> f32 {
        let Some(syl) = self.syllables.get(idx) else {
            return 0.0;
        };
        if pos_ms < syl.time_ms {
            return 0.0;
        }
        let dur = syl.duration_ms.max(1);
        ((pos_ms - syl.time_ms) as f32 / dur as f32).clamp(0.0, 1.0)
    }

    #[inline]
    pub fn is_syllable_synced(&self) -> bool {
        !self.syllables.is_empty()
    }
}

/// Exact RustWave character-by-character UTF-8 sweep:
/// Returns `(completed_slice, transitioning_char, upcoming_slice, active_char_fraction)`.
pub fn split_syllable_chars(text: &str, progress: f32) -> (&str, Option<char>, &str, f32) {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.0 || text.is_empty() {
        return ("", None, text, 0.0);
    }
    if p >= 1.0 {
        return (text, None, "", 1.0);
    }

    let char_count = text.chars().count();
    if char_count == 0 {
        return ("", None, "", 0.0);
    }

    let scaled = p * char_count as f32;
    let lit = (scaled.floor() as usize).min(char_count);
    let frac = scaled.fract();

    if lit >= char_count {
        return (text, None, "", 1.0);
    }

    let mut indices = text.char_indices();
    let (active_byte, active_ch) = match indices.nth(lit) {
        Some(pair) => pair,
        None => return (text, None, "", 1.0),
    };
    let next_byte = active_byte + active_ch.len_utf8();

    (&text[..active_byte], Some(active_ch), &text[next_byte..], frac)
}

#[derive(Debug, Clone)]
pub struct LyricsResult {
    pub provider: String,
    pub synced: bool,
    pub syllable_synced: bool,
    pub lines: Vec<LyricLine>,
}

impl LyricsResult {
    pub fn normalize_syllable_timings(&mut self) {
        self.lines.sort_by_key(|l| l.time_ms);
        let n = self.lines.len();
        for i in 0..n {
            let next_ms = if i + 1 < n {
                Some(self.lines[i + 1].time_ms)
            } else {
                None
            };
            self.lines[i].normalize_syllable_durations(next_ms);
        }
        self.syllable_synced = self.lines.iter().any(|l| !l.syllables.is_empty());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LyricsStatus {
    Empty,
    Loading,
    Ready,
    NotFound,
}

pub struct LyricsSnapshot {
    pub version: u64,
    pub status: LyricsStatus,
    pub provider: String,
    pub synced: bool,
    pub syllable_synced: bool,
    pub lines: Vec<LyricLine>,
}

struct SharedLyrics {
    track_key: String,
    snapshot: Arc<LyricsSnapshot>,
}

static SNAPSHOT_VER: AtomicU64 = AtomicU64::new(1);

fn empty_snapshot(status: LyricsStatus) -> Arc<LyricsSnapshot> {
    Arc::new(LyricsSnapshot {
        version: SNAPSHOT_VER.fetch_add(1, Ordering::Relaxed),
        status,
        provider: String::new(),
        synced: false,
        syllable_synced: false,
        lines: Vec::new(),
    })
}

pub struct LyricsProvider {
    shared: Arc<Mutex<SharedLyrics>>,
    last_key: String,
}

impl LyricsProvider {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(SharedLyrics {
                track_key: String::new(),
                snapshot: empty_snapshot(LyricsStatus::Empty),
            })),
            last_key: String::new(),
        }
    }

    /// Returns `true` if the track changed (caller can reset lyric scroll state).
    pub fn set_track(&mut self, artist: &str, title: &str, album: &str, duration_sec: f64) -> bool {
        let a = artist.trim();
        let t = title.trim();
        if t.is_empty() || t == "Nothing Playing" || t == "Unknown Title" {
            if !self.last_key.is_empty() {
                self.last_key.clear();
                if let Ok(mut g) = self.shared.lock() {
                    g.track_key.clear();
                    g.snapshot = empty_snapshot(LyricsStatus::Empty);
                }
                return true;
            }
            return false;
        }

        let key = format!("{a}::{t}");
        if key == self.last_key {
            return false;
        }
        self.last_key = key.clone();

        if let Ok(mut g) = self.shared.lock() {
            g.track_key = key.clone();
            g.snapshot = empty_snapshot(LyricsStatus::Loading);
        }

        let shared = Arc::clone(&self.shared);
        let artist_s = a.to_string();
        let title_s = t.to_string();
        let album_s = album.trim().to_string();
        let dur_i = duration_sec.round() as i64;

        thread::Builder::new()
            .name("rustxia-lyrics-cascade".into())
            .spawn(move || {
                let fetched = fetch_lyrics_cascade(&artist_s, &title_s, &album_s, dur_i);
                if let Ok(mut g) = shared.lock() {
                    if g.track_key != key {
                        return;
                    }
                    g.snapshot = match fetched {
                        Some(res) if !res.lines.is_empty() => Arc::new(LyricsSnapshot {
                            version: SNAPSHOT_VER.fetch_add(1, Ordering::Relaxed),
                            status: LyricsStatus::Ready,
                            provider: res.provider,
                            synced: res.synced,
                            syllable_synced: res.syllable_synced,
                            lines: res.lines,
                        }),
                        _ => empty_snapshot(LyricsStatus::NotFound),
                    };
                }
            })
            .ok();

        true
    }

    /// O(1) zero-copy `Arc` clone (zero heap allocations per frame!).
    pub fn snapshot(&self) -> Arc<LyricsSnapshot> {
        if let Ok(g) = self.shared.lock() {
            Arc::clone(&g.snapshot)
        } else {
            empty_snapshot(LyricsStatus::Empty)
        }
    }
}

// =============================================================================
// Wave Cascade: Syllable-Synced Priority -> Line-Synced Fallback
// =============================================================================

fn fetch_lyrics_cascade(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    let mut best_line_only: Option<LyricsResult> = None;

    if let Some(mut res) = fetch_better_lyrics_ttml(artist, title, album, duration) {
        res.normalize_syllable_timings();
        if res.syllable_synced {
            return Some(res);
        }
        best_line_only = Some(res);
    }

    if let Some(mut res) = fetch_lyrics_plus(artist, title, album, duration) {
        res.normalize_syllable_timings();
        if res.syllable_synced {
            return Some(res);
        }
        if best_line_only.is_none() {
            best_line_only = Some(res);
        }
    }

    if let Some(mut res) = fetch_better_lyrics_qq(artist, title, album, duration) {
        res.normalize_syllable_timings();
        if res.syllable_synced {
            return Some(res);
        }
        if best_line_only.is_none() {
            best_line_only = Some(res);
        }
    }

    if let Some(mut res) = fetch_lrclib(artist, title, album, duration) {
        res.normalize_syllable_timings();
        if res.syllable_synced || res.synced {
            return Some(res);
        }
        if best_line_only.is_none() {
            best_line_only = Some(res);
        }
    }

    best_line_only
}

fn fetch_better_lyrics_ttml(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    let mut url = format!(
        "https://lyrics-api.boidu.dev/ttml/getLyrics?s={}&a={}",
        url_encode(title),
        url_encode(artist),
    );
    if !album.is_empty() && album != "Unknown album" {
        url.push_str(&format!("&al={}", url_encode(album)));
    }
    if duration > 10 && duration < 36000 {
        url.push_str(&format!("&d={duration}"));
    }

    let raw = curl_text(&url, 5)?;
    let ttml = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| {
                v.get("ttml")
                    .or_else(|| v.get("lyrics"))
                    .and_then(|s| s.as_str())
                    .map(String::from)
            })?
    } else {
        raw
    };

    let lines = parse_ttml(&ttml);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "BetterLyrics".into(),
        synced: true,
        syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
        lines,
    })
}

fn fetch_better_lyrics_qq(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    let mut url = format!(
        "https://lyrics-api.boidu.dev/qq/getLyrics?s={}&a={}",
        url_encode(title),
        url_encode(artist),
    );
    if !album.is_empty() && album != "Unknown album" {
        url.push_str(&format!("&al={}", url_encode(album)));
    }
    if duration > 10 && duration < 36000 {
        url.push_str(&format!("&d={duration}"));
    }

    let raw = curl_text(&url, 5)?;
    let body = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| {
                v.get("lyrics")
                    .or_else(|| v.get("qrc"))
                    .and_then(|s| s.as_str())
                    .map(String::from)
            })?
    } else {
        raw
    };

    let lines = parse_better_karaoke(&body);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "QQ Karaoke".into(),
        synced: true,
        syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
        lines,
    })
}

fn fetch_lyrics_plus(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    const MIRRORS: &[&str] = &[
        "https://lyricsplus.prjktla.my.id",
        "https://lyricsplus.atomix.one",
        "https://lyricsplus.binimum.org",
        "https://lyricsplus.prjktla.workers.dev",
        "https://lyricsplus-seven.vercel.app",
    ];

    let mut qs = format!(
        "/v2/lyrics/get?title={}&artist={}",
        url_encode(title),
        url_encode(artist)
    );
    if !album.is_empty() && album != "Unknown album" {
        qs.push_str(&format!("&album={}", url_encode(album)));
    }
    if duration > 10 && duration < 36000 {
        qs.push_str(&format!("&duration={duration}"));
    }

    for mirror in MIRRORS {
        let url = format!("{mirror}{qs}");
        let Some(raw) = curl_text(&url, 4) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if let Some(lines) = parse_lyrics_plus_json(&json) {
            if !lines.is_empty() {
                return Some(LyricsResult {
                    provider: "LyricsPlus".into(),
                    synced: true,
                    syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
                    lines,
                });
            }
        }
    }
    None
}

fn json_ms(v: Option<&serde_json::Value>) -> Option<i64> {
    let val = v?;
    val.as_i64().or_else(|| val.as_f64().map(|f| f.round() as i64))
}

fn parse_lyrics_plus_json(json: &serde_json::Value) -> Option<Vec<LyricLine>> {
    let arr = json.get("lyrics")?.as_array()?;
    let mut lines = Vec::with_capacity(arr.len());

    for item in arr {
        let time_ms = json_ms(item.get("time")).unwrap_or(0);
        let dur_ms = json_ms(item.get("duration")).unwrap_or(0);
        let text = item
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let mut syllables = Vec::new();
        let syl_list = item
            .get("syllabus")
            .or_else(|| item.get("syllables"))
            .and_then(|v| v.as_array());
        if let Some(syl_arr) = syl_list {
            for s in syl_arr {
                let st = json_ms(s.get("time")).unwrap_or(time_ms);
                let sd = json_ms(s.get("duration")).unwrap_or(0);
                let stxt = s.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let is_bg = s
                    .get("isBackground")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !stxt.is_empty() {
                    syllables.push(LyricSyllable {
                        time_ms: st,
                        duration_ms: sd,
                        text: stxt.to_string(),
                        is_background: is_bg,
                    });
                }
            }
        }

        if text.is_empty() && syllables.is_empty() {
            continue;
        }
        lines.push(LyricLine {
            time_ms,
            end_ms: if dur_ms > 0 { time_ms + dur_ms } else { 0 },
            text,
            syllables,
        });
    }
    Some(lines)
}

fn fetch_lrclib(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    let mut url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}",
        url_encode(artist),
        url_encode(title)
    );
    if !album.is_empty() && album != "Unknown album" {
        url.push_str(&format!("&album_name={}", url_encode(album)));
    }
    if duration > 10 && duration < 36000 {
        url.push_str(&format!("&duration={duration}"));
    }

    if let Some(raw) = curl_text(&url, 5) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(res) = extract_lrclib_obj(&json) {
                return Some(res);
            }
        }
    }

    let search_url = format!(
        "https://lrclib.net/api/search?q={}",
        url_encode(&format!("{artist} {title}"))
    );
    let raw = curl_text(&search_url, 5)?;
    let arr = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let list = arr.as_array()?;

    for item in list {
        if let Some(res) = extract_lrclib_obj(item) {
            if res.synced {
                return Some(res);
            }
        }
    }
    for item in list {
        if let Some(res) = extract_lrclib_obj(item) {
            return Some(res);
        }
    }
    None
}

fn extract_lrclib_obj(v: &serde_json::Value) -> Option<LyricsResult> {
    if let Some(synced) = v.get("syncedLyrics").and_then(|s| s.as_str()) {
        let enhanced = parse_enhanced_lrc(synced);
        if enhanced.iter().any(|l| !l.syllables.is_empty()) {
            return Some(LyricsResult {
                provider: "LRCLIB".into(),
                synced: true,
                syllable_synced: true,
                lines: enhanced,
            });
        }
        let lines = parse_lrc(synced);
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "LRCLIB".into(),
                synced: true,
                syllable_synced: false,
                lines,
            });
        }
    }
    if let Some(plain) = v.get("plainLyrics").and_then(|s| s.as_str()) {
        let lines: Vec<LyricLine> = plain
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .enumerate()
            .map(|(i, l)| LyricLine {
                time_ms: i as i64 * 3200,
                end_ms: (i as i64 + 1) * 3200,
                text: l.to_string(),
                syllables: Vec::new(),
            })
            .collect();
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "LRCLIB (Plain)".into(),
                synced: false,
                syllable_synced: false,
                lines,
            });
        }
    }
    None
}

// =============================================================================
// Fixed Parsers: TTML, QQ Karaoke (both orders!), Enhanced LRC, Multi-TS LRC
// =============================================================================

pub fn parse_ttml(xml: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    let mut pos = 0usize;

    while let Some(rel_p) = xml[pos..].find("<p") {
        let p_start = pos + rel_p;
        let next_ch = xml[p_start + 2..].chars().next();
        if !matches!(next_ch, Some(' ' | '>' | '\t' | '\n' | '\r')) {
            pos = p_start + 2;
            continue;
        }
        let Some(tag_end_rel) = xml[p_start..].find('>') else {
            break;
        };
        let tag_end = p_start + tag_end_rel;
        let open_tag = &xml[p_start..=tag_end];
        if open_tag.ends_with("/>") {
            pos = tag_end + 1;
            continue;
        }
        let Some(close_rel) = xml[tag_end + 1..].find("</p>") else {
            break;
        };
        let inner = &xml[tag_end + 1..tag_end + 1 + close_rel];
        pos = tag_end + 1 + close_rel + 4;

        let p_begin = extract_xml_attr(open_tag, "begin").and_then(parse_ttml_time_ms);
        let p_end = extract_xml_attr(open_tag, "end").and_then(parse_ttml_time_ms);

        let mut syllables = Vec::new();
        parse_ttml_spans(inner, p_begin.unwrap_or(0), false, &mut syllables);

        let line_text = if !syllables.is_empty() {
            let mut s = String::new();
            for syl in &syllables {
                s.push_str(&syl.text);
            }
            s.trim().to_string()
        } else {
            xml_unescape(&strip_xml_tags(inner)).trim().to_string()
        };

        if line_text.is_empty() && syllables.is_empty() {
            continue;
        }

        let time_ms = p_begin
            .or_else(|| syllables.first().map(|s| s.time_ms))
            .unwrap_or(0);
        let end_ms = p_end
            .or_else(|| syllables.last().map(|s| s.time_ms + s.duration_ms))
            .unwrap_or(0);

        lines.push(LyricLine {
            time_ms,
            end_ms,
            text: line_text,
            syllables,
        });
    }

    lines
}

fn parse_ttml_spans(inner: &str, fallback_begin: i64, parent_bg: bool, out: &mut Vec<LyricSyllable>) {
    let mut i = 0usize;
    let bytes = inner.as_bytes();

    while i < bytes.len() {
        if let Some(rel_span) = inner[i..].find("<span") {
            let s_start = i + rel_span;
            let between = xml_unescape(&strip_xml_tags(&inner[i..s_start]));
            if !between.is_empty() {
                if !between.trim().is_empty() {
                    let (time_ms, text) = match out.last() {
                        Some(last) => (last.time_ms + last.duration_ms, between),
                        None => (fallback_begin, between.trim_start().to_string()),
                    };
                    out.push(LyricSyllable {
                        time_ms,
                        duration_ms: 0,
                        text,
                        is_background: parent_bg,
                    });
                } else if let Some(last) = out.last_mut() {
                    if !last.text.ends_with(' ') && between.contains(' ') {
                        last.text.push(' ');
                    }
                }
            }

            let Some(open_end_rel) = inner[s_start..].find('>') else {
                break;
            };
            let open_end = s_start + open_end_rel;
            let open_tag = &inner[s_start..=open_end];
            if open_tag.ends_with("/>") {
                i = open_end + 1;
                continue;
            }

            let mut depth = 1usize;
            let mut cursor = open_end + 1;
            let mut close_pos = None;
            while cursor < inner.len() {
                let next_open = inner[cursor..].find("<span").map(|p| cursor + p);
                let next_close = inner[cursor..].find("</span>").map(|p| cursor + p);
                match (next_open, next_close) {
                    (Some(o), Some(c)) if o < c => {
                        depth += 1;
                        cursor = o + 5;
                    }
                    (_, Some(c)) => {
                        depth -= 1;
                        if depth == 0 {
                            close_pos = Some(c);
                            break;
                        }
                        cursor = c + 7;
                    }
                    _ => break,
                }
            }

            let Some(c_pos) = close_pos else {
                break;
            };
            let content = &inner[open_end + 1..c_pos];
            let role = extract_xml_attr(open_tag, "ttm:role").unwrap_or("");
            // Skip non-sung translation / romanization metadata spans
            if role.contains("x-translation") || role.contains("x-roman") {
                i = c_pos + 7;
                continue;
            }
            let is_bg = parent_bg || role.contains("x-bg");

            if content.contains("<span") {
                let next_fb = extract_xml_attr(open_tag, "begin")
                    .and_then(parse_ttml_time_ms)
                    .unwrap_or(fallback_begin);
                parse_ttml_spans(content, next_fb, is_bg, out);
            } else {
                let begin = extract_xml_attr(open_tag, "begin")
                    .and_then(parse_ttml_time_ms)
                    .unwrap_or_else(|| {
                        out.last()
                            .map(|l| l.time_ms + l.duration_ms)
                            .unwrap_or(fallback_begin)
                    });
                let end = extract_xml_attr(open_tag, "end").and_then(parse_ttml_time_ms);
                let dur = end.map(|e| (e - begin).max(0)).unwrap_or(0);
                let text = xml_unescape(&strip_xml_tags(content));
                if !text.is_empty() {
                    out.push(LyricSyllable {
                        time_ms: begin,
                        duration_ms: dur,
                        text,
                        is_background: is_bg,
                    });
                }
            }
            i = c_pos + 7;
        } else {
            // Preserve any trailing text after the last `</span>`
            let tail = xml_unescape(&strip_xml_tags(&inner[i..]));
            if !tail.trim().is_empty() && !out.is_empty() {
                let t = out.last().map(|l| l.time_ms + l.duration_ms).unwrap_or(fallback_begin);
                out.push(LyricSyllable {
                    time_ms: t,
                    duration_ms: 0,
                    text: tail.trim_end().to_string(),
                    is_background: parent_bg,
                });
            }
            break;
        }
    }
}

fn extract_xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let pat = format!("{name}={quote}");
        if let Some(idx) = tag.find(&pat) {
            let start = idx + pat.len();
            if let Some(end) = tag[start..].find(quote) {
                return Some(&tag[start..start + end]);
            }
        }
    }
    None
}

fn parse_ttml_time_ms(s: &str) -> Option<i64> {
    let t = s.trim();
    if let Some(secs_str) = t.strip_suffix('s') {
        let secs = secs_str.parse::<f64>().ok()?;
        return Some((secs * 1000.0).round() as i64);
    }
    let parts: Vec<&str> = t.split(':').collect();
    match parts.len() {
        1 => Some((parts[0].parse::<f64>().ok()? * 1000.0).round() as i64),
        2 => {
            let m = parts[0].parse::<f64>().ok()?;
            let s = parts[1].parse::<f64>().ok()?;
            Some(((m * 60.0 + s) * 1000.0).round() as i64)
        }
        3 => {
            let h = parts[0].parse::<f64>().ok()?;
            let m = parts[1].parse::<f64>().ok()?;
            let s = parts[2].parse::<f64>().ok()?;
            Some(((h * 3600.0 + m * 60.0 + s) * 1000.0).round() as i64)
        }
        _ => None,
    }
}

fn strip_xml_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
}

/// Parses BetterLyrics / QQ Karaoke supporting BOTH:
/// - Prefix timing:  `[line_ms,dur_ms](word_ms,word_dur)text...`
/// - Postfix QRC:    `[line_ms,dur_ms]text(word_ms,word_dur)...` (previously dropped the 1st word!)
pub fn parse_better_karaoke(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(close) = trimmed.find(']') else {
            continue;
        };
        let header = &trimmed[1..close];
        let Some((start_s, dur_s)) = header.split_once(',') else {
            continue;
        };
        let (Ok(line_ms), Ok(line_dur)) = (start_s.parse::<i64>(), dur_s.parse::<i64>()) else {
            continue;
        };

        let rest = &trimmed[close + 1..];
        let mut syllables = Vec::new();
        let prefix_style = rest.trim_start().starts_with('(');

        if prefix_style {
            let mut cursor = 0usize;
            while let Some(open_p) = rest[cursor..].find('(') {
                let p_start = cursor + open_p;
                let Some(close_p_rel) = rest[p_start..].find(')') else {
                    break;
                };
                let p_end = p_start + close_p_rel;
                let timing = &rest[p_start + 1..p_end];
                let next_p = rest[p_end + 1..]
                    .find('(')
                    .map(|x| p_end + 1 + x)
                    .unwrap_or(rest.len());
                let word = &rest[p_end + 1..next_p];
                cursor = next_p;

                let parts: Vec<&str> = timing.split(',').collect();
                if parts.len() >= 2 {
                    if let (Ok(wt), Ok(wd)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
                        if !word.is_empty() {
                            syllables.push(LyricSyllable {
                                time_ms: wt,
                                duration_ms: wd,
                                text: word.to_string(),
                                is_background: false,
                            });
                        }
                    }
                }
            }
        } else {
            // QRC postfix style: `word(t,d)word2(t2,d2)` — preserves the first word!
            let mut cursor = 0usize;
            while let Some(open_p) = rest[cursor..].find('(') {
                let p_start = cursor + open_p;
                let Some(close_p_rel) = rest[p_start..].find(')') else {
                    break;
                };
                let p_end = p_start + close_p_rel;
                let word = &rest[cursor..p_start];
                let timing = &rest[p_start + 1..p_end];
                cursor = p_end + 1;

                let parts: Vec<&str> = timing.split(',').collect();
                if parts.len() >= 2 {
                    if let (Ok(wt), Ok(wd)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
                        if !word.is_empty() {
                            syllables.push(LyricSyllable {
                                time_ms: wt,
                                duration_ms: wd,
                                text: word.to_string(),
                                is_background: false,
                            });
                        }
                    }
                }
            }
        }

        let full_text: String = syllables.iter().map(|s| s.text.as_str()).collect();
        if full_text.trim().is_empty() {
            continue;
        }
        lines.push(LyricLine {
            time_ms: line_ms,
            end_ms: line_ms + line_dur,
            text: full_text.trim().to_string(),
            syllables,
        });
    }
    lines
}

/// Parses Enhanced LRC (`[mm:ss.xx] FirstWord <mm:ss.xx>word <mm:ss.xx>word`),
/// preserving any un-tagged first word before the first `<...>`.
pub fn parse_enhanced_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') || !trimmed.contains('<') {
            continue;
        }
        let Some(close) = trimmed.find(']') else {
            continue;
        };
        let Some(line_ms) = parse_lrc_ts_ms(&trimmed[1..close]) else {
            continue;
        };
        let rest = &trimmed[close + 1..];
        let mut syllables = Vec::new();
        let mut cursor = 0usize;

        // Preserve leading word sitting BEFORE the first `<mm:ss.xx>` tag!
        if let Some(first_a) = rest.find('<') {
            let leading = rest[..first_a].trim_start();
            if !leading.trim().is_empty() {
                syllables.push(LyricSyllable {
                    time_ms: line_ms,
                    duration_ms: 0,
                    text: leading.to_string(),
                    is_background: false,
                });
            }
            cursor = first_a;
        }

        while let Some(open_a) = rest[cursor..].find('<') {
            let a_start = cursor + open_a;
            let Some(close_a_rel) = rest[a_start..].find('>') else {
                break;
            };
            let a_end = a_start + close_a_rel;
            let next_a = rest[a_end + 1..]
                .find('<')
                .map(|x| a_end + 1 + x)
                .unwrap_or(rest.len());
            let word = &rest[a_end + 1..next_a];
            cursor = next_a;

            if let Some(wt) = parse_lrc_ts_ms(&rest[a_start + 1..a_end]) {
                if !word.is_empty() {
                    syllables.push(LyricSyllable {
                        time_ms: wt,
                        duration_ms: 0,
                        text: word.to_string(),
                        is_background: false,
                    });
                }
            }
        }

        if !syllables.is_empty() {
            let full: String = syllables.iter().map(|s| s.text.as_str()).collect();
            lines.push(LyricLine {
                time_ms: line_ms,
                end_ms: 0,
                text: full.trim().to_string(),
                syllables,
            });
        }
    }
    lines
}

/// Parses standard & multi-timestamp LRC (`[mm:ss.xx][mm:ss.xx] text`).
pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                break;
            };
            if let Some(ms) = parse_lrc_ts_ms(&rest[1..close]) {
                timestamps.push(ms);
                rest = &rest[close + 1..];
            } else {
                break;
            }
        }
        if timestamps.is_empty() {
            continue;
        }
        let text = rest.trim();
        let display = if text.is_empty() { "♪" } else { text };
        for time_ms in timestamps {
            lines.push(LyricLine {
                time_ms,
                end_ms: 0,
                text: display.to_string(),
                syllables: Vec::new(),
            });
        }
    }
    lines
}

fn parse_lrc_ts_ms(ts: &str) -> Option<i64> {
    let (min_s, sec_s) = ts.trim().split_once(':')?;
    let min = min_s.parse::<f64>().ok()?;
    let sec = sec_s.parse::<f64>().ok()?;
    Some(((min * 60.0 + sec) * 1000.0).round() as i64)
}

fn curl_text(url: &str, timeout_secs: u32) -> Option<String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            &timeout_secs.to_string(),
            "-A",
            "rustxia-island/0.7 (RustWave Lyrics Engine)",
            url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
