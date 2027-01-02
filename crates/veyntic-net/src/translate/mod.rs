//! Gemini Live Translate 即時雙語字幕模組
//! 整合：
//! - WASAPI Loopback 系統音訊擷取（16kHz Mono 16-bit PCM，每 80ms 打包）
//! - WinHTTP 原生雙向 WebSocket（4 握手變體自動適配與快取、`sessionResumption`、`goAway` 重連）
//! - 獨立原生 Win32 分層無焦點置頂雙語懸浮字幕視窗（滑鼠穿透、調整位置、6 秒自動淡出）

pub mod audio;
pub mod overlay;
pub mod protocol;
pub mod ws_client;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use overlay::SubtitleOverlay;
pub use protocol::{
    build_setup_json, parse_server_message, sanitize_error_message, ParsedServerMessage,
    DEFAULT_MODEL_ID,
};
use ws_client::{
    reset_cached_variant, run_translate_session_loop_with_cancel, SecretKey, TranslateCallbacks,
    WsCancelHandle,
};

/// 預設支援的譯文目標語言清單（`(語言代碼, 繁中顯示名稱)`）
pub const SUPPORTED_LANGUAGES: &[(&str, &str)] = &[
    ("zh-TW", "繁體中文"),
    ("en-US", "英文"),
    ("ja-JP", "日文"),
    ("ko-KR", "韓文"),
];

/// 即時字幕啟動組態
#[derive(Debug, Clone)]
pub struct TranslateConfig {
    /// Gemini 模型 ID（預設 `models/gemini-4-live-translate`）
    pub model_id: String,
    /// 目標譯文語言代碼（預設 `zh-TW`）
    pub target_language_code: String,
    /// 是否自動開啟原生雙語懸浮字幕視窗（預設 `true`）
    pub show_overlay: bool,
    /// 上次保存的懸浮字幕視窗座標 `(x, y)`
    pub overlay_position: Option<(i32, i32)>,
    /// 懸浮字幕譯文字級（範圍 16..=36，預設 22）
    pub font_size: u16,
    /// 懸浮字幕底色透明度（範圍 80..=245，預設 205）
    pub bg_opacity: u8,
    /// 懸浮字幕是否同時顯示原文（預設 `true`）
    pub show_original: bool,
    /// 是否雙軌混入麥克風收音（預設 `false`）
    pub mic_mix_enabled: bool,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            model_id: DEFAULT_MODEL_ID.to_string(),
            target_language_code: "zh-TW".to_string(),
            show_overlay: true,
            overlay_position: None,
            font_size: 22,
            bg_opacity: 205,
            show_original: true,
            mic_mix_enabled: false,
        }
    }
}

/// #29 單筆字幕逐字稿紀錄（供匯出 `.md` / `.srt`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptEntry {
    pub elapsed_ms: u64,
    pub original: String,
    pub translated: String,
}

fn fmt_srt_time(ms: u64) -> String {
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1000;
    let rem = ms % 1000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

/// 將字幕紀錄格式化為 Markdown 雙語會議逐字稿。
pub fn format_transcript_md(entries: &[TranscriptEntry]) -> String {
    let mut out = String::from("# Veyntic 會議雙語逐字稿\n\n");
    for e in entries {
        let secs = e.elapsed_ms / 1000;
        let mm = secs / 60;
        let ss = secs % 60;
        if !e.original.trim().is_empty() {
            out.push_str(&format!("**[{mm:02}:{ss:02}]** {}\n> {}\n\n", e.original.trim(), e.translated.trim()));
        } else {
            out.push_str(&format!("**[{mm:02}:{ss:02}]** {}\n\n", e.translated.trim()));
        }
    }
    out
}

/// 將字幕紀錄格式化為標準 SRT 字幕檔。
pub fn format_transcript_srt(entries: &[TranscriptEntry]) -> String {
    let mut out = String::new();
    for (i, e) in entries.iter().enumerate() {
        let start = e.elapsed_ms;
        let end = entries
            .get(i + 1)
            .map(|n| n.elapsed_ms.max(start + 1200).min(start + 8000))
            .unwrap_or(start + 3500);
        out.push_str(&format!("{}\n{} --> {}\n", i + 1, fmt_srt_time(start), fmt_srt_time(end)));
        if !e.original.trim().is_empty() {
            out.push_str(e.original.trim());
            out.push('\n');
        }
        out.push_str(e.translated.trim());
        out.push_str("\n\n");
    }
    out
}

/// 供 `ui-shell` 主面板讀取的即時字幕狀態快照
#[derive(Debug, Clone, Default)]
pub struct SubtitleSnapshot {
    pub active: bool,
    pub edit_position_mode: bool,
    pub target_language_code: String,
    pub source_text: String,
    pub translated_text: String,
    pub status_message: String,
    pub last_error: Option<String>,
    pub overlay_position: Option<(i32, i32)>,
}

struct SharedState {
    running: bool,
    started_at: std::time::Instant,
    transcript: Vec<TranscriptEntry>,
    snapshot: SubtitleSnapshot,
    overlay: Option<Arc<SubtitleOverlay>>,
}

struct ControllerCallbacks {
    state: Arc<Mutex<SharedState>>,
    stop_flag: Arc<AtomicBool>,
}

impl TranslateCallbacks for ControllerCallbacks {
    fn on_subtitle(&self, source: &str, translated: &str, is_final: bool) {
        let overlay = if let Ok(mut g) = self.state.lock() {
            g.snapshot.source_text = source.to_string();
            g.snapshot.translated_text = translated.to_string();
            g.snapshot.last_error = None;
            if is_final && (!source.trim().is_empty() || !translated.trim().is_empty()) {
                let elapsed_ms = g.started_at.elapsed().as_millis() as u64;
                if g.transcript.len() >= 2000 {
                    g.transcript.remove(0);
                }
                g.transcript.push(TranscriptEntry {
                    elapsed_ms,
                    original: source.trim().to_string(),
                    translated: translated.trim().to_string(),
                });
            }
            g.overlay.clone()
        } else {
            None
        };
        if let Some(overlay) = overlay {
            overlay.update_text(source, translated);
        }
    }

    fn on_status(&self, status: &str) {
        let overlay = if let Ok(mut g) = self.state.lock() {
            g.snapshot.status_message = status.to_string();
            g.overlay.clone()
        } else {
            None
        };
        if let Some(overlay) = overlay {
            overlay.update_status(status);
        }
    }

    fn on_error(&self, error: &str) {
        let safe = sanitize_error_message(error);
        let overlay = if let Ok(mut g) = self.state.lock() {
            g.snapshot.status_message = safe.clone();
            g.snapshot.last_error = Some(safe.clone());
            g.overlay.clone()
        } else {
            None
        };
        if let Some(overlay) = overlay {
            overlay.update_error(&safe);
        }
    }

    fn on_session_ended(&self) {
        // 同步停止音訊執行緒並更新背景狀態，避免 UI 按鈕卡在「關閉字幕」
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.state.lock() {
            g.running = false;
            g.snapshot.active = false;
        }
    }
}

/// Gemini Live Translate 控制器（按需啟停，關閉時零背景執行緒與零音訊串流）
pub struct LiveTranslateController {
    pub running: bool,
    pub target_language: String,
    model_id: String,
    state: Arc<Mutex<SharedState>>,
    stop_flag: Option<Arc<AtomicBool>>,
    ws_cancel: Option<Arc<WsCancelHandle>>,
    audio_thread: Option<JoinHandle<()>>,
    ws_thread: Option<JoinHandle<()>>,
    last_api_key: Option<SecretKey>,
    last_config: Option<TranslateConfig>,
    last_on_position_saved: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
}

impl Default for LiveTranslateController {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveTranslateController {
    /// 建立未啟動的控制器（零執行緒、零資源佔用）
    pub fn new() -> Self {
        Self {
            running: false,
            target_language: "zh-TW".to_string(),
            model_id: DEFAULT_MODEL_ID.to_string(),
            state: Arc::new(Mutex::new(SharedState {
                running: false,
                started_at: std::time::Instant::now(),
                transcript: Vec::new(),
                snapshot: SubtitleSnapshot {
                    target_language_code: "zh-TW".to_string(),
                    ..Default::default()
                },
                overlay: None,
            })),
            stop_flag: None,
            ws_cancel: None,
            audio_thread: None,
            ws_thread: None,
            last_api_key: None,
            last_config: None,
            last_on_position_saved: None,
        }
    }

    /// 反映即時字幕實際背景執行狀態（含背景會話因致命錯誤結束時的同步更新）
    pub fn is_active(&self) -> bool {
        self.running && self.state.lock().map(|g| g.running).unwrap_or(false)
    }

    /// 更新目標譯文語言；若即時字幕正在執行中，會安全重啟背景會話立即套用新語言
    pub fn set_target_lang(&mut self, target_language_code: &str) -> Result<(), String> {
        let new_lang = target_language_code.trim();
        if new_lang.is_empty() {
            return Err("目標語言代碼不可為空。".to_string());
        }
        let changed = self.target_language != new_lang;
        self.target_language = new_lang.to_string();
        if let Ok(mut g) = self.state.lock() {
            g.snapshot.target_language_code = new_lang.to_string();
        }
        if !changed || !self.is_active() {
            return Ok(());
        }
        let Some(ref secret) = self.last_api_key else {
            return Ok(());
        };
        let key_copy = SecretKey::new(secret.as_str());
        let mut cfg = self.last_config.clone().unwrap_or_else(|| TranslateConfig {
            model_id: self.model_id.clone(),
            target_language_code: new_lang.to_string(),
            show_overlay: true,
            overlay_position: None,
            ..Default::default()
        });
        cfg.target_language_code = new_lang.to_string();
        if let Some(pos) = self.snapshot().overlay_position {
            cfg.overlay_position = Some(pos);
        }
        let on_pos = self.last_on_position_saved.clone();
        self.start(key_copy.as_str(), cfg, on_pos)
    }

    /// 啟動即時字幕（API Key 僅傳入記憶體，絕不寫入日誌或磁碟）
    pub fn start(
        &mut self,
        api_key: &str,
        config: TranslateConfig,
        on_position_saved: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    ) -> Result<(), String> {
        if api_key.trim().is_empty() {
            return Err("尚未設定 Gemini API 金鑰，請先於設定面板輸入。".to_string());
        }
        if self.running || self.audio_thread.is_some() || self.ws_thread.is_some() {
            self.stop();
        }

        if config.model_id != self.model_id {
            reset_cached_variant();
            self.model_id = config.model_id.clone();
        }
        self.target_language = config.target_language_code.clone();

        let saved_cb_clone = on_position_saved.clone();
        let overlay = if config.show_overlay {
            let state_pos = Arc::clone(&self.state);
            let cb: Arc<dyn Fn(i32, i32) + Send + Sync> = Arc::new(move |x, y| {
                if let Ok(mut g) = state_pos.lock() {
                    g.snapshot.overlay_position = Some((x, y));
                }
                if let Some(ref ext_cb) = on_position_saved {
                    ext_cb(x, y);
                }
            });
            let ov = Arc::new(SubtitleOverlay::start(
                config.overlay_position,
                Some(cb),
            ));
            ov.update_style(config.font_size, config.bg_opacity, config.show_original);
            Some(ov)
        } else {
            None
        };

        // 先在鎖外讀取初始視窗座標，避免持有 self.state 鎖時存取 overlay 鎖
        let initial_overlay_pos = overlay.as_ref().map(|o| o.position());

        if let Ok(mut g) = self.state.lock() {
            g.running = true;
            g.started_at = std::time::Instant::now();
            g.transcript.clear();
            g.snapshot = SubtitleSnapshot {
                active: true,
                edit_position_mode: false,
                target_language_code: config.target_language_code.clone(),
                source_text: String::new(),
                translated_text: String::new(),
                status_message: "正在初始化系統音訊擷取…".to_string(),
                last_error: None,
                overlay_position: initial_overlay_pos,
            };
            g.overlay = overlay;
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let ws_cancel = Arc::new(WsCancelHandle::new());
        let (audio_tx, audio_rx) = sync_channel(48);

        let audio_stop = Arc::clone(&stop_flag);
        let audio_cancel = Arc::clone(&ws_cancel);
        let audio_state = Arc::clone(&self.state);
        let mic_mix = config.mic_mix_enabled;
        let audio_handle = match thread::Builder::new()
            .name("veyntic-wasapi-loopback".to_string())
            .spawn(move || {
                let tx_holder = audio_tx;
                if let Err(err) = audio::run_wasapi_loopback_with_mic(Arc::clone(&audio_stop), tx_holder.clone(), mic_mix) {
                    let safe = sanitize_error_message(&err);
                    // 先寫入錯誤狀態與停止旗標，最後才釋放 tx_holder，避免 ws_thread 搶先收到 Disconnected 覆蓋錯誤
                    audio_stop.store(true, Ordering::SeqCst);
                    let overlay = if let Ok(mut g) = audio_state.lock() {
                        g.running = false;
                        g.snapshot.active = false;
                        g.snapshot.status_message = safe.clone();
                        g.snapshot.last_error = Some(safe.clone());
                        g.overlay.clone()
                    } else {
                        None
                    };
                    if let Some(overlay) = overlay {
                        overlay.update_error(&safe);
                    }
                    audio_cancel.cancel();
                }
                drop(tx_holder);
            }) {
            Ok(h) => h,
            Err(e) => {
                let overlay = self.state.lock().ok().and_then(|mut g| {
                    g.running = false;
                    g.snapshot.active = false;
                    g.overlay.take()
                });
                if let Some(overlay) = overlay {
                    overlay.close();
                }
                return Err(format!("無法建立音訊擷取執行緒：{}", e));
            }
        };

        let ws_stop = Arc::clone(&stop_flag);
        let ws_cancel_clone = Arc::clone(&ws_cancel);
        let secret = SecretKey::new(api_key);
        let model = self.model_id.clone();
        let lang = config.target_language_code.clone();
        let callbacks: Arc<dyn TranslateCallbacks> = Arc::new(ControllerCallbacks {
            state: Arc::clone(&self.state),
            stop_flag: Arc::clone(&stop_flag),
        });

        let ws_handle = match thread::Builder::new()
            .name("veyntic-gemini-ws".to_string())
            .spawn(move || {
                run_translate_session_loop_with_cancel(
                    secret,
                    model,
                    lang,
                    ws_stop,
                    audio_rx,
                    callbacks,
                    Some(ws_cancel_clone),
                );
            }) {
            Ok(h) => h,
            Err(e) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = audio_handle.join();
                let overlay = self.state.lock().ok().and_then(|mut g| {
                    g.running = false;
                    g.snapshot.active = false;
                    g.overlay.take()
                });
                if let Some(overlay) = overlay {
                    overlay.close();
                }
                return Err(format!("無法建立 Gemini Live 串流執行緒：{}", e));
            }
        };

        self.stop_flag = Some(stop_flag);
        self.ws_cancel = Some(ws_cancel);
        self.audio_thread = Some(audio_handle);
        self.ws_thread = Some(ws_handle);
        self.last_api_key = Some(SecretKey::new(api_key));
        self.last_config = Some(config);
        self.last_on_position_saved = saved_cb_clone;
        self.running = true;
        Ok(())
    }

    /// 即時更新懸浮字幕條字級、底色透明度與是否顯示原文（鎖外呼叫防 AB-BA 死鎖）
    pub fn update_overlay_style(&self, font_size: u16, bg_opacity: u8, show_original: bool) {
        let overlay = self.state.lock().ok().and_then(|g| g.overlay.clone());
        if let Some(ov) = overlay {
            ov.update_style(font_size, bg_opacity, show_original);
        }
    }

    /// 切換懸浮字幕條「調整位置」模式（拖曳定位／恢復滑鼠穿透）
    pub fn set_edit_position_mode(&self, enabled: bool) {
        let overlay = if let Ok(mut g) = self.state.lock() {
            g.snapshot.edit_position_mode = enabled;
            g.overlay.clone()
        } else {
            None
        };
        if let Some(overlay) = overlay {
            overlay.set_edit_mode(enabled);
        }
    }

    /// 重置懸浮字幕條至主螢幕底部中央
    pub fn reset_overlay_position(&self) {
        let overlay = self.state.lock().ok().and_then(|g| g.overlay.clone());
        if let Some(overlay) = overlay {
            overlay.reset_position();
        }
    }

    /// 取得目前即時字幕狀態快照
    pub fn snapshot(&self) -> SubtitleSnapshot {
        self.state
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default()
    }

    /// #29 匯出本次會議字幕逐字稿為 `.md` 或 `.srt` 檔案。
    pub fn export_transcript(&self, dir: &std::path::Path, as_srt: bool) -> Result<std::path::PathBuf, String> {
        let entries = self
            .state
            .lock()
            .map(|g| g.transcript.clone())
            .unwrap_or_default();
        if entries.is_empty() {
            return Err("目前尚無可匯出的字幕紀錄".into());
        }
        let _ = std::fs::create_dir_all(dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (ext, body) = if as_srt {
            ("srt", format_transcript_srt(&entries))
        } else {
            ("md", format_transcript_md(&entries))
        };
        let path = dir.join(format!("Veyntic-Transcript-{ts}.{ext}"));
        std::fs::write(&path, body).map_err(|e| format!("寫入逐字稿失敗：{e}"))?;
        Ok(path)
    }

    /// 取得目前字幕紀錄句數
    pub fn transcript_count(&self) -> usize {
        self.state.lock().map(|g| g.transcript.len()).unwrap_or(0)
    }

    /// 立即停止即時字幕，關閉 WebSocket、WASAPI Loopback 與懸浮字幕視窗
    pub fn stop(&mut self) {
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(cancel) = self.ws_cancel.take() {
            cancel.cancel();
        }
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.ws_thread.take() {
            // 若背景正卡在 DNS/TLS connect()，最多等 400ms 即交給背景執行緒收尾 join，絕不凍結 UI 主執行緒
            let done = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            let done_bg = Arc::clone(&done);
            let _ = thread::Builder::new()
                .name("veyntic-ws-reaper".to_string())
                .spawn(move || {
                    let _ = h.join();
                    let (lock, cvar) = &*done_bg;
                    if let Ok(mut g) = lock.lock() {
                        *g = true;
                        cvar.notify_all();
                    }
                });
            let (lock, cvar) = &*done;
            if let Ok(g) = lock.lock() {
                let _ = cvar.wait_timeout_while(g, std::time::Duration::from_millis(400), |f| !*f);
            };
        }
        let overlay = if let Ok(mut g) = self.state.lock() {
            g.running = false;
            g.snapshot.active = false;
            g.snapshot.edit_position_mode = false;
            g.snapshot.status_message.clear();
            g.overlay.take()
        } else {
            None
        };
        // 釋放 self.state 鎖後再關閉與 join 懸浮視窗執行緒，徹底避免死鎖
        if let Some(overlay) = overlay {
            overlay.close();
        }
        self.last_api_key = None;
        self.running = false;
    }
}

impl Drop for LiveTranslateController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_transcript_as_md_and_srt() {
        let entries = vec![
            TranscriptEntry {
                elapsed_ms: 1500,
                original: "Hello everyone".into(),
                translated: "大家好".into(),
            },
            TranscriptEntry {
                elapsed_ms: 5200,
                original: "Let's start".into(),
                translated: "我們開始吧".into(),
            },
        ];
        let md = format_transcript_md(&entries);
        assert!(md.contains("# Veyntic 會議雙語逐字稿"));
        assert!(md.contains("**[00:01]** Hello everyone"));
        assert!(md.contains("> 大家好"));

        let srt = format_transcript_srt(&entries);
        assert!(srt.contains("00:00:01,500 --> 00:00:05,200"));
        assert!(srt.contains("我們開始吧"));
    }
}
