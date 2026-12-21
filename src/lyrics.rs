//! Ultra-fast parallel-racing multi-provider syllable & character-synced lyrics engine.
//!
//! Speed architecture (v0.7.1):
//! 1. **Instant Disk + RAM Cache** (`~/.cache/rustxia-island/lyrics/`): < 1 ms load on replayed tracks.
//! 2. **Parallel Wave 0 Race** (`std::thread` + `mpsc::channel`, tight 2s connect / 4s max timeouts):
//!    Fires `BetterLyrics`, `Kugou KRC`, `LyricsPlus`, `Apple Music`, `Syllable-Sync (BiniLyrics)`,
//!    and `LRCLIB` **simultaneously**.
//!    - **Instant Progressive Display:** If a fast line-synced source (`LRCLIB`) responds in ~250ms,
//!      it renders immediately while word-sync threads finish — and seamlessly upgrades to glowing
//!      character-sync the millisecond any syllable provider returns!
//!    - **Early Exit:** The instant any syllable-synced provider succeeds, the wave returns without
//!      waiting for stragglers.
//! 3. **Parallel Wave 1 Fallback** (only runs if Wave 0 found no syllable-synced lyrics):
//!    Fires `QQ Karaoke`, `Musixmatch (Catalog)`, `lrc.red`, `Unison`, `LastWave`,
//!    `YouTube Music / Captions`, `Megalobiz`, and `Genius` concurrently.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc, Arc, Mutex, OnceLock,
};
use std::thread;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsProviderId {
    Auto,
    LastWave,
    LrcRed,
    AppleMusic,
    BetterLyrics,
    QqKaraoke,
    Kugou,
    SyllableSync,
    Musixmatch,
    Lrclib,
    LyricsPlus,
    Unison,
    YoutubeCaptions,
    YoutubeMusic,
    Megalobiz,
    Genius,
}

impl LyricsProviderId {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().replace(['-', ' ', '.'], "_").as_str() {
            "lastwave" => Self::LastWave,
            "lrc_red" | "lrcred" => Self::LrcRed,
            "apple_music" | "apple" | "applemusic" | "paxsenix" => Self::AppleMusic,
            "better_lyrics" | "betterlyrics" | "ttml" => Self::BetterLyrics,
            "qq_karaoke" | "qq" | "qqkaraoke" | "better_lyrics_portato" => Self::QqKaraoke,
            "kugou" | "kugou_krc" | "krc" => Self::Kugou,
            "syllable_sync" | "syllablesync" | "bini" | "bini_lyrics" | "binilyrics" => Self::SyllableSync,
            "musixmatch" | "catalog" | "mxm" => Self::Musixmatch,
            "lrclib" => Self::Lrclib,
            "lyrics_plus" | "lyricsplus" => Self::LyricsPlus,
            "unison" => Self::Unison,
            "youtube_captions" | "yt_captions" | "ytcaptions" => Self::YoutubeCaptions,
            "youtube_music" | "yt_music" | "ytmusic" | "ytm" => Self::YoutubeMusic,
            "megalobiz" => Self::Megalobiz,
            "genius" => Self::Genius,
            _ => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::LastWave => "LastWave",
            Self::LrcRed => "lrc.red",
            Self::AppleMusic => "Apple Music",
            Self::BetterLyrics => "BetterLyrics",
            Self::QqKaraoke => "QQ Karaoke",
            Self::Kugou => "Kugou KRC",
            Self::SyllableSync => "Syllable-Sync",
            Self::Musixmatch => "Catalog (Musixmatch)",
            Self::Lrclib => "LRCLIB",
            Self::LyricsPlus => "LyricsPlus",
            Self::Unison => "Unison",
            Self::YoutubeCaptions => "YouTube Captions",
            Self::YoutubeMusic => "YouTube Music",
            Self::Megalobiz => "Megalobiz",
            Self::Genius => "Genius",
        }
    }

    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::BetterLyrics,
        Self::Kugou,
        Self::LyricsPlus,
        Self::AppleMusic,
        Self::SyllableSync,
        Self::Lrclib,
        Self::QqKaraoke,
        Self::Musixmatch,
        Self::LrcRed,
        Self::Unison,
        Self::LastWave,
        Self::YoutubeMusic,
        Self::YoutubeCaptions,
        Self::Megalobiz,
        Self::Genius,
    ];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LastWave => "lastwave",
            Self::LrcRed => "lrc_red",
            Self::AppleMusic => "apple_music",
            Self::BetterLyrics => "better_lyrics",
            Self::QqKaraoke => "qq_karaoke",
            Self::Kugou => "kugou",
            Self::SyllableSync => "syllable_sync",
            Self::Musixmatch => "musixmatch",
            Self::Lrclib => "lrclib",
            Self::LyricsPlus => "lyrics_plus",
            Self::Unison => "unison",
            Self::YoutubeCaptions => "youtube_captions",
            Self::YoutubeMusic => "youtube_music",
            Self::Megalobiz => "megalobiz",
            Self::Genius => "genius",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricSyllable {
    pub time_ms: i64,
    pub duration_ms: i64,
    pub text: String,
    pub is_background: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub syllables: Vec<LyricSyllable>,
}

impl LyricLine {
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

        // Preserve any leading word present in `self.text` that a syllable array omitted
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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

    /// Quality rank used when racing parallel providers:
    /// 3 = word/syllable-synced, 2 = line-synced, 1 = plain text
    fn quality(&self) -> u8 {
        if self.syllable_synced {
            3
        } else if self.synced {
            2
        } else {
            1
        }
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
    mem_cache: HashMap<String, LyricsResult>,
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

fn ready_snapshot(res: LyricsResult) -> Arc<LyricsSnapshot> {
    Arc::new(LyricsSnapshot {
        version: SNAPSHOT_VER.fetch_add(1, Ordering::Relaxed),
        status: LyricsStatus::Ready,
        provider: res.provider,
        synced: res.synced,
        syllable_synced: res.syllable_synced,
        lines: res.lines,
    })
}

pub struct LyricsProvider {
    shared: Arc<Mutex<SharedLyrics>>,
    last_key: String,
    preferred: LyricsProviderId,
}

impl LyricsProvider {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(SharedLyrics {
                track_key: String::new(),
                snapshot: empty_snapshot(LyricsStatus::Empty),
                mem_cache: HashMap::with_capacity(16),
            })),
            last_key: String::new(),
            preferred: LyricsProviderId::Auto,
        }
    }

    pub fn set_preferred_provider(&mut self, provider: LyricsProviderId) {
        if self.preferred != provider {
            self.preferred = provider;
            self.last_key.clear();
        }
    }

    pub fn clear_cache(&mut self) {
        self.last_key.clear();
        if let Ok(mut g) = self.shared.lock() {
            g.mem_cache.clear();
        }
        let dir = lyrics_cache_dir();
        let _ = fs::remove_dir_all(&dir);
    }

    /// Returns `true` if the track changed (caller resets scroll cache).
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

        let pref = self.preferred;
        let key = format!("{}::{}::{}", pref.label(), a.to_ascii_lowercase(), t.to_ascii_lowercase());
        if key == self.last_key {
            return false;
        }
        self.last_key = key.clone();

        // 1. Instant In-Memory Cache check (< 10 microseconds!)
        if let Ok(mut g) = self.shared.lock() {
            g.track_key = key.clone();
            if let Some(cached) = g.mem_cache.get(&key).cloned() {
                g.snapshot = ready_snapshot(cached);
                return true;
            }
            // 2. Instant On-Disk Cache check (< 1 millisecond!)
            if let Some(disk_res) = load_disk_cache(&key) {
                if g.mem_cache.len() >= 8 {
                    g.mem_cache.clear();
                }
                g.mem_cache.insert(key.clone(), disk_res.clone());
                g.snapshot = ready_snapshot(disk_res);
                return true;
            }
            g.snapshot = empty_snapshot(LyricsStatus::Loading);
        }

        let shared = Arc::clone(&self.shared);
        let artist_s = a.to_string();
        let title_s = t.to_string();
        let album_s = album.trim().to_string();
        let dur_i = duration_sec.round() as i64;

        thread::Builder::new()
            .name("rustxia-lyrics-race".into())
            .spawn(move || {
                // Helper closure that progressively publishes better results immediately!
                let publish = |res: &LyricsResult, is_final: bool| {
                    if let Ok(mut g) = shared.lock() {
                        if g.track_key != key {
                            return;
                        }
                        let cur_q = if g.snapshot.status == LyricsStatus::Ready {
                            if g.snapshot.syllable_synced { 3 } else if g.snapshot.synced { 2 } else { 1 }
                        } else {
                            0
                        };
                        if res.quality() > cur_q || (is_final && cur_q == 0) {
                            g.snapshot = ready_snapshot(res.clone());
                        }
                        if is_final {
                            if g.mem_cache.len() >= 8 {
                                g.mem_cache.clear();
                            }
                            g.mem_cache.insert(key.clone(), res.clone());
                            save_disk_cache(&key, res);
                            crate::trim_heap();
                        }
                    }
                };

                let final_res = if pref == LyricsProviderId::Auto {
                    fetch_auto_parallel_waves(&artist_s, &title_s, &album_s, dur_i, |early| {
                        publish(early, false);
                    })
                } else {
                    fetch_single_provider(pref, &artist_s, &title_s, &album_s, dur_i)
                };

                match final_res {
                    Some(res) if !res.lines.is_empty() => {
                        publish(&res, true);
                    }
                    _ => {
                        if let Ok(mut g) = shared.lock() {
                            if g.track_key == key && g.snapshot.status != LyricsStatus::Ready {
                                g.snapshot = empty_snapshot(LyricsStatus::NotFound);
                            }
                        }
                    }
                }
            })
            .ok();

        true
    }

    pub fn snapshot(&self) -> Arc<LyricsSnapshot> {
        if let Ok(g) = self.shared.lock() {
            Arc::clone(&g.snapshot)
        } else {
            empty_snapshot(LyricsStatus::Empty)
        }
    }

    /// Cheap CPU-only check returning `(snapshot_version, active_line_idx)` so Low-Profile mode
    /// only commits a Wayland frame when the lyric line ACTUALLY changes (once every ~3-5s)!
    pub fn active_line_key(&self, pos_ms: i64, progress: f32) -> (u64, usize) {
        let snap = self.snapshot();
        if snap.status != LyricsStatus::Ready || snap.lines.is_empty() {
            return (snap.version, usize::MAX);
        }
        let idx = if snap.synced {
            let mut best = 0usize;
            for (i, line) in snap.lines.iter().enumerate() {
                if line.time_ms <= pos_ms + 80 {
                    best = i;
                } else {
                    break;
                }
            }
            best
        } else {
            ((progress * (snap.lines.len().saturating_sub(1)) as f32).round() as usize)
                .min(snap.lines.len() - 1)
        };
        (snap.version, idx)
    }
}

// =============================================================================
// On-Disk JSON Lyrics Cache (~/.cache/rustxia-island/lyrics/)
// =============================================================================

fn lyrics_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("rustxia-island/lyrics")
}

fn cache_path_for(key: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    lyrics_cache_dir().join(format!("{:016x}.json", h.finish()))
}

fn load_disk_cache(key: &str) -> Option<LyricsResult> {
    let raw = fs::read_to_string(cache_path_for(key)).ok()?;
    let res: LyricsResult = serde_json::from_str(&raw).ok()?;
    if res.lines.is_empty() {
        None
    } else {
        Some(res)
    }
}

fn save_disk_cache(key: &str, res: &LyricsResult) {
    let dir = lyrics_cache_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string(res) {
        let _ = fs::write(cache_path_for(key), json);
    }
}

// =============================================================================
// Parallel Racing Wave Engine (Zero Sequential Waiting!)
// =============================================================================

fn run_parallel_wave<F>(
    providers: &[LyricsProviderId],
    artist: &str,
    title: &str,
    album: &str,
    duration: i64,
    mut on_early: F,
) -> Option<LyricsResult>
where
    F: FnMut(&LyricsResult),
{
    let (tx, rx) = mpsc::channel::<Option<LyricsResult>>();
    let total = providers.len();

    for &pid in providers {
        let tx_c = tx.clone();
        let a = artist.to_string();
        let t = title.to_string();
        let al = album.to_string();
        thread::Builder::new()
            .name(format!("lyr-{}", pid.label()))
            .spawn(move || {
                let res = fetch_single_provider(pid, &a, &t, &al, duration);
                let _ = tx_c.send(res);
            })
            .ok();
    }
    drop(tx);

    let mut best: Option<LyricsResult> = None;
    for _ in 0..total {
        let Ok(item) = rx.recv() else {
            break;
        };
        let Some(mut res) = item else {
            continue;
        };
        if res.lines.is_empty() {
            continue;
        }
        res.normalize_syllable_timings();

        let is_better = best.as_ref().map(|b| res.quality() > b.quality()).unwrap_or(true);
        if is_better {
            on_early(&res);
            let got_word_sync = res.syllable_synced;
            best = Some(res);
            // Early exit the instant ANY word/syllable-synced provider finishes!
            if got_word_sync {
                return best;
            }
        }
    }
    best
}

fn fetch_auto_parallel_waves<F>(
    artist: &str,
    title: &str,
    album: &str,
    duration: i64,
    mut on_early: F,
) -> Option<LyricsResult>
where
    F: FnMut(&LyricsResult),
{
    // Wave 0: Fastest word-sync providers + ultra-fast LRCLIB raced concurrently!
    const WAVE_0: &[LyricsProviderId] = &[
        LyricsProviderId::BetterLyrics,
        LyricsProviderId::Kugou,
        LyricsProviderId::LyricsPlus,
        LyricsProviderId::AppleMusic,
        LyricsProviderId::SyllableSync,
        LyricsProviderId::Lrclib,
    ];

    let mut best = run_parallel_wave(WAVE_0, artist, title, album, duration, &mut on_early);
    if best.as_ref().map(|r| r.syllable_synced).unwrap_or(false) {
        return best;
    }

    // Wave 1: Remaining word-sync & catalog providers raced concurrently!
    const WAVE_1: &[LyricsProviderId] = &[
        LyricsProviderId::QqKaraoke,
        LyricsProviderId::Musixmatch,
        LyricsProviderId::LrcRed,
        LyricsProviderId::Unison,
        LyricsProviderId::LastWave,
        LyricsProviderId::YoutubeMusic,
        LyricsProviderId::YoutubeCaptions,
    ];

    if let Some(w1) = run_parallel_wave(WAVE_1, artist, title, album, duration, &mut on_early) {
        let better = best.as_ref().map(|b| w1.quality() > b.quality()).unwrap_or(true);
        if better {
            best = Some(w1);
        }
    }
    if best.as_ref().map(|r| r.synced).unwrap_or(false) {
        return best;
    }

    // Wave 2: Plain-text & LRC scraper fallbacks (only if nothing synced was found)
    const WAVE_2: &[LyricsProviderId] = &[LyricsProviderId::Megalobiz, LyricsProviderId::Genius];
    if let Some(w2) = run_parallel_wave(WAVE_2, artist, title, album, duration, &mut on_early) {
        let better = best.as_ref().map(|b| w2.quality() > b.quality()).unwrap_or(true);
        if better {
            best = Some(w2);
        }
    }

    best
}

fn fetch_single_provider(
    id: LyricsProviderId,
    artist: &str,
    title: &str,
    album: &str,
    duration: i64,
) -> Option<LyricsResult> {
    let mut res = match id {
        LyricsProviderId::Auto => return None,
        LyricsProviderId::BetterLyrics => fetch_better_lyrics_ttml(artist, title, album, duration),
        LyricsProviderId::QqKaraoke => fetch_better_lyrics_qq(artist, title, album, duration),
        LyricsProviderId::Kugou => fetch_kugou_krc(artist, title, duration),
        LyricsProviderId::LyricsPlus => fetch_lyrics_plus_fast(artist, title, album, duration, "LyricsPlus"),
        LyricsProviderId::SyllableSync => fetch_bini_lyrics(artist, title, album, duration),
        LyricsProviderId::AppleMusic => fetch_apple_music_paxsenix(artist, title, album, duration),
        LyricsProviderId::LastWave => fetch_lastwave_aggregated(artist, title, album, duration),
        LyricsProviderId::Unison => fetch_unison_ttml(artist, title, album, duration),
        LyricsProviderId::LrcRed => fetch_lrc_red(artist, title, album, duration),
        LyricsProviderId::Lrclib => fetch_lrclib(artist, title, album, duration),
        LyricsProviderId::Musixmatch => fetch_musixmatch(artist, title, duration),
        LyricsProviderId::YoutubeMusic => fetch_youtube_music(artist, title),
        LyricsProviderId::YoutubeCaptions => fetch_youtube_captions(artist, title),
        LyricsProviderId::Megalobiz => fetch_megalobiz(artist, title),
        LyricsProviderId::Genius => fetch_genius_plain(artist, title),
    }?;
    res.normalize_syllable_timings();
    if res.lines.is_empty() {
        None
    } else {
        Some(res)
    }
}

// =============================================================================
// 15 Concrete Lyrics Providers (Tight 2s connect / 4s max timeouts)
// =============================================================================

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

    let raw = curl_text(&url, 4)?;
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

    let raw = curl_text(&url, 4)?;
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

/// Races top LyricsPlus mirrors concurrently (instead of waiting 4s * 5 = 20s sequentially!).
fn fetch_lyrics_plus_fast(
    artist: &str,
    title: &str,
    album: &str,
    duration: i64,
    provider_label: &str,
) -> Option<LyricsResult> {
    const MIRRORS: &[&str] = &[
        "https://lyricsplus.prjktla.my.id",
        "https://lyricsplus.atomix.one",
        "https://lyricsplus.prjktla.workers.dev",
    ];
    race_lyrics_plus_mirrors(MIRRORS, artist, title, album, duration, provider_label)
}

fn fetch_bini_lyrics(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    const MIRRORS: &[&str] = &[
        "https://lyricsplus.binimum.org",
        "https://lyricsplus-seven.vercel.app",
    ];
    race_lyrics_plus_mirrors(MIRRORS, artist, title, album, duration, "Syllable-Sync")
}

fn race_lyrics_plus_mirrors(
    mirrors: &[&str],
    artist: &str,
    title: &str,
    album: &str,
    duration: i64,
    provider_label: &str,
) -> Option<LyricsResult> {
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

    let (tx, rx) = mpsc::channel::<Option<Vec<LyricLine>>>();
    for &mirror in mirrors {
        let url = format!("{mirror}{qs}");
        let tx_c = tx.clone();
        thread::Builder::new()
            .name("lyr-lp-mirror".into())
            .spawn(move || {
                let res = curl_text(&url, 3)
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|json| parse_lyrics_plus_json(&json))
                    .filter(|l| !l.is_empty());
                let _ = tx_c.send(res);
            })
            .ok();
    }
    drop(tx);

    let mut fallback_lines: Option<Vec<LyricLine>> = None;
    for _ in 0..mirrors.len() {
        let Ok(item) = rx.recv() else {
            break;
        };
        if let Some(lines) = item {
            let has_syl = lines.iter().any(|l| !l.syllables.is_empty());
            if has_syl {
                return Some(LyricsResult {
                    provider: provider_label.into(),
                    synced: true,
                    syllable_synced: true,
                    lines,
                });
            }
            if fallback_lines.is_none() {
                fallback_lines = Some(lines);
            }
        }
    }

    fallback_lines.map(|lines| LyricsResult {
        provider: provider_label.into(),
        synced: true,
        syllable_synced: false,
        lines,
    })
}

/// Apple Music / Paxsenix syllable-synced TTML / JSON provider.
fn fetch_apple_music_paxsenix(
    artist: &str,
    title: &str,
    _album: &str,
    _duration: i64,
) -> Option<LyricsResult> {
    let search_url = format!(
        "https://lyrics.paxsenix.org/apple-music/search?q={}",
        url_encode(&format!("{artist} {title}"))
    );
    let raw = curl_text(&search_url, 4)?;
    let arr: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let id = arr
        .as_array()
        .and_then(|a| a.first())
        .and_then(|item| {
            item.get("id")
                .and_then(|v| v.as_str().map(String::from).or_else(|| v.as_i64().map(|n| n.to_string())))
        })?;

    let lyr_url = format!("https://lyrics.paxsenix.org/apple-music/lyrics?id={}", url_encode(&id));
    let lyr_raw = curl_text(&lyr_url, 4)?;

    if lyr_raw.contains("<p ") || lyr_raw.contains("<tt") {
        let lines = parse_ttml(&lyr_raw);
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "Apple Music".into(),
                synced: true,
                syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
                lines,
            });
        }
    }

    let json: serde_json::Value = serde_json::from_str(&lyr_raw).ok()?;
    if let Some(ttml) = json.get("ttml").or_else(|| json.get("ttmlContent")).and_then(|v| v.as_str()) {
        let lines = parse_ttml(ttml);
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "Apple Music".into(),
                synced: true,
                syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
                lines,
            });
        }
    }
    if let Some(lines) = parse_paxsenix_content_json(&json) {
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "Apple Music".into(),
                synced: true,
                syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
                lines,
            });
        }
    }
    None
}

fn parse_paxsenix_content_json(json: &serde_json::Value) -> Option<Vec<LyricLine>> {
    let arr = json.get("content")?.as_array()?;
    let mut lines = Vec::with_capacity(arr.len());
    for item in arr {
        let time_ms = json_ms(item.get("timestamp")).unwrap_or(0);
        let end_ms = json_ms(item.get("endtime")).unwrap_or(0);
        let mut syllables = Vec::new();
        let mut text_str = String::new();

        if let Some(t_arr) = item.get("text").and_then(|v| v.as_array()) {
            for s in t_arr {
                let st = json_ms(s.get("timestamp")).unwrap_or(time_ms);
                let se = json_ms(s.get("endtime")).unwrap_or(0);
                let word = s.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let part = s.get("part").and_then(|v| v.as_bool()).unwrap_or(false);
                if !word.is_empty() {
                    let mut w_str = word.to_string();
                    if !part && !w_str.ends_with(' ') {
                        w_str.push(' ');
                    }
                    text_str.push_str(&w_str);
                    syllables.push(LyricSyllable {
                        time_ms: st,
                        duration_ms: if se > st { se - st } else { 0 },
                        text: w_str,
                        is_background: false,
                    });
                }
            }
        } else if let Some(s) = item.get("text").and_then(|v| v.as_str()) {
            text_str = s.trim().to_string();
        }

        if !text_str.trim().is_empty() {
            lines.push(LyricLine {
                time_ms,
                end_ms,
                text: text_str.trim().to_string(),
                syllables,
            });
        }
    }
    Some(lines)
}

fn fetch_lastwave_aggregated(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    // Primary word-sync aggregator combining LyricsPlus v2 + Apple Music format
    let mut res = fetch_lyrics_plus_fast(artist, title, album, duration, "LastWave")
        .or_else(|| fetch_apple_music_paxsenix(artist, title, album, duration))?;
    res.provider = "LastWave".into();
    Some(res)
}

fn fetch_unison_ttml(artist: &str, title: &str, album: &str, duration: i64) -> Option<LyricsResult> {
    let mut url = format!(
        "https://lyrics-api.boidu.dev/ttml/getLyrics?s={}&a={}&source=unison",
        url_encode(title),
        url_encode(artist)
    );
    if !album.is_empty() && album != "Unknown album" {
        url.push_str(&format!("&al={}", url_encode(album)));
    }
    if duration > 10 && duration < 36000 {
        url.push_str(&format!("&d={duration}"));
    }
    let raw = curl_text(&url, 4)?;
    let ttml = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("ttml").or_else(|| v.get("lyrics")).and_then(|s| s.as_str()).map(String::from))?
    } else {
        raw
    };
    let lines = parse_ttml(&ttml);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "Unison".into(),
        synced: true,
        syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
        lines,
    })
}

fn fetch_lrc_red(artist: &str, title: &str, _album: &str, _duration: i64) -> Option<LyricsResult> {
    let url = format!(
        "https://lrc.red/api/lyrics?title={}&artist={}",
        url_encode(title),
        url_encode(artist)
    );
    let raw = curl_text(&url, 3)?;
    let lrc_body = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| {
                v.get("syncedLyrics")
                    .or_else(|| v.get("lrc"))
                    .or_else(|| v.get("lyrics"))
                    .and_then(|s| s.as_str())
                    .map(String::from)
            })?
    } else {
        raw
    };
    let enh = parse_enhanced_lrc(&lrc_body);
    if enh.iter().any(|l| !l.syllables.is_empty()) {
        return Some(LyricsResult {
            provider: "lrc.red".into(),
            synced: true,
            syllable_synced: true,
            lines: enh,
        });
    }
    let lines = parse_lrc(&lrc_body);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "lrc.red".into(),
        synced: true,
        syllable_synced: false,
        lines,
    })
}

// -----------------------------------------------------------------------------
// Kugou KRC (Word/Syllable-Synced — Zero-Dep Base64 + XOR + Pure-Rust Zlib)
// -----------------------------------------------------------------------------
const KRC_XOR_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

fn fetch_kugou_krc(artist: &str, title: &str, duration_sec: i64) -> Option<LyricsResult> {
    let keyword = format!("{artist} - {title}");
    let dur_ms = if duration_sec > 10 && duration_sec < 36000 {
        duration_sec * 1000
    } else {
        0
    };

    let mut cand = kugou_search_candidates(&keyword, None, dur_ms);

    if cand.is_none() {
        let song_url = format!(
            "https://mobiles.kugou.com/api/v3/search/song?format=json&keyword={}&page=1&pagesize=4",
            url_encode(&keyword)
        );
        if let Some(raw) = curl_text(&song_url, 3) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(info) = json
                    .get("data")
                    .and_then(|d| d.get("info"))
                    .and_then(|a| a.as_array())
                {
                    for item in info.iter().take(2) {
                        if let Some(hash) = item.get("hash").and_then(|v| v.as_str()) {
                            let h_dur = item
                                .get("duration")
                                .and_then(|v| v.as_i64())
                                .map(|s| s * 1000)
                                .unwrap_or(dur_ms);
                            cand = kugou_search_candidates(&keyword, Some(hash), h_dur);
                            if cand.is_some() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    let (id, accesskey) = cand?;
    let dl_url = format!(
        "https://lyrics.kugou.com/download?ver=1&client=pc&id={}&accesskey={}&fmt=krc&charset=utf8",
        url_encode(&id),
        url_encode(&accesskey),
    );
    let raw = curl_text(&dl_url, 4)?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let content_b64 = json.get("content")?.as_str()?;

    let krc_text = decrypt_kugou_krc_b64(content_b64)?;
    let lines = parse_kugou_krc(&krc_text);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "Kugou KRC".into(),
        synced: true,
        syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
        lines,
    })
}

fn kugou_search_candidates(keyword: &str, hash: Option<&str>, dur_ms: i64) -> Option<(String, String)> {
    let mut url = format!(
        "https://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword={}",
        url_encode(keyword)
    );
    if let Some(h) = hash {
        url.push_str(&format!("&hash={}", url_encode(h)));
    }
    if dur_ms > 0 {
        url.push_str(&format!("&duration={dur_ms}"));
    }
    let raw = curl_text(&url, 3)?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let list = json.get("candidates")?.as_array()?;
    let best = list.first()?;
    let id = best.get("id")?.as_str()?.to_string();
    let accesskey = best.get("accesskey")?.as_str()?.to_string();
    Some((id, accesskey))
}

// -----------------------------------------------------------------------------
// Musixmatch (Catalog — Cached Desktop Token + Richsync / Subtitles)
// -----------------------------------------------------------------------------
static MXM_TOKEN: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn get_musixmatch_token() -> Option<String> {
    let lock = MXM_TOKEN.get_or_init(|| Mutex::new(None));
    if let Ok(g) = lock.lock() {
        if let Some(ref tok) = *g {
            return Some(tok.clone());
        }
    }
    let url = "https://apic-desktop.musixmatch.com/ws/1.1/token.get?app_id=web-desktop-app-v1.0";
    let raw = curl_text_with_headers(
        url,
        4,
        &[
            "Cookie: x-mxm-token-guid=",
            "Authority: apic-desktop.musixmatch.com",
        ],
    )?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let tok = json
        .get("message")?
        .get("body")?
        .get("user_token")?
        .as_str()?
        .to_string();
    if tok.is_empty() || tok.contains("UpgradeOnly") {
        return None;
    }
    if let Ok(mut g) = lock.lock() {
        *g = Some(tok.clone());
    }
    Some(tok)
}

fn fetch_musixmatch(artist: &str, title: &str, duration_sec: i64) -> Option<LyricsResult> {
    let token = get_musixmatch_token()?;
    let mut url = format!(
        "https://apic-desktop.musixmatch.com/ws/1.1/macro.subtitles.get?format=json&namespace=lyrics_richsynched&subtitle_format=lrc&q_artist={}&q_track={}&usertoken={}&app_id=web-desktop-app-v1.0",
        url_encode(artist),
        url_encode(title),
        url_encode(&token),
    );
    if duration_sec > 10 && duration_sec < 36000 {
        url.push_str(&format!("&f_subtitle_length={duration_sec}&f_subtitle_length_max_deviation=5"));
    }
    let raw = curl_text_with_headers(&url, 4, &["Authority: apic-desktop.musixmatch.com"])?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let calls = json.get("message")?.get("body")?.get("macro_calls")?;

    // 1. Try word-level richsync first
    if let Some(rich_str) = calls
        .get("track.richsync.get")
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("body"))
        .and_then(|b| b.get("richsync"))
        .and_then(|r| r.get("richsync_body"))
        .and_then(|s| s.as_str())
    {
        if let Some(lines) = parse_musixmatch_richsync(rich_str) {
            if !lines.is_empty() {
                return Some(LyricsResult {
                    provider: "Musixmatch".into(),
                    synced: true,
                    syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
                    lines,
                });
            }
        }
    }

    // 2. Line-synced LRC subtitle fallback
    if let Some(sub_str) = calls
        .get("track.subtitles.get")
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("body"))
        .and_then(|b| b.get("subtitle_list"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.get("subtitle"))
        .and_then(|s| s.get("subtitle_body"))
        .and_then(|s| s.as_str())
    {
        let lines = parse_lrc(sub_str);
        if !lines.is_empty() {
            return Some(LyricsResult {
                provider: "Musixmatch".into(),
                synced: true,
                syllable_synced: false,
                lines,
            });
        }
    }

    None
}

fn parse_musixmatch_richsync(raw: &str) -> Option<Vec<LyricLine>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(raw).ok()?;
    let mut lines = Vec::with_capacity(arr.len());
    for item in arr {
        let ts = item.get("ts").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let te = item.get("te").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let line_ms = (ts * 1000.0).round() as i64;
        let end_ms = (te * 1000.0).round() as i64;
        let text = item.get("x").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

        let mut syllables = Vec::new();
        if let Some(l_arr) = item.get("l").and_then(|v| v.as_array()) {
            for w in l_arr {
                let c = w.get("c").and_then(|v| v.as_str()).unwrap_or("");
                let o = w.get("o").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if !c.is_empty() {
                    syllables.push(LyricSyllable {
                        time_ms: line_ms + (o * 1000.0).round() as i64,
                        duration_ms: 0,
                        text: c.to_string(),
                        is_background: false,
                    });
                }
            }
        }
        if !text.is_empty() || !syllables.is_empty() {
            lines.push(LyricLine {
                time_ms: line_ms,
                end_ms,
                text,
                syllables,
            });
        }
    }
    Some(lines)
}

// -----------------------------------------------------------------------------
// LRCLIB, YouTube Music / Captions, Megalobiz, Genius
// -----------------------------------------------------------------------------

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

    if let Some(raw) = curl_text(&url, 3) {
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
    let raw = curl_text(&search_url, 3)?;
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
        let lines = plain_text_to_lines(plain);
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

fn fetch_youtube_music(artist: &str, title: &str) -> Option<LyricsResult> {
    // Query LyricsPlus YouTube Music source directly
    let url = format!(
        "https://lyricsplus.prjktla.my.id/v2/lyrics/get?title={}&artist={}&source=youtube",
        url_encode(title),
        url_encode(artist)
    );
    let raw = curl_text(&url, 3)?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let lines = parse_lyrics_plus_json(&json)?;
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "YouTube Music".into(),
        synced: true,
        syllable_synced: lines.iter().any(|l| !l.syllables.is_empty()),
        lines,
    })
}

fn fetch_youtube_captions(artist: &str, title: &str) -> Option<LyricsResult> {
    // Search YouTube for videoId -> extract captionTracks -> parse timedtext json3
    let search_url = format!(
        "https://www.youtube.com/results?search_query={}",
        url_encode(&format!("{artist} {title} lyrics"))
    );
    let html = curl_text(&search_url, 4)?;
    let vid_marker = "\"videoId\":\"";
    let start = html.find(vid_marker)? + vid_marker.len();
    let video_id = &html[start..start.saturating_add(11).min(html.len())];
    if video_id.len() != 11 {
        return None;
    }

    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let watch_html = curl_text(&watch_url, 4)?;
    let cap_marker = "\"captionTracks\":[";
    let c_start = watch_html.find(cap_marker)? + cap_marker.len();
    let bu_marker = "\"baseUrl\":\"";
    let b_rel = watch_html[c_start..].find(bu_marker)?;
    let b_start = c_start + b_rel + bu_marker.len();
    let b_end = watch_html[b_start..].find('"')?;
    let base_url = watch_html[b_start..b_start + b_end]
        .replace("\\u0026", "&")
        .replace("\\/", "/");

    let json3_url = format!("{base_url}&fmt=json3");
    let cap_raw = curl_text(&json3_url, 3)?;
    let json: serde_json::Value = serde_json::from_str(&cap_raw).ok()?;
    let events = json.get("events")?.as_array()?;
    let mut lines = Vec::new();
    for ev in events {
        let t_ms = ev.get("tStartMs").and_then(|v| v.as_i64())?;
        let d_ms = ev.get("dDurationMs").and_then(|v| v.as_i64()).unwrap_or(0);
        let Some(segs) = ev.get("segs").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut text = String::new();
        for seg in segs {
            if let Some(s) = seg.get("utf8").and_then(|v| v.as_str()) {
                text.push_str(s);
            }
        }
        let clean = text.replace('\n', " ").trim().to_string();
        if !clean.is_empty() && !clean.starts_with('[') {
            lines.push(LyricLine {
                time_ms: t_ms,
                end_ms: if d_ms > 0 { t_ms + d_ms } else { 0 },
                text: clean,
                syllables: Vec::new(),
            });
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "YouTube Captions".into(),
        synced: true,
        syllable_synced: false,
        lines,
    })
}

fn fetch_megalobiz(artist: &str, title: &str) -> Option<LyricsResult> {
    let url = format!(
        "https://www.megalobiz.com/search/all?qry={}",
        url_encode(&format!("{artist} {title}"))
    );
    let html = curl_text(&url, 4)?;
    let href_marker = "href=\"/lrc/maker/";
    let h_start = html.find(href_marker)? + 6;
    let h_end = html[h_start..].find('"')?;
    let page_url = format!("https://www.megalobiz.com{}", &html[h_start..h_start + h_end]);
    let page = curl_text(&page_url, 4)?;
    let span_marker = "class=\"lyrics_details entity_more_info\"";
    let s_pos = page.find(span_marker)?;
    let body_start = page[s_pos..].find('>')? + s_pos + 1;
    let body_end = page[body_start..].find("</span>")? + body_start;
    let raw_lrc = xml_unescape(&strip_xml_tags(&page[body_start..body_end].replace("<br>", "\n")));
    let lines = parse_lrc(&raw_lrc);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "Megalobiz".into(),
        synced: true,
        syllable_synced: false,
        lines,
    })
}

fn fetch_genius_plain(artist: &str, title: &str) -> Option<LyricsResult> {
    let url = format!(
        "https://genius.com/api/search/song?q={}",
        url_encode(&format!("{artist} {title}"))
    );
    let raw = curl_text(&url, 4)?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let song_url = json
        .get("response")?
        .get("sections")?
        .as_array()?
        .first()?
        .get("hits")?
        .as_array()?
        .first()?
        .get("result")?
        .get("url")?
        .as_str()?;

    let page = curl_text(song_url, 4)?;
    let mut extracted = String::new();
    let mut cursor = 0usize;
    let marker = "data-lyrics-container=\"true\"";
    while let Some(rel) = page[cursor..].find(marker) {
        let start = cursor + rel;
        let Some(gt) = page[start..].find('>') else {
            break;
        };
        let body_start = start + gt + 1;
        let Some(div_end) = page[body_start..].find("</div>") else {
            break;
        };
        let chunk = &page[body_start..body_start + div_end];
        let with_nl = chunk
            .replace("<br/>", "\n")
            .replace("<br />", "\n")
            .replace("<br>", "\n");
        extracted.push_str(&xml_unescape(&strip_xml_tags(&with_nl)));
        extracted.push('\n');
        cursor = body_start + div_end + 6;
    }

    let lines = plain_text_to_lines(&extracted);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        provider: "Genius (Plain)".into(),
        synced: false,
        syllable_synced: false,
        lines,
    })
}

fn plain_text_to_lines(plain: &str) -> Vec<LyricLine> {
    plain
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
        .enumerate()
        .map(|(i, l)| LyricLine {
            time_ms: i as i64 * 3200,
            end_ms: (i as i64 + 1) * 3200,
            text: l.to_string(),
            syllables: Vec::new(),
        })
        .collect()
}

// =============================================================================
// Parsers: LyricsPlus JSON, TTML, Kugou KRC, QQ Karaoke, Enhanced LRC, LRC
// =============================================================================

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

pub fn parse_kugou_krc(raw: &str) -> Vec<LyricLine> {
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
        let mut cursor = 0usize;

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

            let parts: Vec<&str> = rest[a_start + 1..a_end].split(',').collect();
            if parts.len() >= 2 {
                if let (Ok(off_ms), Ok(dur_ms)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
                    if !word.is_empty() {
                        syllables.push(LyricSyllable {
                            time_ms: line_ms + off_ms,
                            duration_ms: dur_ms,
                            text: word.to_string(),
                            is_background: false,
                        });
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
        let display = if text.is_empty() { "•••" } else { text };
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

// =============================================================================
// Zero-Dep Kugou KRC Decryptor (Base64 + XOR + Pure-Rust RFC 1950/1951 Inflate)
// =============================================================================

fn decrypt_kugou_krc_b64(b64: &str) -> Option<String> {
    let bytes = decode_base64(b64)?;
    if bytes.len() <= 4 {
        return None;
    }
    let mut zbytes = Vec::with_capacity(bytes.len() - 4);
    for (i, &b) in bytes[4..].iter().enumerate() {
        zbytes.push(b ^ KRC_XOR_KEY[i % KRC_XOR_KEY.len()]);
    }
    let inflated = inflate_zlib(&zbytes)?;
    let text = String::from_utf8(inflated).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 6 {
        return None;
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf & 0x0F) != 8 || (((cmf as u16) * 256 + (flg as u16)) % 31) != 0 {
        return None;
    }
    let offset = 2 + if (flg & 0x20) != 0 { 4 } else { 0 };
    if offset >= data.len() {
        return None;
    }

    struct BitReader<'a> {
        data: &'a [u8],
        bit_pos: usize,
    }
    impl<'a> BitReader<'a> {
        fn read_bits(&mut self, n: usize) -> Option<u32> {
            let mut val = 0u32;
            for i in 0..n {
                let byte_idx = self.bit_pos >> 3;
                if byte_idx >= self.data.len() {
                    return None;
                }
                let bit = ((self.data[byte_idx] >> (self.bit_pos & 7)) & 1) as u32;
                val |= bit << i;
                self.bit_pos += 1;
            }
            Some(val)
        }
        fn align_byte(&mut self) {
            let rem = self.bit_pos & 7;
            if rem != 0 {
                self.bit_pos += 8 - rem;
            }
        }
    }

    struct HuffTree {
        counts: [u16; 16],
        symbols: Vec<u16>,
    }
    impl HuffTree {
        fn build(lengths: &[u8]) -> Option<Self> {
            let mut counts = [0u16; 16];
            for &l in lengths {
                if (l as usize) >= 16 {
                    return None;
                }
                if l > 0 {
                    counts[l as usize] += 1;
                }
            }
            let mut offsets = [0usize; 16];
            let mut total = 0usize;
            for bits in 1..16 {
                offsets[bits] = total;
                total += counts[bits] as usize;
            }
            let mut symbols = vec![0u16; total];
            for (sym, &l) in lengths.iter().enumerate() {
                if l > 0 {
                    let pos = offsets[l as usize];
                    symbols[pos] = sym as u16;
                    offsets[l as usize] += 1;
                }
            }
            Some(Self { counts, symbols })
        }
        fn decode(&self, br: &mut BitReader<'_>) -> Option<u16> {
            let mut code: i32 = 0;
            let mut first: i32 = 0;
            let mut index: usize = 0;
            for len in 1..16 {
                code = (code << 1) | (br.read_bits(1)? as i32);
                let count = self.counts[len] as i32;
                if code - count < first {
                    return self.symbols.get(index + (code - first) as usize).copied();
                }
                index += count as usize;
                first = (first + count) << 1;
            }
            None
        }
    }

    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [usize; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [usize; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let mut br = BitReader {
        data: &data[offset..],
        bit_pos: 0,
    };
    let mut out = Vec::with_capacity(data.len() * 3);

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                let len = br.read_bits(16)? as usize;
                let nlen = br.read_bits(16)? as usize;
                if (len ^ 0xFFFF) != nlen {
                    return None;
                }
                for _ in 0..len {
                    out.push(br.read_bits(8)? as u8);
                }
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    let mut lit_lens = vec![0u8; 288];
                    for v in &mut lit_lens[0..144] { *v = 8; }
                    for v in &mut lit_lens[144..256] { *v = 9; }
                    for v in &mut lit_lens[256..280] { *v = 7; }
                    for v in &mut lit_lens[280..288] { *v = 8; }
                    let dist_lens = vec![5u8; 32];
                    (HuffTree::build(&lit_lens)?, HuffTree::build(&dist_lens)?)
                } else {
                    let hlit = br.read_bits(5)? as usize + 257;
                    let hdist = br.read_bits(5)? as usize + 1;
                    let hclen = br.read_bits(4)? as usize + 4;
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                    }
                    let cl_tree = HuffTree::build(&cl_lens)?;
                    let mut all_lens = Vec::with_capacity(hlit + hdist);
                    while all_lens.len() < hlit + hdist {
                        let sym = cl_tree.decode(&mut br)?;
                        match sym {
                            0..=15 => all_lens.push(sym as u8),
                            16 => {
                                let prev = *all_lens.last()?;
                                let rep = br.read_bits(2)? as usize + 3;
                                all_lens.extend(std::iter::repeat(prev).take(rep));
                            }
                            17 => {
                                let rep = br.read_bits(3)? as usize + 3;
                                all_lens.extend(std::iter::repeat(0u8).take(rep));
                            }
                            18 => {
                                let rep = br.read_bits(7)? as usize + 11;
                                all_lens.extend(std::iter::repeat(0u8).take(rep));
                            }
                            _ => return None,
                        }
                    }
                    (
                        HuffTree::build(&all_lens[..hlit])?,
                        HuffTree::build(&all_lens[hlit..hlit + hdist])?,
                    )
                };

                loop {
                    let sym = lit_tree.decode(&mut br)? as usize;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let l_idx = sym.checked_sub(257)?;
                        if l_idx >= LEN_BASE.len() {
                            return None;
                        }
                        let length = LEN_BASE[l_idx] + br.read_bits(LEN_EXTRA[l_idx])? as usize;
                        let d_sym = dist_tree.decode(&mut br)? as usize;
                        if d_sym >= DIST_BASE.len() {
                            return None;
                        }
                        let dist = DIST_BASE[d_sym] + br.read_bits(DIST_EXTRA[d_sym])? as usize;
                        if dist == 0 || dist > out.len() {
                            return None;
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return None,
        }
        if bfinal != 0 {
            break;
        }
    }

    Some(out)
}

// =============================================================================
// Fast HTTP Helper (tight --connect-timeout 2 so slow hosts never stall!)
// =============================================================================

fn curl_text(url: &str, timeout_secs: u32) -> Option<String> {
    curl_text_with_headers(url, timeout_secs, &[])
}

fn curl_text_with_headers(url: &str, timeout_secs: u32, headers: &[&str]) -> Option<String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--compressed",
        "--connect-timeout",
        "2",
        "--max-time",
        &timeout_secs.to_string(),
        "-A",
        "Mozilla/5.0 (X11; Linux x86_64) RustxiaIsland/0.7",
    ]);
    for h in headers {
        cmd.args(["-H", h]);
    }
    let out = cmd
        .arg(url)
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
