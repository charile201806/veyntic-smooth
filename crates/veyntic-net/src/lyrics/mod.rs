//! 播放音樂即時同步歌詞雙軌引擎（按需啟停，關閉時零執行緒、零開啟 Port）
//! 1. 本機迴路橋接伺服器（`127.0.0.1:47391`）：
//!    相容既有瀏覽器擴充（YouTube / YouTube Music / Spotify 網頁即時字幕與歌詞 JSON 推送）。
//! 2. 免外掛自動同步 LRC（LRCLIB 公開免費 API）：
//!    當 SMTC 正在播放且 4 秒內無瀏覽器推送時，每換歌查詢一次 `lrclib.net/api/get`，
//!    記憶體快取（含查無歌詞之負快取）並解析 `[mm:ss.xx]` 時間戳依播放秒數回傳當句歌詞。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

/// 相容既有瀏覽器擴充功能的本機橋接連接埠
pub const LYRICS_BRIDGE_PORT: u16 = 47391;
/// 瀏覽器推送的優先權視窗（4 秒內有推送即優先顯示瀏覽器字幕／歌詞）
const BRIDGE_PRIORITY_WINDOW: Duration = Duration::from_secs(4);

/// 供 `ui-shell` 顯示於底部媒體膠囊副標行與主面板媒體卡的歌詞快照
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LyricSnapshot {
    /// 來源（`"youtube"` / `"ytmusic"` / `"spotify"` / `"lrclib"`）
    pub source: String,
    /// 目前當句歌詞（主行）
    pub primary: String,
    /// 選用翻譯或副行歌詞
    pub secondary: String,
    /// 是否為精確時間軸同步歌詞
    pub is_synced: bool,
}

/// 單行已解析的 LRC 歌詞
#[derive(Debug, Clone, PartialEq)]
pub struct SyncedLyricLine {
    pub seconds: f64,
    pub order: usize,
    pub text: String,
}

struct BridgeCaption {
    snapshot: LyricSnapshot,
    active: bool,
    received_at: Instant,
}

enum LrcFetchResult {
    Found(Vec<SyncedLyricLine>),
    NotFound,
    TransientError,
}

#[derive(Clone)]
struct CacheEntry {
    lines: Option<Vec<SyncedLyricLine>>,
    retry_after: Option<Instant>,
}

struct SharedLyricsState {
    bridge: Option<BridgeCaption>,
    cache: HashMap<String, CacheEntry>,
    active_track_key: String,
    in_flight_key: Option<String>,
    current_pos_secs: f64,
    playing: bool,
    last_lrc: Option<LyricSnapshot>,
}

/// 雙軌即時同步歌詞控制器（Drop 或 `stop()` 時立即關閉監聽與執行緒）
pub struct LyricsController {
    running: Arc<AtomicBool>,
    state: Arc<Mutex<SharedLyricsState>>,
    bridge_thread: Option<JoinHandle<()>>,
}

impl Default for LyricsController {
    fn default() -> Self {
        Self::new()
    }
}

impl LyricsController {
    /// 建立未啟動的歌詞控制器（零執行緒、零開啟 Port）
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(SharedLyricsState {
                bridge: None,
                cache: HashMap::new(),
                active_track_key: String::new(),
                in_flight_key: None,
                current_pos_secs: 0.0,
                playing: false,
                last_lrc: None,
            })),
            bridge_thread: None,
        }
    }

    /// 啟動本機瀏覽器擴充橋接與自動 LRC 查詢
    pub fn start(&mut self) {
        if self.running.swap(true, Ordering::Relaxed) {
            return;
        }
        let r = Arc::clone(&self.running);
        let s = Arc::clone(&self.state);
        self.bridge_thread = thread::Builder::new()
            .name("veyntic-lyrics-bridge".to_string())
            .spawn(move || run_bridge_server(r, s))
            .ok();
    }

    /// 立即停止歌詞服務並釋放 `127.0.0.1:47391`
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.bridge_thread.take() {
            let _ = h.join();
        }
        if let Ok(mut g) = self.state.lock() {
            g.bridge = None;
            g.last_lrc = None;
            g.playing = false;
            // 停用時清空查詢中旗標，避免中途停用再重啟後該曲目永久跳過 LRCLIB
            g.in_flight_key = None;
        }
    }

    /// 是否正在運行
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// 由 `ui-shell` 餵入 SMTC 目前播放曲目資訊與即時秒數
    pub fn update_media(
        &mut self,
        title: &str,
        artist: &str,
        playing: bool,
        pos_secs: f64,
        dur_secs: f64,
    ) {
        if !self.is_running() {
            return;
        }
        let clean_title = title.trim();
        let clean_artist = artist.trim();
        let track_key = if clean_title.is_empty() {
            String::new()
        } else {
            format!(
                "{}|{}",
                clean_artist.to_ascii_lowercase(),
                clean_title.to_ascii_lowercase()
            )
        };

        let should_fetch = {
            let Ok(mut g) = self.state.lock() else {
                return;
            };
            g.playing = playing;
            g.current_pos_secs = pos_secs.max(0.0);

            if track_key.is_empty() || !playing {
                g.last_lrc = None;
                if !playing {
                    g.bridge = None;
                }
                return;
            }

            // 先偵測曲目切換：換歌時立即清除上一首殘留的瀏覽器橋接歌詞
            let track_changed = g.active_track_key != track_key;
            if track_changed {
                g.active_track_key = track_key.clone();
                g.last_lrc = None;
                g.bridge = None;
            }

            // 瀏覽器擴充在 4 秒內有主動推送時優先使用，免重複打 LRCLIB API
            let bridge_fresh = g
                .bridge
                .as_ref()
                .map(|b| b.active && b.received_at.elapsed() < BRIDGE_PRIORITY_WINDOW)
                .unwrap_or(false);
            if bridge_fresh {
                return;
            }

            let cached_opt = g.cache.get(&track_key).cloned();
            if let Some(entry) = cached_opt {
                if let Some(retry_at) = entry.retry_after {
                    if Instant::now() >= retry_at {
                        g.cache.remove(&track_key);
                        if g.in_flight_key.as_deref() == Some(track_key.as_str()) {
                            false
                        } else {
                            g.in_flight_key = Some(track_key.clone());
                            true
                        }
                    } else {
                        false
                    }
                } else {
                    g.last_lrc = entry
                        .lines
                        .as_deref()
                        .and_then(|lines| find_active_lyric_line(lines, g.current_pos_secs))
                        .map(|line| LyricSnapshot {
                            source: "lrclib".to_string(),
                            primary: line.text.clone(),
                            secondary: String::new(),
                            is_synced: true,
                        });
                    false
                }
            } else if g.in_flight_key.as_deref() == Some(track_key.as_str()) {
                false
            } else {
                g.in_flight_key = Some(track_key.clone());
                true
            }
        };

        if should_fetch {
            let s_clone = Arc::clone(&self.state);
            let r_clone = Arc::clone(&self.running);
            let t_owned = clean_title.to_string();
            let a_owned = clean_artist.to_string();
            let key_owned = track_key.clone();
            let spawned = thread::Builder::new()
                .name("veyntic-lrclib-fetch".to_string())
                .spawn(move || {
                    let fetched = fetch_lrclib_synced(&t_owned, &a_owned, dur_secs);
                    if !r_clone.load(Ordering::Relaxed) {
                        if let Ok(mut g) = s_clone.lock() {
                            if g.in_flight_key.as_deref() == Some(key_owned.as_str()) {
                                g.in_flight_key = None;
                            }
                        }
                        return;
                    }
                    if let Ok(mut g) = s_clone.lock() {
                        if g.in_flight_key.as_deref() == Some(key_owned.as_str()) {
                            g.in_flight_key = None;
                        }
                        if g.cache.len() > 128 {
                            g.cache.clear();
                        }
                        let active_now = g.active_track_key == key_owned;
                        let pos = g.current_pos_secs;
                        let entry = match fetched {
                            LrcFetchResult::Found(lines) => {
                                if active_now {
                                    g.last_lrc = find_active_lyric_line(&lines, pos).map(|line| LyricSnapshot {
                                        source: "lrclib".to_string(),
                                        primary: line.text.clone(),
                                        secondary: String::new(),
                                        is_synced: true,
                                    });
                                }
                                CacheEntry {
                                    lines: Some(lines),
                                    retry_after: None,
                                }
                            }
                            LrcFetchResult::NotFound => CacheEntry {
                                lines: None,
                                retry_after: None,
                            },
                            LrcFetchResult::TransientError => CacheEntry {
                                lines: None,
                                retry_after: Some(Instant::now() + Duration::from_secs(30)),
                            },
                        };
                        g.cache.insert(key_owned, entry);
                    }
                });
            if spawned.is_err() {
                if let Ok(mut g) = self.state.lock() {
                    if g.in_flight_key.as_deref() == Some(track_key.as_str()) {
                        g.in_flight_key = None;
                    }
                }
            }
        }
    }

    /// 取得目前應該顯示的即時歌詞（優先瀏覽器擴充推送，其次自動 LRCLIB 同步歌詞）
    pub fn current_lyric(&self) -> Option<LyricSnapshot> {
        let g = self.state.lock().ok()?;
        if !g.playing && !g.active_track_key.is_empty() {
            return None;
        }
        if let Some(ref b) = g.bridge {
            if b.active
                && b.received_at.elapsed() < BRIDGE_PRIORITY_WINDOW
                && !b.snapshot.primary.trim().is_empty()
            {
                return Some(b.snapshot.clone());
            }
        }
        if !g.playing {
            return None;
        }
        g.last_lrc.clone()
    }
}

impl Drop for LyricsController {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 解析標準 LRC 時間軸歌詞（支援 `[mm:ss.xx]`、`[mm:ss.xxx]` 與同行多時間戳）
pub fn parse_lrc(lrc: &str) -> Vec<SyncedLyricLine> {
    let mut lines = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut stamps = Vec::new();

        while rest.starts_with('[') {
            let Some(close_idx) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close_idx];
            if let Some(sec) = parse_lrc_timestamp(tag) {
                stamps.push(sec);
                rest = rest[close_idx + 1..].trim_start();
            } else {
                // 非時間戳標籤（如 [ar:...], [ti:...]）
                break;
            }
        }

        let text = rest.trim();
        if text.is_empty() || stamps.is_empty() {
            continue;
        }
        for sec in stamps {
            lines.push(SyncedLyricLine {
                seconds: sec,
                order: lines.len(),
                text: text.to_string(),
            });
        }
    }

    lines.sort_by(|a, b| {
        a.seconds
            .partial_cmp(&b.seconds)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.order.cmp(&b.order))
    });
    lines
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (min_s, sec_part) = tag.split_once(':')?;
    let min: u32 = min_s.trim().parse().ok()?;
    let (sec_s, frac_s) = if let Some((s, f)) = sec_part.split_once('.') {
        (s, Some(f))
    } else {
        (sec_part, None)
    };
    let sec: u32 = sec_s.trim().parse().ok()?;
    let frac = match frac_s {
        Some(f) if !f.is_empty() => {
            // 嚴格驗證小數段全為 ASCII 數字，拒絕負號、NaN、inf 等異常格式
            if !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // 超長小數截取前 6 位再依實際位數換算，避免小數進位或算錯秒數
            let clipped = &f[..f.len().min(6)];
            let val: u32 = clipped.parse().ok()?;
            val as f64 / 10f64.powi(clipped.len() as i32)
        }
        _ => 0.0,
    };
    Some(min as f64 * 60.0 + sec as f64 + frac)
}

/// 依播放秒數找出目前對應的當句歌詞
pub fn find_active_lyric_line<'a>(
    lines: &'a [SyncedLyricLine],
    position_secs: f64,
) -> Option<&'a SyncedLyricLine> {
    let mut active: Option<&SyncedLyricLine> = None;
    for line in lines {
        if line.seconds <= position_secs + 0.15 {
            active = Some(line);
        } else {
            break;
        }
    }
    active
}

/// 解析瀏覽器擴充功能（`LiveCaptionSync.cs` 相容）推送的 JSON 內容
pub fn parse_bridge_payload(json_text: &str) -> Option<(LyricSnapshot, bool)> {
    let v: Value = serde_json::from_str(json_text).ok()?;
    let map = v.as_object()?;
    let source = map
        .get("source")
        .and_then(|s| s.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("youtube")
        .to_string();
    let primary = trim_limit(map.get("primary").and_then(|s| s.as_str()).unwrap_or(""), 260);
    let secondary = trim_limit(
        map.get("secondary").and_then(|s| s.as_str()).unwrap_or(""),
        260,
    );
    let active = map.get("active").and_then(|b| b.as_bool()).unwrap_or(true);
    Some((
        LyricSnapshot {
            source,
            primary,
            secondary,
            is_synced: true,
        },
        active,
    ))
}

fn trim_limit(raw: &str, max_chars: usize) -> String {
    let t = raw.trim();
    if t.chars().count() <= max_chars {
        t.to_string()
    } else {
        t.chars().take(max_chars).collect()
    }
}

fn is_allowed_host(host: &str) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    matches!(
        trimmed.as_str(),
        "127.0.0.1:47391" | "localhost:47391" | "[::1]:47391" | "127.0.0.1" | "localhost"
    )
}

fn is_allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.starts_with("chrome-extension://")
        || trimmed.starts_with("moz-extension://")
        || trimmed.starts_with("safari-web-extension://")
        || trimmed.starts_with("extension://")
}

fn run_bridge_server(running: Arc<AtomicBool>, state: Arc<Mutex<SharedLyricsState>>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", LYRICS_BRIDGE_PORT)) else {
        return;
    };
    let _ = listener.set_nonblocking(true);

    // 修正單一執行緒慢速連線卡死 stop()：改限制最多 8 條短命工作執行緒，並設總截止時間 2s
    const MAX_BRIDGE_CONNS: usize = 8;
    let active_conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    while running.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                if active_conns.load(Ordering::Relaxed) >= MAX_BRIDGE_CONNS {
                    drop(stream);
                    continue;
                }
                active_conns.fetch_add(1, Ordering::Relaxed);
                let active_guard = Arc::clone(&active_conns);
                let r_conn = Arc::clone(&running);
                let s_conn = Arc::clone(&state);
                let spawned = thread::Builder::new()
                    .name("veyntic-lyrics-conn".to_string())
                    .spawn(move || {
                        struct ConnGuard(Arc<std::sync::atomic::AtomicUsize>);
                        impl Drop for ConnGuard {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::Relaxed);
                            }
                        }
                        let _guard = ConnGuard(active_guard);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        handle_bridge_client(&mut stream, &s_conn, &r_conn);
                    });
                if spawned.is_err() {
                    active_conns.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(60));
            }
            Err(_) => break,
        }
    }
}

fn handle_bridge_client(
    stream: &mut TcpStream,
    state: &Arc<Mutex<SharedLyricsState>>,
    running: &AtomicBool,
) {
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    const MAX_BODY_BYTES: usize = 64 * 1024;
    let deadline = Instant::now() + Duration::from_secs(2);

    // 迴圈讀取直到完整取得 HTTP 標頭（\r\n\r\n），受總截止時間與 running 保護
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    while buf.len() < MAX_HEADER_BYTES && running.load(Ordering::Relaxed) && Instant::now() < deadline {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos);
                    break;
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                continue;
            }
            Err(_) => return,
        }
    }
    let Some(end_idx) = header_end else {
        return;
    };

    let headers_str = String::from_utf8_lossy(&buf[..end_idx]).to_string();
    let mut host = "";
    let mut origin = "";
    let mut content_len: usize = 0;
    let mut is_chunked = false;
    for line in headers_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("host") {
                host = val;
            } else if key.eq_ignore_ascii_case("origin") {
                origin = val;
            } else if key.eq_ignore_ascii_case("content-length") {
                if let Ok(len) = val.parse::<usize>() {
                    content_len = len;
                }
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    if !is_allowed_host(host) || !is_allowed_origin(origin) {
        let _ = write_bridge_response(stream, "403 Forbidden", "");
        return;
    }

    if headers_str.starts_with("OPTIONS ") {
        let _ = write_bridge_response(stream, "204 No Content", origin);
        return;
    }

    if headers_str.starts_with("POST ") {
        if content_len > MAX_BODY_BYTES {
            let _ = write_bridge_response(stream, "413 Payload Too Large", origin);
            return;
        }
        let leftover = &buf[end_idx + 4..];
        let body: Vec<u8> = if is_chunked {
            struct CapVec(Vec<u8>, usize);
            impl Write for CapVec {
                fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                    if self.0.len().saturating_add(data.len()) > self.1 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "body too large",
                        ));
                    }
                    self.0.extend_from_slice(data);
                    Ok(data.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            let mut dst = CapVec(Vec::new(), MAX_BODY_BYTES);
            if crate::transfer::localsend::decode_chunked_to_writer(stream, leftover, &mut dst).is_err() {
                let _ = write_bridge_response(stream, "400 Bad Request", origin);
                return;
            }
            dst.0
        } else {
            let mut body = Vec::with_capacity(content_len.max(leftover.len()));
            if content_len > 0 {
                let take = leftover.len().min(content_len);
                body.extend_from_slice(&leftover[..take]);
                while body.len() < content_len && running.load(Ordering::Relaxed) && Instant::now() < deadline {
                    let want = (content_len - body.len()).min(tmp.len());
                    match stream.read(&mut tmp[..want]) {
                        Ok(0) => break,
                        Ok(n) => body.extend_from_slice(&tmp[..n]),
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            } else {
                body.extend_from_slice(&leftover[..leftover.len().min(MAX_BODY_BYTES)]);
                if body.is_empty() && Instant::now() < deadline {
                    if let Ok(n) = stream.read(&mut tmp) {
                        body.extend_from_slice(&tmp[..n.min(MAX_BODY_BYTES)]);
                    }
                }
            }
            body
        };

        let body_str = String::from_utf8_lossy(&body);
        if let Some((snapshot, active)) = parse_bridge_payload(body_str.trim()) {
            if let Ok(mut g) = state.lock() {
                g.bridge = Some(BridgeCaption {
                    snapshot,
                    active,
                    received_at: Instant::now(),
                });
            }
        }
    }
    let _ = write_bridge_response(stream, "204 No Content", origin);
}

fn write_bridge_response(
    stream: &mut TcpStream,
    status: &str,
    origin: &str,
) -> std::io::Result<()> {
    let mut resp = format!("HTTP/1.1 {}\r\n", status);
    if !origin.is_empty() && is_allowed_origin(origin) {
        resp.push_str(&format!(
            "Access-Control-Allow-Origin: {}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\n",
            origin
        ));
    }
    resp.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(resp.as_bytes())
}

/// 透過 WinHTTP 查詢公開免費 LRCLIB API 取得同步歌詞（無金鑰需求，區分查無歌詞與暫時性網路錯誤）
fn lrclib_http_get(path: &str) -> Result<(u32, String), ()> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };
    let ua = to_wide("VeynticDesktop/3.8.1 (Windows Smooth Shell)");
    let host = to_wide("lrclib.net");
    let method = to_wide("GET");
    let w_path = to_wide(path);

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(());
        }
        let _ = WinHttpSetTimeouts(session, 4000, 4000, 5000, 6000);

        let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), 443, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err(());
        }

        let req = WinHttpOpenRequest(
            connect,
            PCWSTR(method.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(());
        }

        let ok = WinHttpSendRequest(req, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();
        if !ok {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(());
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut _),
            &mut status_len,
            std::ptr::null_mut(),
        );

        let mut body = Vec::new();
        if status == 200 {
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let mut chunk = vec![0u8; avail.min(32768) as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(req, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut read)
                    .is_err()
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > 256 * 1024 {
                    break;
                }
            }
        }
        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        Ok((status, String::from_utf8_lossy(&body).to_string()))
    }
}

fn fetch_lrclib_synced(title: &str, artist: &str, dur_secs: f64) -> LrcFetchResult {
    // 若缺少歌手名直接走 /api/search，避免 /api/get 必回 400
    if !artist.trim().is_empty() {
        let mut path = format!("/api/get?track_name={}&artist_name={}", url_encode(title), url_encode(artist));
        if (10.0..=3600.0).contains(&dur_secs) {
            path.push_str(&format!("&duration={}", dur_secs.round() as u32));
        }
        match lrclib_http_get(&path) {
            Ok((200, json_text)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&json_text) {
                    if let Some(synced) = v.get("syncedLyrics").and_then(|s| s.as_str()) {
                        let parsed = parse_lrc(synced);
                        if !parsed.is_empty() {
                            return LrcFetchResult::Found(parsed);
                        }
                    }
                }
                return LrcFetchResult::NotFound;
            }
            Ok((404, _)) => {}
            Ok((429, _)) | Ok((500.., _)) | Err(()) => return LrcFetchResult::TransientError,
            Ok(_) => {}
        }
    }

    let search_path = format!("/api/search?track_name={}", url_encode(title));
    match lrclib_http_get(&search_path) {
        Ok((200, json_text)) => {
            if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&json_text) {
                let mut best: Option<(f64, Vec<SyncedLyricLine>)> = None;
                for item in items {
                    let Some(synced) = item.get("syncedLyrics").and_then(|s| s.as_str()) else {
                        continue;
                    };
                    let parsed = parse_lrc(synced);
                    if parsed.is_empty() {
                        continue;
                    }
                    let d = item.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let diff = if dur_secs > 10.0 { (d - dur_secs).abs() } else { 0.0 };
                    if best.as_ref().is_none_or(|(b, _)| diff < *b) {
                        best = Some((diff, parsed));
                    }
                }
                if let Some((_, lines)) = best {
                    return LrcFetchResult::Found(lines);
                }
            }
            LrcFetchResult::NotFound
        }
        Ok((404, _)) => LrcFetchResult::NotFound,
        Ok(_) | Err(()) => LrcFetchResult::TransientError,
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_and_tracks_playback_position() {
        let sample = "\
[ti:Test Song]
[00:10.50]First line
[00:15.2]Second line
[00:22.125][00:45.00]Chorus line
";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 4);
        assert_eq!(find_active_lyric_line(&lines, 5.0), None);
        assert_eq!(
            find_active_lyric_line(&lines, 11.0).map(|l| l.text.as_str()),
            Some("First line")
        );
        assert_eq!(
            find_active_lyric_line(&lines, 23.0).map(|l| l.text.as_str()),
            Some("Chorus line")
        );
        assert_eq!(
            find_active_lyric_line(&lines, 46.0).map(|l| l.text.as_str()),
            Some("Chorus line")
        );
    }

    #[test]
    fn parses_bridge_payload_and_checks_origin() {
        let (snap, active) =
            parse_bridge_payload(r#"{"source":"spotify","primary":"Hello","secondary":"你好","active":true}"#)
                .unwrap();
        assert_eq!(snap.source, "spotify");
        assert_eq!(snap.primary, "Hello");
        assert_eq!(snap.secondary, "你好");
        assert!(active);

        assert!(is_allowed_origin("chrome-extension://abcdef"));
        assert!(!is_allowed_origin("https://evil.example"));
        assert!(is_allowed_host("127.0.0.1:47391"));
        assert!(!is_allowed_host("evil.example:47391"));
    }
}
