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

use audio::run_wasapi_loopback;
use overlay::SubtitleOverlay;
pub use protocol::{
    build_setup_json, parse_server_message, sanitize_error_message, ParsedServerMessage,
    DEFAULT_MODEL_ID,
};
use ws_client::{reset_cached_variant, run_translate_session_loop, SecretKey, TranslateCallbacks};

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
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            model_id: DEFAULT_MODEL_ID.to_string(),
            target_language_code: "zh-TW".to_string(),
            show_overlay: true,
            overlay_position: None,
        }
    }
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
    snapshot: SubtitleSnapshot,
    overlay: Option<SubtitleOverlay>,
}

struct ControllerCallbacks {
    state: Arc<Mutex<SharedState>>,
}

impl TranslateCallbacks for ControllerCallbacks {
    fn on_subtitle(&self, source: &str, translated: &str, _is_final: bool) {
        if let Ok(mut g) = self.state.lock() {
            g.snapshot.source_text = source.to_string();
            g.snapshot.translated_text = translated.to_string();
            g.snapshot.last_error = None;
            if let Some(ref overlay) = g.overlay {
                overlay.update_text(source, translated);
            }
        }
    }

    fn on_status(&self, status: &str) {
        if let Ok(mut g) = self.state.lock() {
            g.snapshot.status_message = status.to_string();
            if let Some(ref overlay) = g.overlay {
                overlay.update_status(status);
            }
        }
    }

    fn on_error(&self, error: &str) {
        let safe = sanitize_error_message(error);
        if let Ok(mut g) = self.state.lock() {
            g.snapshot.status_message = safe.clone();
            g.snapshot.last_error = Some(safe.clone());
            if let Some(ref overlay) = g.overlay {
                overlay.update_error(&safe);
            }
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
    audio_thread: Option<JoinHandle<()>>,
    ws_thread: Option<JoinHandle<()>>,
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
                snapshot: SubtitleSnapshot {
                    target_language_code: "zh-TW".to_string(),
                    ..Default::default()
                },
                overlay: None,
            })),
            stop_flag: None,
            audio_thread: None,
            ws_thread: None,
        }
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
        if self.running {
            self.stop();
        }

        if config.model_id != self.model_id {
            reset_cached_variant();
            self.model_id = config.model_id.clone();
        }
        self.target_language = config.target_language_code.clone();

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
            Some(SubtitleOverlay::start(config.overlay_position, Some(cb)))
        } else {
            None
        };

        if let Ok(mut g) = self.state.lock() {
            g.snapshot = SubtitleSnapshot {
                active: true,
                edit_position_mode: false,
                target_language_code: config.target_language_code.clone(),
                source_text: String::new(),
                translated_text: String::new(),
                status_message: "正在初始化系統音訊擷取…".to_string(),
                last_error: None,
                overlay_position: overlay.as_ref().map(|o| o.position()),
            };
            g.overlay = overlay;
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (audio_tx, audio_rx) = sync_channel(48);

        let audio_stop = Arc::clone(&stop_flag);
        let audio_state = Arc::clone(&self.state);
        let audio_handle = thread::Builder::new()
            .name("veyntic-wasapi-loopback".to_string())
            .spawn(move || {
                if let Err(err) = run_wasapi_loopback(audio_stop, audio_tx) {
                    let safe = sanitize_error_message(&err);
                    if let Ok(mut g) = audio_state.lock() {
                        g.snapshot.status_message = safe.clone();
                        g.snapshot.last_error = Some(safe.clone());
                        if let Some(ref overlay) = g.overlay {
                            overlay.update_error(&safe);
                        }
                    }
                }
            })
            .map_err(|e| format!("無法建立音訊擷取執行緒：{}", e))?;

        let ws_stop = Arc::clone(&stop_flag);
        let secret = SecretKey::new(api_key);
        let model = self.model_id.clone();
        let lang = config.target_language_code;
        let callbacks: Arc<dyn TranslateCallbacks> = Arc::new(ControllerCallbacks {
            state: Arc::clone(&self.state),
        });

        let ws_handle = thread::Builder::new()
            .name("veyntic-gemini-ws".to_string())
            .spawn(move || {
                run_translate_session_loop(secret, model, lang, ws_stop, audio_rx, callbacks);
            })
            .map_err(|e| format!("無法建立 Gemini Live 串流執行緒：{}", e))?;

        self.stop_flag = Some(stop_flag);
        self.audio_thread = Some(audio_handle);
        self.ws_thread = Some(ws_handle);
        self.running = true;
        Ok(())
    }

    /// 切換懸浮字幕條「調整位置」模式（拖曳定位／恢復滑鼠穿透）
    pub fn set_edit_position_mode(&self, enabled: bool) {
        if let Ok(mut g) = self.state.lock() {
            g.snapshot.edit_position_mode = enabled;
            if let Some(ref overlay) = g.overlay {
                overlay.set_edit_mode(enabled);
            }
        }
    }

    /// 重置懸浮字幕條至主螢幕底部中央
    pub fn reset_overlay_position(&self) {
        if let Ok(g) = self.state.lock() {
            if let Some(ref overlay) = g.overlay {
                overlay.reset_position();
            }
        }
    }

    /// 取得目前即時字幕狀態快照
    pub fn snapshot(&self) -> SubtitleSnapshot {
        self.state
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default()
    }

    /// 立即停止即時字幕，關閉 WebSocket、WASAPI Loopback 與懸浮字幕視窗
    pub fn stop(&mut self) {
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.ws_thread.take() {
            let _ = h.join();
        }
        if let Ok(mut g) = self.state.lock() {
            if let Some(mut overlay) = g.overlay.take() {
                overlay.close();
            }
            g.snapshot.active = false;
            g.snapshot.edit_position_mode = false;
            g.snapshot.status_message.clear();
        }
        self.running = false;
    }
}

impl Drop for LiveTranslateController {
    fn drop(&mut self) {
        self.stop();
    }
}
