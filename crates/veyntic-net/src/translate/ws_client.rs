//! WinHTTP 原生雙向 WebSocket 客戶端（Gemini Live Translate）
//! - 零第三方 TLS / WebSocket 依賴，直接使用 Windows 原生 `WinHttpWebSocketCompleteUpgrade`
//! - 完整支援 4 組 `BidiGenerateContentSetup` 握手變體自動探測與全域快取
//! - 支援 `slidingWindow` + `sessionResumption` 長會話續傳與 `goAway` 無縫重連
//! - API Key 僅保存於記憶體 `SecretKey`（Drop 時主動清零），絕不寫入日誌或錯誤訊息

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    WinHttpWebSocketCompleteUpgrade, WinHttpWebSocketQueryCloseStatus, WinHttpWebSocketReceive,
    WinHttpWebSocketSend, WinHttpWebSocketShutdown, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE, WINHTTP_WEB_SOCKET_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE, WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS,
    WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE, WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
};

/// WinHTTP 逾時錯誤碼（靜音無回傳期間不應視為致命錯誤）
const ERROR_WINHTTP_TIMEOUT: u32 = 12002;

use super::audio::AudioPacket;
use super::protocol::{
    build_audio_stream_end_json, build_realtime_audio_json, build_setup_json,
    ends_with_sentence_punctuation, format_close_error, has_relevant_server_field,
    merge_transcript_chunk, parse_server_message, sanitize_error_message,
    try_extract_committed_sentence, GEMINI_WS_HOST, GEMINI_WS_PATH, MAX_SETUP_VARIANTS,
};

/// 跨會話快取已驗證成功的握手變體編號（-1 表示尚未快取）
static CACHED_WORKING_VARIANT: AtomicI32 = AtomicI32::new(-1);

/// 僅存於記憶體的金鑰封裝，Drop 時覆寫歸零，禁止 Debug 印出明文
pub struct SecretKey {
    bytes: Vec<u8>,
}

impl SecretKey {
    pub fn new(raw: &str) -> Self {
        Self {
            bytes: raw.trim().as_bytes().to_vec(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        for b in &mut self.bytes {
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.bytes.clear();
    }
}

/// 字幕更新回呼介面（解耦傳輸層與 UI／懸浮視窗）
pub trait TranslateCallbacks: Send + Sync {
    fn on_subtitle(&self, source: &str, translated: &str, is_final: bool);
    fn on_status(&self, status: &str);
    fn on_error(&self, error: &str);
    /// 背景會話結束（含正常停止或致命錯誤退出）時觸發，供外層同步更新 running 狀態
    fn on_session_ended(&self) {}
}

/// 供外層控制器於 `stop()` 時立即關閉進行中的 WinHTTP WebSocket 句柄，喚醒阻塞中的接收執行緒
#[derive(Default)]
pub struct WsCancelHandle {
    active_ws: Mutex<Option<Arc<WinHttpWebSocket>>>,
}

impl WsCancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    fn set(&self, ws: Option<Arc<WinHttpWebSocket>>) {
        if let Ok(mut g) = self.active_ws.lock() {
            *g = ws;
        }
    }

    /// 立即關閉目前作用中的 WebSocket 句柄，使阻塞中的 `WinHttpWebSocketReceive` 立刻退出
    pub fn cancel(&self) {
        let ws = self.active_ws.lock().ok().and_then(|mut g| g.take());
        if let Some(ws) = ws {
            ws.close();
        }
    }
}

#[derive(Default)]
struct SessionOutcome {
    setup_succeeded: bool,
    handshake_rejected: bool,
    fatal_auth_or_model: bool,
    quota_limited: bool,
    requested_reconnect: bool,
    audio_disconnected: bool,
    resumption_invalidated: bool,
    session_duration: Duration,
    message: String,
}

enum WsRecvEvent {
    Message(String),
    Timeout,
    Closed { code: Option<u16>, reason: String },
}

/// 重置已快取的握手變體（切換模型 ID 時呼叫）
pub fn reset_cached_variant() {
    CACHED_WORKING_VARIANT.store(-1, Ordering::Relaxed);
}

/// 執行 Gemini Live Translate 雙向串流主迴圈（自動變體探測、續傳、goAway 無縫重連）
pub fn run_translate_session_loop(
    api_key: SecretKey,
    model_id: String,
    target_language: String,
    stop_flag: Arc<AtomicBool>,
    audio_rx: Receiver<AudioPacket>,
    callbacks: Arc<dyn TranslateCallbacks>,
) {
    run_translate_session_loop_with_cancel(
        api_key,
        model_id,
        target_language,
        stop_flag,
        audio_rx,
        callbacks,
        None,
    );
}

/// 執行 Gemini Live Translate 雙向串流主迴圈（支援外部 `WsCancelHandle` 立即中斷阻塞讀取）
pub fn run_translate_session_loop_with_cancel(
    api_key: SecretKey,
    model_id: String,
    target_language: String,
    stop_flag: Arc<AtomicBool>,
    audio_rx: Receiver<AudioPacket>,
    callbacks: Arc<dyn TranslateCallbacks>,
    cancel_handle: Option<Arc<WsCancelHandle>>,
) {
    if api_key.is_empty() {
        callbacks.on_error("尚未設定 Gemini API 金鑰，請先於設定中輸入。");
        callbacks.on_session_ended();
        return;
    }

    let mut resumption_handle: Option<String> = None;
    let cached = CACHED_WORKING_VARIANT.load(Ordering::Relaxed);
    let mut variant = if (0..MAX_SETUP_VARIANTS as i32).contains(&cached) {
        cached as usize
    } else {
        0
    };
    let mut tried_variants: HashSet<usize> = HashSet::new();
    let mut quota_retries = 0u32;
    let mut transient_retries = 0u32;

    while !stop_flag.load(Ordering::Relaxed) {
        callbacks.on_status(if resumption_handle.is_none() {
            "正在連線至 Gemini Live Translate…"
        } else {
            "正在無縫續接 Gemini Live 連線…"
        });

        let current_handle = resumption_handle.clone();
        let outcome = run_single_ws_session(
            &api_key,
            &model_id,
            &target_language,
            variant,
            current_handle.as_deref(),
            &stop_flag,
            &audio_rx,
            &callbacks,
            cancel_handle.as_deref(),
            &mut resumption_handle,
        );

        if stop_flag.load(Ordering::Relaxed) || outcome.audio_disconnected {
            break;
        }

        if outcome.fatal_auth_or_model {
            callbacks.on_error(&sanitize_error_message(&outcome.message));
            break;
        }

        if outcome.resumption_invalidated {
            resumption_handle = None;
            continue;
        }

        if outcome.handshake_rejected {
            tried_variants.insert(variant);
            resumption_handle = None;
            if let Some(next_v) = (0..MAX_SETUP_VARIANTS).find(|v| !tried_variants.contains(v)) {
                variant = next_v;
                continue;
            }
            let msg = if outcome.message.is_empty() {
                "Gemini Live 握手失敗，請確認 API 金鑰權限與網路連線。".to_string()
            } else {
                sanitize_error_message(&outcome.message)
            };
            callbacks.on_error(&msg);
            break;
        }

        // 僅在 setupComplete 確認握手成功後才快取此變體，並於穩定運行後重置重試計數
        if outcome.setup_succeeded {
            CACHED_WORKING_VARIANT.store(variant as i32, Ordering::Relaxed);
            tried_variants.clear();
            if outcome.session_duration >= Duration::from_secs(15) {
                transient_retries = 0;
            }
        }

        if outcome.quota_limited {
            quota_retries += 1;
            if quota_retries > 3 {
                callbacks.on_error(&sanitize_error_message(&outcome.message));
                break;
            }
            let wait_secs = (quota_retries * 4) as u64;
            callbacks.on_status(&format!(
                "Gemini 免費額度達速率上限，{} 秒後自動重試…",
                wait_secs
            ));
            sleep_interruptible(&stop_flag, Duration::from_secs(wait_secs));
            continue;
        }

        quota_retries = 0;
        if outcome.requested_reconnect {
            transient_retries = 0;
            sleep_interruptible(&stop_flag, Duration::from_millis(250));
            continue;
        }

        transient_retries += 1;
        if transient_retries > 5 {
            let msg = if outcome.message.is_empty() {
                "Gemini Live 連線多次中斷，請檢查網路後重試。".to_string()
            } else {
                sanitize_error_message(&outcome.message)
            };
            callbacks.on_error(&msg);
            break;
        }

        let backoff_ms = (transient_retries as u64 * 900).min(5000);
        callbacks.on_status("Gemini Live 連線中斷，正在自動重連…");
        sleep_interruptible(&stop_flag, Duration::from_millis(backoff_ms));
    }

    if let Some(ref cancel) = cancel_handle {
        cancel.set(None);
    }
    callbacks.on_session_ended();
}

#[allow(clippy::too_many_arguments)]
fn run_single_ws_session(
    api_key: &SecretKey,
    model_id: &str,
    target_language: &str,
    variant: usize,
    resumption_handle: Option<&str>,
    stop_flag: &Arc<AtomicBool>,
    audio_rx: &Receiver<AudioPacket>,
    callbacks: &Arc<dyn TranslateCallbacks>,
    cancel_handle: Option<&WsCancelHandle>,
    out_resumption_handle: &mut Option<String>,
) -> SessionOutcome {
    let mut outcome = SessionOutcome::default();

    let ws = match WinHttpWebSocket::connect(api_key.as_str()) {
        Ok(conn) => Arc::new(conn),
        Err(err) => {
            classify_error_text(&err, false, resumption_handle.is_some(), &mut outcome);
            outcome.message = sanitize_error_message(&err);
            return outcome;
        }
    };

    if let Some(cancel) = cancel_handle {
        cancel.set(Some(Arc::clone(&ws)));
    }
    if stop_flag.load(Ordering::Relaxed) {
        ws.close();
        if let Some(cancel) = cancel_handle {
            cancel.set(None);
        }
        return outcome;
    }

    // 1. 送出 Setup 握手 JSON 並等待 setupComplete
    let setup_json = build_setup_json(model_id, variant, target_language, resumption_handle);
    if let Err(e) = ws.send_text(&setup_json) {
        outcome.message = sanitize_error_message(&e);
        if let Some(cancel) = cancel_handle {
            cancel.set(None);
        }
        return outcome;
    }

    let setup_deadline = Instant::now() + Duration::from_secs(12);
    let mut setup_done = false;
    while !setup_done && !stop_flag.load(Ordering::Relaxed) && Instant::now() < setup_deadline {
        match ws.receive_text() {
            Ok(WsRecvEvent::Message(frame)) => {
                let parsed = parse_server_message(&frame);
                if let Some(err_msg) = parsed.error_message {
                    outcome.message = format_close_error(None, &err_msg);
                    classify_error_text(&err_msg, false, resumption_handle.is_some(), &mut outcome);
                    if let Some(cancel) = cancel_handle {
                        cancel.set(None);
                    }
                    return outcome;
                }
                if parsed.setup_complete {
                    setup_done = true;
                    break;
                }
            }
            Ok(WsRecvEvent::Timeout) => {
                continue;
            }
            Ok(WsRecvEvent::Closed { code, reason }) => {
                let err_msg = format_close_error(code, &reason);
                outcome.message = err_msg.clone();
                if resumption_handle.is_some()
                    && (reason.to_ascii_lowercase().contains("session")
                        || reason.to_ascii_lowercase().contains("handle"))
                {
                    outcome.resumption_invalidated = true;
                } else {
                    classify_error_text(&reason, false, resumption_handle.is_some(), &mut outcome);
                    if !outcome.fatal_auth_or_model && !outcome.quota_limited && !outcome.resumption_invalidated {
                        if resumption_handle.is_some() {
                            outcome.resumption_invalidated = true;
                        } else {
                            outcome.handshake_rejected = true;
                        }
                    }
                }
                if let Some(cancel) = cancel_handle {
                    cancel.set(None);
                }
                return outcome;
            }
            Err(e) => {
                outcome.message = sanitize_error_message(&e);
                classify_error_text(&e, false, resumption_handle.is_some(), &mut outcome);
                if let Some(cancel) = cancel_handle {
                    cancel.set(None);
                }
                return outcome;
            }
        }
    }

    if !setup_done {
        outcome.message = "Gemini Live 握手逾時，正在重新嘗試…".to_string();
        if let Some(cancel) = cancel_handle {
            cancel.set(None);
        }
        return outcome;
    }

    outcome.setup_succeeded = true;
    let session_started = Instant::now();
    // 排空重連退避期間積壓於緩衝內的過期音訊封包，避免重連後延遲爆發
    while audio_rx.try_recv().is_ok() {}
    callbacks.on_status("Gemini Live 即時字幕已連線，正在聆聽系統音訊…");

    // 2. 建立獨立接收執行緒，與目前執行緒（音訊傳送）並行運作
    let session_stop = Arc::new(AtomicBool::new(false));
    let transcript_state = Arc::new(Mutex::new((String::new(), String::new(), None::<Instant>)));
    let new_handle_slot = Arc::new(Mutex::new(None::<Option<String>>));
    let recv_outcome = Arc::new(Mutex::new(SessionOutcome::default()));

    let ws_recv = Arc::clone(&ws);
    let stop_recv = Arc::clone(stop_flag);
    let sess_stop_recv = Arc::clone(&session_stop);
    let cb_recv = Arc::clone(callbacks);
    let state_recv = Arc::clone(&transcript_state);
    let handle_recv = Arc::clone(&new_handle_slot);
    let outcome_recv = Arc::clone(&recv_outcome);

    let recv_thread = thread::spawn(move || {
        while !stop_recv.load(Ordering::Relaxed) && !sess_stop_recv.load(Ordering::Relaxed) {
            match ws_recv.receive_text() {
                Ok(WsRecvEvent::Message(frame)) => {
                    if !has_relevant_server_field(&frame) {
                        continue;
                    }
                    let msg = parse_server_message(&frame);
                    if let Some(err_msg) = msg.error_message {
                        if let Ok(mut o) = outcome_recv.lock() {
                            o.message = format_close_error(None, &err_msg);
                            classify_error_text(&err_msg, true, false, &mut o);
                        }
                        sess_stop_recv.store(true, Ordering::Relaxed);
                        break;
                    }
                    match msg.resumable {
                        Some(true) => {
                            if let Some(h) = msg.resumption_handle {
                                if let Ok(mut slot) = handle_recv.lock() {
                                    *slot = Some(Some(h));
                                }
                            }
                        }
                        Some(false) => {
                            if let Ok(mut slot) = handle_recv.lock() {
                                *slot = Some(None);
                            }
                        }
                        None => {}
                    }

                    if msg.input_transcript.is_some() || msg.output_transcript.is_some() {
                        let mut draft_orig = String::new();
                        let mut draft_trans = String::new();
                        if let Ok(mut st) = state_recv.lock() {
                            if let Some(ref inp) = msg.input_transcript {
                                st.0 = merge_transcript_chunk(&st.0, inp);
                            }
                            if let Some(ref out) = msg.output_transcript {
                                st.1 = merge_transcript_chunk(&st.1, out);
                            }
                            st.2 = Some(Instant::now());
                            draft_orig = st.0.clone();
                            draft_trans = st.1.clone();
                        }
                        cb_recv.on_subtitle(&draft_orig, &draft_trans, false);
                        cb_recv.on_status("Gemini Live 即時翻譯中");
                    }

                    if msg.turn_complete || msg.interrupted {
                        flush_transcript(&state_recv, &cb_recv);
                    } else {
                        drain_complete_sentences(&state_recv, &cb_recv);
                    }

                    if msg.go_away {
                        flush_transcript(&state_recv, &cb_recv);
                        if let Ok(mut o) = outcome_recv.lock() {
                            o.requested_reconnect = true;
                        }
                        sess_stop_recv.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                Ok(WsRecvEvent::Timeout) => {
                    // 靜音等待期間逾時屬正常現象，持續等待而不中斷會話
                    continue;
                }
                Ok(WsRecvEvent::Closed { code, reason }) => {
                    if !stop_recv.load(Ordering::Relaxed)
                        && !sess_stop_recv.load(Ordering::Relaxed)
                        && (code != Some(1000) || !reason.is_empty())
                    {
                        if let Ok(mut o) = outcome_recv.lock() {
                            o.message = format_close_error(code, &reason);
                            classify_error_text(&reason, true, false, &mut o);
                        }
                    }
                    sess_stop_recv.store(true, Ordering::Relaxed);
                    break;
                }
                Err(e) => {
                    if !stop_recv.load(Ordering::Relaxed) && !sess_stop_recv.load(Ordering::Relaxed) {
                        if let Ok(mut o) = outcome_recv.lock() {
                            o.message = sanitize_error_message(&e);
                        }
                    }
                    sess_stop_recv.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
    });

    // 3. 目前執行緒負責將 WASAPI 音訊封包送往 WebSocket 並做靜音定稿檢查
    while !stop_flag.load(Ordering::Relaxed) && !session_stop.load(Ordering::Relaxed) {
        match audio_rx.recv_timeout(Duration::from_millis(300)) {
            Ok(AudioPacket::Pcm16 { bytes, .. }) => {
                let payload = build_realtime_audio_json(&bytes);
                if ws.send_text(&payload).is_err() {
                    session_stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
            Ok(AudioPacket::StreamEnd) => {
                let payload = build_audio_stream_end_json();
                if ws.send_text(&payload).is_err() {
                    session_stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // 智慧靜音定稿：有句末標點逾 0.9 秒或未完結子句逾 2.4 秒即定稿
                let should_flush = transcript_state
                    .lock()
                    .ok()
                    .and_then(|st| {
                        let last = st.2?;
                        if st.1.trim().is_empty() {
                            return None;
                        }
                        let limit = if ends_with_sentence_punctuation(&st.1) {
                            Duration::from_millis(900)
                        } else {
                            Duration::from_millis(2400)
                        };
                        Some(last.elapsed() >= limit)
                    })
                    .unwrap_or(false);
                if should_flush {
                    flush_transcript(&transcript_state, callbacks);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                outcome.audio_disconnected = true;
                session_stop.store(true, Ordering::Relaxed);
                break;
            }
        }
    }

    session_stop.store(true, Ordering::Relaxed);
    outcome.session_duration = session_started.elapsed();
    if let Some(cancel) = cancel_handle {
        cancel.set(None);
    }
    ws.close();
    let _ = recv_thread.join();

    if let Ok(mut slot) = new_handle_slot.lock() {
        if let Some(update) = slot.take() {
            *out_resumption_handle = update;
        }
    }
    if let Ok(o) = recv_outcome.lock() {
        outcome.handshake_rejected |= o.handshake_rejected;
        outcome.fatal_auth_or_model |= o.fatal_auth_or_model;
        outcome.quota_limited |= o.quota_limited;
        outcome.requested_reconnect |= o.requested_reconnect;
        if !o.message.is_empty() {
            outcome.message = o.message.clone();
        }
    }
    outcome
}

fn drain_complete_sentences(
    state: &Arc<Mutex<(String, String, Option<Instant>)>>,
    callbacks: &Arc<dyn TranslateCallbacks>,
) {
    loop {
        let extracted = if let Ok(mut st) = state.lock() {
            if let Some((committed, remainder)) = try_extract_committed_sentence(&st.1) {
                let orig = st.0.trim().to_string();
                st.1 = remainder;
                if st.1.is_empty() {
                    st.0.clear();
                    st.2 = None;
                } else if st.0.chars().count() > 120 {
                    // 連續無停頓演說時裁剪過長原文，避免記憶體與繪製無上限增長
                    let keep_chars: String = st.0.chars().rev().take(80).collect::<Vec<_>>().into_iter().rev().collect();
                    st.0 = keep_chars;
                }
                Some((orig, committed))
            } else {
                None
            }
        } else {
            None
        };
        let Some((orig, committed)) = extracted else {
            break;
        };
        callbacks.on_subtitle(&orig, &committed, true);
    }
}

fn flush_transcript(
    state: &Arc<Mutex<(String, String, Option<Instant>)>>,
    callbacks: &Arc<dyn TranslateCallbacks>,
) {
    let (orig, trans) = if let Ok(mut st) = state.lock() {
        let o = std::mem::take(&mut st.0);
        let t = std::mem::take(&mut st.1);
        st.2 = None;
        (o, t)
    } else {
        return;
    };
    if !orig.trim().is_empty() || !trans.trim().is_empty() {
        callbacks.on_subtitle(orig.trim(), trans.trim(), true);
    }
}

fn classify_error_text(
    text: &str,
    after_setup: bool,
    has_resumption_handle: bool,
    outcome: &mut SessionOutcome,
) {
    let lower = text.to_ascii_lowercase();
    if lower.contains("api key")
        || lower.contains("api_key")
        || lower.contains("api 金鑰")
        || lower.contains("unauthorized")
        || lower.contains("permission")
        || lower.contains("http 400")
        || lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("401")
        || lower.contains("403")
    {
        outcome.fatal_auth_or_model = true;
        return;
    }
    if lower.contains("quota")
        || lower.contains("rate")
        || lower.contains("429")
        || lower.contains("resource_exhausted")
    {
        outcome.quota_limited = true;
        return;
    }
    if has_resumption_handle && (lower.contains("session") || lower.contains("handle")) && lower.contains("not found") {
        outcome.resumption_invalidated = true;
        return;
    }
    if !after_setup
        && (lower.contains("invalid")
            || lower.contains("unknown")
            || lower.contains("unsupported"))
    {
        outcome.handshake_rejected = true;
        return;
    }
    if !after_setup && (lower.contains("not found") || lower.contains("404")) {
        outcome.fatal_auth_or_model = true;
    }
}

fn sleep_interruptible(stop_flag: &AtomicBool, total: Duration) {
    let start = Instant::now();
    while !stop_flag.load(Ordering::Relaxed) && start.elapsed() < total {
        thread::sleep(Duration::from_millis(80));
    }
}

/// WinHTTP 原生安全 WebSocket 句柄封裝（Send + Sync，Drop 時自動關閉所有句柄）
struct WinHttpWebSocket {
    session: *mut c_void,
    connect: *mut c_void,
    ws: *mut c_void,
    send_lock: Mutex<()>,
    closed: AtomicBool,
}

unsafe impl Send for WinHttpWebSocket {}
unsafe impl Sync for WinHttpWebSocket {}

impl WinHttpWebSocket {
    fn connect(api_key: &str) -> Result<Self, String> {
        let ua = to_wide("Veyntic/3.6.0");
        let host = to_wide(GEMINI_WS_HOST);
        let method = to_wide("GET");
        let full_path = format!("{}?key={}", GEMINI_WS_PATH, percent_encode_key(api_key));
        let path_w = to_wide(&full_path);

        unsafe {
            let session = WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if session.is_null() {
                return Err("無法初始化 WinHTTP 工作階段。".to_string());
            }
            // 接收逾時設為 1.5s，使同步 WebSocket 在 close() 發送協定層 Shutdown 後能安全退出而不需跨執行緒強關句柄
            let _ = WinHttpSetTimeouts(session, 5_000, 8_000, 8_000, 1_500);

            let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), 443, 0);
            if connect.is_null() {
                let _ = WinHttpCloseHandle(session);
                return Err("無法連線至 Gemini Live 伺服器。".to_string());
            }

            let req = WinHttpOpenRequest(
                connect,
                PCWSTR(method.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            if req.is_null() {
                let _ = WinHttpCloseHandle(connect);
                let _ = WinHttpCloseHandle(session);
                return Err("無法建立 Gemini Live WebSocket 升級請求。".to_string());
            }

            if WinHttpSetOption(Some(req), WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, None).is_err() {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(connect);
                let _ = WinHttpCloseHandle(session);
                return Err("設定 WebSocket 升級選項失敗。".to_string());
            }

            if WinHttpSendRequest(req, None, None, 0, 0, 0).is_err()
                || WinHttpReceiveResponse(req, std::ptr::null_mut()).is_err()
            {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(connect);
                let _ = WinHttpCloseHandle(session);
                return Err("無法連線至 Gemini Live 伺服器，請檢查網路或 API 金鑰。".to_string());
            }

            let ws = WinHttpWebSocketCompleteUpgrade(req, Some(0));
            if ws.is_null() {
                let mut status_code: u32 = 0;
                let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
                let _ = WinHttpQueryHeaders(
                    req,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some(&mut status_code as *mut u32 as *mut _),
                    &mut status_len,
                    std::ptr::null_mut(),
                );
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(connect);
                let _ = WinHttpCloseHandle(session);
                if status_code != 0 {
                    return Err(format!(
                        "Gemini Live WebSocket 升級遭拒絕（HTTP {}，請檢查 API 金鑰權限或模型名稱）。",
                        status_code
                    ));
                }
                return Err("Gemini Live WebSocket 升級遭拒絕（請檢查 API 金鑰權限）。".to_string());
            }
            let _ = WinHttpCloseHandle(req);

            Ok(Self {
                session,
                connect,
                ws,
                send_lock: Mutex::new(()),
                closed: AtomicBool::new(false),
            })
        }
    }

    fn send_text(&self, text: &str) -> Result<(), String> {
        let _guard = self.send_lock.lock().map_err(|_| "WebSocket 鎖定失敗")?;
        if self.closed.load(Ordering::Relaxed) {
            return Err("WebSocket 已關閉".to_string());
        }
        let bytes = text.as_bytes();
        let code = unsafe {
            WinHttpWebSocketSend(
                self.ws,
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                Some(bytes),
            )
        };
        if code == 0 {
            Ok(())
        } else {
            Err(format!("WebSocket 傳送失敗（代碼 {}）", code))
        }
    }

    fn receive_text(&self) -> Result<WsRecvEvent, String> {
        let mut msg_buf = Vec::new();
        let mut chunk = vec![0u8; 16384];
        const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
        let mut overflowed = false;

        loop {
            if self.closed.load(Ordering::Acquire) {
                return Ok(WsRecvEvent::Closed {
                    code: Some(1000),
                    reason: String::new(),
                });
            }
            let mut bytes_read: u32 = 0;
            let mut buf_type = WINHTTP_WEB_SOCKET_BUFFER_TYPE::default();
            let code = unsafe {
                WinHttpWebSocketReceive(
                    self.ws,
                    chunk.as_mut_ptr() as *mut _,
                    chunk.len() as u32,
                    &mut bytes_read,
                    &mut buf_type,
                )
            };
            if code != 0 {
                if self.closed.load(Ordering::Acquire) {
                    return Ok(WsRecvEvent::Closed {
                        code: Some(1000),
                        reason: String::new(),
                    });
                }
                if code == ERROR_WINHTTP_TIMEOUT {
                    if msg_buf.is_empty() {
                        return Ok(WsRecvEvent::Timeout);
                    }
                    continue;
                }
                return Err(format!("WebSocket 接收中斷（代碼 {}）", code));
            }

            if buf_type == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE {
                let mut status: u16 = 0;
                let mut reason_buf = [0u8; 256];
                let mut reason_len: u32 = 0;
                let q_code = unsafe {
                    WinHttpWebSocketQueryCloseStatus(
                        self.ws,
                        &mut status,
                        Some(reason_buf.as_mut_ptr() as *mut _),
                        reason_buf.len() as u32,
                        &mut reason_len,
                    )
                };
                if q_code == 0 {
                    let n = (reason_len as usize).min(reason_buf.len());
                    let reason = String::from_utf8_lossy(&reason_buf[..n]).to_string();
                    return Ok(WsRecvEvent::Closed {
                        code: Some(status),
                        reason,
                    });
                }
                return Ok(WsRecvEvent::Closed {
                    code: None,
                    reason: String::new(),
                });
            }

            let n = bytes_read as usize;
            if n > 0 {
                if msg_buf.len() + n <= MAX_FRAME_BYTES {
                    msg_buf.extend_from_slice(&chunk[..n]);
                } else {
                    overflowed = true;
                }
            }

            if buf_type == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE
                || buf_type == WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE
            {
                if overflowed {
                    return Ok(WsRecvEvent::Message(String::new()));
                }
                return Ok(WsRecvEvent::Message(
                    String::from_utf8_lossy(&msg_buf).to_string(),
                ));
            }
            if buf_type != WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE
                && buf_type != WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE
            {
                return Ok(WsRecvEvent::Message(String::new()));
            }
        }
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            // 同步模式下絕不跨執行緒呼叫 WinHttpCloseHandle；改送協定層 Shutdown 幀並交由 Drop 安全釋放句柄
            if let Ok(_guard) = self.send_lock.try_lock() {
                unsafe {
                    let _ = WinHttpWebSocketShutdown(
                        self.ws,
                        WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS.0 as u16,
                        None,
                        0,
                    );
                }
            }
        }
    }
}

impl Drop for WinHttpWebSocket {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        unsafe {
            let _ = WinHttpCloseHandle(self.ws);
            let _ = WinHttpCloseHandle(self.connect);
            let _ = WinHttpCloseHandle(self.session);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn percent_encode_key(s: &str) -> String {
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
