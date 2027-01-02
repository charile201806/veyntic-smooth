//! 極簡雙語懸浮字幕原生 Win32 視窗
//! - 獨立分層無焦點置頂視窗（`WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW`）
//! - 預設開啟 `WS_EX_TRANSPARENT` 滑鼠穿透，不搶佔焦點與遮擋操作
//! - 支援「調整位置」模式：暫時關閉滑鼠穿透，允許滑鼠左鍵自由拖曳並回傳座標供保存
//! - 透過 32-bit premultiplied ARGB DIB + `UpdateLayeredWindow` 繪製高對比圓角毛玻璃底框
//!   （上行淡灰原文、下行清晰白色繁中譯文），無新語音逾 6 秒自動平滑淡出。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FW_MEDIUM, FW_SEMIBOLD, HBITMAP, HDC, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, KillTimer, PeekMessageW, PostMessageW, RegisterClassW,
    SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, HTCAPTION,
    HWND_TOPMOST, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_NCLBUTTONDOWN,
    WM_TIMER, WM_USER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const OVERLAY_WIDTH: i32 = 760;
const OVERLAY_HEIGHT: i32 = 96;
/// 剛開啟字幕時至少強制顯示 12 秒，避免「開了沒有視窗」
const INITIAL_VISIBLE_SECS: f32 = 12.0;
/// 收到過語音翻譯後，靜音超過 10 秒才柔和淡出
const FADE_IDLE_SECS: f32 = 10.0;
const FADE_DURATION_SECS: f32 = 1.5;
const TIMER_FADE_ID: usize = 1;
const WM_APP_REFRESH: u32 = WM_USER + 41;
const WM_APP_CLOSE: u32 = WM_USER + 42;
const WM_APP_SET_EDIT: u32 = WM_USER + 43;
const WM_APP_RESET_POS: u32 = WM_USER + 44;

struct OverlayShared {
    source_text: String,
    translated_text: String,
    status_text: String,
    is_error: bool,
    has_received_voice: bool,
    opened_at: Instant,
    last_voice: Instant,
    edit_mode: bool,
    position: (i32, i32),
    font_size: u16,
    bg_opacity: u8,
    show_original: bool,
    on_position_changed: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    hwnd_raw: isize,
    last_render_key: Option<(String, String, String, bool, bool, u8, i32, i32, u16, u8, bool)>,
}

/// 雙語懸浮字幕視窗控制器（Drop 時自動關閉視窗並回收背景執行緒）
pub struct SubtitleOverlay {
    shared: Arc<Mutex<OverlayShared>>,
    running: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl SubtitleOverlay {
    /// 啟動原生雙語懸浮字幕視窗（`initial_pos` 為 `None` 時自動置於主螢幕工作列正上方）
    pub fn start(
        initial_pos: Option<(i32, i32)>,
        on_position_changed: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    ) -> Self {
        let pos = if let Some((x, y)) = initial_pos {
            let (wl, wt, wr, wb) = query_work_area_for_point(x, y);
            clamp_pos_to_workarea(x, y, wl, wt, wr, wb)
        } else {
            let (wl, wt, wr, wb) = query_work_area();
            compute_default_overlay_pos(wl, wt, wr, wb)
        };
        let now = Instant::now();
        let shared = Arc::new(Mutex::new(OverlayShared {
            source_text: String::new(),
            translated_text: String::new(),
            status_text: "正在連線 Gemini Live…".to_string(),
            is_error: false,
            has_received_voice: false,
            opened_at: now,
            last_voice: now,
            edit_mode: false,
            position: pos,
            font_size: 22,
            bg_opacity: 205,
            show_original: true,
            on_position_changed,
            hwnd_raw: 0,
            last_render_key: None,
        }));
        let running = Arc::new(AtomicBool::new(true));

        let s_clone = Arc::clone(&shared);
        let r_clone = Arc::clone(&running);
        let handle = thread::Builder::new()
            .name("veyntic-subtitle-overlay".to_string())
            .spawn(move || {
                run_overlay_loop(s_clone, r_clone);
            })
            .ok();

        Self {
            shared,
            running,
            handle: Mutex::new(handle),
        }
    }

    /// 更新雙語字幕內容並立即恢復顯示（alpha = 1.0）
    pub fn update_text(&self, source: &str, translated: &str) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.source_text = source.to_string();
            g.translated_text = translated.to_string();
            g.is_error = false;
            if !source.trim().is_empty() || !translated.trim().is_empty() {
                g.has_received_voice = true;
            }
            g.last_voice = Instant::now();
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_REFRESH, 0);
    }

    /// 更新連線狀態文字（於尚未收到語音前直接顯示在字幕條上，絕不無聲隱形）
    pub fn update_status(&self, status: &str) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.status_text = status.to_string();
            g.is_error = false;
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_REFRESH, 0);
    }

    /// 顯示錯誤訊息（強制 alpha = 1.0 不淡出，讓使用者立即看懂原因）
    pub fn update_error(&self, error: &str) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.status_text = error.to_string();
            g.is_error = true;
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_REFRESH, 0);
    }

    /// 即時套用懸浮字幕字級、底色透明度與原文顯示開關
    pub fn update_style(&self, font_size: u16, bg_opacity: u8, show_original: bool) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.font_size = font_size.clamp(16, 36);
            g.bg_opacity = bg_opacity.clamp(80, 245);
            g.show_original = show_original;
            g.last_render_key = None;
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_REFRESH, 0);
    }

    /// 切換「調整位置」模式（開啟時關閉滑鼠穿透，允許使用者自由拖曳字幕條）
    pub fn set_edit_mode(&self, enabled: bool) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.edit_mode = enabled;
            if enabled {
                g.last_voice = Instant::now();
            }
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_SET_EDIT, usize::from(enabled));
    }

    /// 重置懸浮字幕條位置至主螢幕底部中央（不寫死座標回呼，保留自動置中設定）
    pub fn reset_position(&self) {
        let pos = default_overlay_position();
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.position = pos;
            g.last_render_key = None;
            g.hwnd_raw
        } else {
            return;
        };
        post_msg(hwnd_raw, WM_APP_RESET_POS, 0);
    }

    /// 取得目前字幕視窗左上角座標 `(x, y)`
    pub fn position(&self) -> (i32, i32) {
        self.shared
            .lock()
            .map(|g| g.position)
            .unwrap_or_else(|_| default_overlay_position())
    }

    /// 立即關閉並銷毀懸浮字幕視窗
    pub fn close(&self) {
        self.running.store(false, Ordering::Relaxed);
        let hwnd_raw = self.shared.lock().map(|g| g.hwnd_raw).unwrap_or(0);
        post_msg(hwnd_raw, WM_APP_CLOSE, 0);
        let handle = self.handle.lock().ok().and_then(|mut h| h.take());
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Drop for SubtitleOverlay {
    fn drop(&mut self) {
        self.close();
    }
}

fn query_work_area_for_point(x: i32, y: i32) -> (i32, i32, i32, i32) {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool()
            && info.rcWork.right > info.rcWork.left
            && info.rcWork.bottom > info.rcWork.top
        {
            return (
                info.rcWork.left,
                info.rcWork.top,
                info.rcWork.right,
                info.rcWork.bottom,
            );
        }
    }
    query_work_area()
}

fn query_window_dpi(hwnd: HWND) -> u32 {
    unsafe {
        let d = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        if d >= 96 {
            d
        } else {
            96
        }
    }
}

fn query_work_area() -> (i32, i32, i32, i32) {
    unsafe {
        let mut rect = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (rect.left, rect.top, rect.right, rect.bottom)
        } else {
            let sw = GetSystemMetrics(SM_CXSCREEN).max(1280);
            let sh = GetSystemMetrics(SM_CYSCREEN).max(720);
            (0, 0, sw, sh - 48)
        }
    }
}

/// 計算懸浮字幕預設位置：置於工作區底部中央、工作列正上方
pub fn compute_default_overlay_pos(
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
) -> (i32, i32) {
    let work_w = (work_right - work_left).max(OVERLAY_WIDTH);
    let x = work_left + (work_w - OVERLAY_WIDTH) / 2;
    let y = work_bottom - OVERLAY_HEIGHT - 24;
    clamp_pos_to_workarea(x, y, work_left, work_top, work_right, work_bottom)
}

/// 將儲存或拖曳的視窗座標夾緊於工作區可見範圍內（防多螢幕拔除後視窗跑出畫面外）
pub fn clamp_pos_to_workarea(
    x: i32,
    y: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
) -> (i32, i32) {
    let max_x = (work_right - OVERLAY_WIDTH).max(work_left);
    let max_y = (work_bottom - OVERLAY_HEIGHT).max(work_top);
    (x.clamp(work_left, max_x), y.clamp(work_top, max_y))
}

fn default_overlay_position() -> (i32, i32) {
    let (wl, wt, wr, wb) = query_work_area();
    compute_default_overlay_pos(wl, wt, wr, wb)
}

/// 計算懸浮字幕視窗目前不透明度（0.0..=1.0）：
/// - 調整位置模式、錯誤狀態、剛開啟 12 秒內、或連線狀態尚未收到語音時：強制 `1.0`
/// - 收到過語音翻譯後：靜音 10 秒內 `1.0`，之後 1.5 秒柔和淡出至 `0.0`
pub fn compute_overlay_alpha(
    edit_mode: bool,
    is_error: bool,
    has_received_voice: bool,
    status_visible: bool,
    opened_elapsed_secs: f32,
    voice_elapsed_secs: f32,
) -> f32 {
    if edit_mode || is_error {
        return 1.0;
    }
    if !has_received_voice {
        return if status_visible || opened_elapsed_secs <= INITIAL_VISIBLE_SECS {
            1.0
        } else {
            0.0
        };
    }
    if voice_elapsed_secs <= FADE_IDLE_SECS {
        1.0
    } else if voice_elapsed_secs >= FADE_IDLE_SECS + FADE_DURATION_SECS {
        0.0
    } else {
        (1.0 - (voice_elapsed_secs - FADE_IDLE_SECS) / FADE_DURATION_SECS).clamp(0.0, 1.0)
    }
}

fn post_msg(hwnd_raw: isize, msg: u32, wparam: usize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(wparam), LPARAM(0));
        }
    }
}

fn run_overlay_loop(shared: Arc<Mutex<OverlayShared>>, running: Arc<AtomicBool>) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name: Vec<u16> = "VeynticSubtitleOverlayClass\0".encode_utf16().collect();

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (x, y, edit_mode) = shared
            .lock()
            .map(|g| (g.position.0, g.position.1, g.edit_mode))
            .unwrap_or_else(|_| {
                let pos = default_overlay_position();
                (pos.0, pos.1, false)
            });

        // 依初始 edit_mode 決定是否掛載 WS_EX_TRANSPARENT，避免在視窗建立前開啟調整模式卻失效
        let ex_style = if edit_mode {
            WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW
        } else {
            WS_EX_NOACTIVATE
                | WS_EX_TOPMOST
                | WS_EX_LAYERED
                | WS_EX_TOOLWINDOW
                | WS_EX_TRANSPARENT
        };

        let shared_ptr = Arc::into_raw(Arc::clone(&shared)) as *const std::ffi::c_void;
        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            OVERLAY_WIDTH,
            OVERLAY_HEIGHT,
            None,
            None,
            Some(hinstance.into()),
            Some(shared_ptr),
        ) else {
            let _ = Arc::from_raw(shared_ptr as *const Mutex<OverlayShared>);
            return;
        };

        // 將 shared 指標存於 GWLP_USERDATA 供視窗訊息回呼存取
        SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            shared_ptr as isize,
        );
        let latest_edit_mode = if let Ok(mut g) = shared.lock() {
            g.hwnd_raw = hwnd.0 as isize;
            g.edit_mode
        } else {
            edit_mode
        };
        if latest_edit_mode != edit_mode {
            let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if latest_edit_mode {
                ex &= !(WS_EX_TRANSPARENT.0 as isize);
            } else {
                ex |= WS_EX_TRANSPARENT.0 as isize;
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        }

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(Some(hwnd), TIMER_FADE_ID, 50, None);
        render_overlay_surface(hwnd, &shared);

        let mut msg = MSG::default();
        while running.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    running.store(false, Ordering::Relaxed);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !running.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(16));
        }

        let _ = KillTimer(Some(hwnd), TIMER_FADE_ID);
        let _ = DestroyWindow(hwnd);
        if let Ok(mut g) = shared.lock() {
            g.hwnd_raw = 0;
        }
        let _ = Arc::from_raw(shared_ptr as *const Mutex<OverlayShared>);
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let user_ptr = GetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    );

    match msg {
        WM_APP_REFRESH | WM_TIMER => {
            if user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                render_overlay_surface_ref(hwnd, shared);
            }
            LRESULT(0)
        }
        WM_APP_SET_EDIT => {
            let edit = wparam.0 != 0;
            let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if edit {
                ex &= !(WS_EX_TRANSPARENT.0 as isize);
            } else {
                ex |= WS_EX_TRANSPARENT.0 as isize;
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                render_overlay_surface_ref(hwnd, shared);
            }
            LRESULT(0)
        }
        WM_APP_RESET_POS => {
            if user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                if let Ok(g) = shared.lock() {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        g.position.0,
                        g.position.1,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // 調整位置模式下，拖曳字幕條本身即可自由移動視窗
            let _ = ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() && user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                let cb = if let Ok(mut g) = shared.lock() {
                    g.position = (rect.left, rect.top);
                    g.on_position_changed.clone()
                } else {
                    None
                };
                // 釋放 shared 鎖後再通知外部座標回呼，徹底根除 AB-BA 死鎖
                if let Some(cb) = cb {
                    cb(rect.left, rect.top);
                }
            }
            LRESULT(0)
        }
        WM_APP_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                if let Ok(mut g) = shared.lock() {
                    g.last_render_key = None;
                }
                render_overlay_surface_ref(hwnd, shared);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if user_ptr != 0 {
                let shared = &*(user_ptr as *const Mutex<OverlayShared>);
                if let Ok(mut g) = shared.lock() {
                    g.hwnd_raw = 0;
                }
            }
            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn render_overlay_surface(hwnd: HWND, shared: &Arc<Mutex<OverlayShared>>) {
    render_overlay_surface_ref(hwnd, shared.as_ref());
}

unsafe fn render_overlay_surface_ref(hwnd: HWND, shared: &Mutex<OverlayShared>) {
    let dpi = query_window_dpi(hwnd);
    let scale = dpi as f32 / 96.0;
    let ov_w = ((OVERLAY_WIDTH as f32) * scale).round() as i32;
    let ov_h = ((OVERLAY_HEIGHT as f32) * scale).round() as i32;
    let radius = ((18.0f32) * scale).round() as i32;
    let pad_x = ((24.0f32) * scale).round() as i32;

    let (source, translated, status_text, is_error, edit_mode, alpha_f, font_size, bg_opacity, show_original) = {
        let Ok(mut g) = shared.lock() else {
            return;
        };
        let opened_elapsed = g.opened_at.elapsed().as_secs_f32();
        let voice_elapsed = g.last_voice.elapsed().as_secs_f32();
        let status_visible = !g.status_text.trim().is_empty();
        let alpha = compute_overlay_alpha(
            g.edit_mode,
            g.is_error,
            g.has_received_voice,
            status_visible,
            opened_elapsed,
            voice_elapsed,
        );
        let alpha_u8 = (alpha * 255.0).round() as u8;
        let key = (
            g.source_text.clone(),
            g.translated_text.clone(),
            g.status_text.clone(),
            g.is_error,
            g.edit_mode,
            alpha_u8,
            ov_w,
            ov_h,
            g.font_size,
            g.bg_opacity,
            g.show_original,
        );
        // 內容、透明度與縮放尺寸皆未變動時直接略過重繪，消除靜止狀態 20 FPS DIB 重建耗電
        if g.last_render_key.as_ref() == Some(&key) {
            return;
        }
        g.last_render_key = Some(key);
        (
            g.source_text.clone(),
            g.translated_text.clone(),
            g.status_text.clone(),
            g.is_error,
            g.edit_mode,
            alpha,
            g.font_size,
            g.bg_opacity,
            g.show_original,
        )
    };

    let mem_dc = CreateCompatibleDC(None);
    if mem_dc.is_invalid() {
        return;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ov_w,
            biHeight: -ov_h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let Ok(dib): Result<HBITMAP, _> =
        CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
    else {
        let _ = DeleteDC(mem_dc);
        return;
    };
    if bits_ptr.is_null() {
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        return;
    }

    let old_bmp = SelectObject(mem_dc, dib.into());
    let pixels = std::slice::from_raw_parts_mut(
        bits_ptr as *mut u32,
        (ov_w * ov_h) as usize,
    );
    pixels.fill(0);

    if alpha_f > 0.01 {
        draw_rounded_glass_box(pixels, ov_w, ov_h, radius, edit_mode, is_error, bg_opacity);

        let (src_line, trans_line, trans_color) = if is_error {
            (
                "Gemini Live 即時字幕",
                status_text.trim(),
                0x008080FFu32, // BGR 柔和警示紅
            )
        } else if edit_mode && source.trim().is_empty() && translated.trim().is_empty() {
            (
                "調整位置模式：拖曳此字幕條至理想位置",
                "完成後請於主面板關閉「調整位置」即可恢復滑鼠穿透",
                0x00FFFFFFu32,
            )
        } else if source.trim().is_empty() && translated.trim().is_empty() {
            let main_msg = if status_text.trim().is_empty() {
                "正在準備即時翻譯…"
            } else {
                status_text.trim()
            };
            ("Gemini Live 即時雙語字幕", main_msg, 0x00FFFFFFu32)
        } else {
            (source.trim(), translated.trim(), 0x00FFFFFFu32)
        };

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let trans_h = (font_size.clamp(16, 36) as f32 * scale).round() as i32;
        let src_h = ((font_size.clamp(16, 36) as f32 * 0.78).max(13.0) * scale).round() as i32;
        let render_src = show_original || is_error || edit_mode;
        if render_src {
            draw_text_line(
                mem_dc,
                src_line,
                src_h,
                FW_MEDIUM.0 as i32,
                0x00CBD5E1, // BGR 淡灰藍原文
                RECT {
                    left: pad_x,
                    top: (12.0 * scale).round() as i32,
                    right: ov_w - pad_x,
                    bottom: (42.0 * scale).round() as i32,
                },
            );
            draw_text_line(
                mem_dc,
                trans_line,
                trans_h,
                FW_SEMIBOLD.0 as i32,
                trans_color,
                RECT {
                    left: pad_x,
                    top: (44.0 * scale).round() as i32,
                    right: ov_w - pad_x,
                    bottom: ov_h - (12.0 * scale).round() as i32,
                },
            );
        } else {
            draw_text_line(
                mem_dc,
                trans_line,
                trans_h,
                FW_SEMIBOLD.0 as i32,
                trans_color,
                RECT {
                    left: pad_x,
                    top: (14.0 * scale).round() as i32,
                    right: ov_w - pad_x,
                    bottom: ov_h - (14.0 * scale).round() as i32,
                },
            );
        }

        // 修正 GDI DrawTextW 繪製出的文字像素 alpha（GDI 寫出 alpha=0，需補回非零透明度）
        fix_text_alpha(pixels);
    }

    let size = SIZE {
        cx: ov_w,
        cy: ov_h,
    };
    let src_pt = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: (alpha_f * 255.0).round() as u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    let _ = UpdateLayeredWindow(
        hwnd,
        None,
        None,
        Some(&size),
        Some(mem_dc),
        Some(&src_pt),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(dib.into());
    let _ = DeleteDC(mem_dc);
}

fn draw_rounded_glass_box(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    radius: i32,
    edit_mode: bool,
    is_error: bool,
    bg_opacity: u8,
) {
    let r = radius as f32;
    let bg_a = bg_opacity.clamp(80, 245) as u32;
    let bg_r = (14 * bg_a) / 255;
    let bg_g = (18 * bg_a) / 255;
    let bg_b = (28 * bg_a) / 255;
    let bg_px = (bg_a << 24) | (bg_r << 16) | (bg_g << 8) | bg_b;

    let border_px = if is_error {
        let a = 240u32;
        (a << 24) | (((248 * a) / 255) << 16) | (((113 * a) / 255) << 8) | ((113 * a) / 255)
    } else if edit_mode {
        // 調整位置模式顯示亮藍外框
        let a = 240u32;
        (a << 24) | (((56 * a) / 255) << 16) | (((189 * a) / 255) << 8) | ((248 * a) / 255)
    } else {
        let a = 115u32;
        (a << 24) | (((255 * a) / 255) << 16) | (((255 * a) / 255) << 8) | ((255 * a) / 255)
    };

    for y in 0..h {
        for x in 0..w {
            let dx = if x < radius {
                r - x as f32
            } else if x >= w - radius {
                (x - (w - radius - 1)) as f32
            } else {
                0.0
            };
            let dy = if y < radius {
                r - y as f32
            } else if y >= h - radius {
                (y - (h - radius - 1)) as f32
            } else {
                0.0
            };
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= r {
                let is_border = dist >= r - 1.4 || x == 0 || y == 0 || x == w - 1 || y == h - 1;
                pixels[(y * w + x) as usize] = if is_border { border_px } else { bg_px };
            }
        }
    }
}

unsafe fn draw_text_line(hdc: HDC, text: &str, height: i32, weight: i32, color_bgr: u32, mut rect: RECT) {
    if text.is_empty() {
        return;
    }
    let font_face: Vec<u16> = "Microsoft JhengHei UI\0".encode_utf16().collect();
    let font = CreateFontW(
        -height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        FONT_CHARSET(0),
        FONT_OUTPUT_PRECISION(0),
        FONT_CLIP_PRECISION(0),
        CLEARTYPE_QUALITY,
        0,
        PCWSTR(font_face.as_ptr()),
    );
    let old = SelectObject(hdc, font.into());
    SetTextColor(hdc, COLORREF(color_bgr));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut wide,
        &mut rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(hdc, old);
    let _ = DeleteObject(font.into());
}

fn fix_text_alpha(pixels: &mut [u32]) {
    for px in pixels.iter_mut() {
        let a = (*px >> 24) & 0xFF;
        if a == 0 && (*px & 0x00FF_FFFF) != 0 {
            *px |= 0xFF00_0000;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_overlay_is_visible_and_fades_only_after_voice_idle() {
        // 剛開啟且尚未收到語音時：強制 alpha = 1.0
        assert_eq!(compute_overlay_alpha(false, false, false, true, 0.0, 0.0), 1.0);
        assert_eq!(compute_overlay_alpha(false, false, false, true, 30.0, 30.0), 1.0);
        // 錯誤狀態與調整位置模式永遠為 1.0
        assert_eq!(compute_overlay_alpha(false, true, true, false, 60.0, 60.0), 1.0);
        assert_eq!(compute_overlay_alpha(true, false, true, false, 60.0, 60.0), 1.0);
        // 收到語音後 10 秒內維持 1.0，超過 11.5 秒淡出至 0.0
        assert_eq!(compute_overlay_alpha(false, false, true, false, 20.0, 5.0), 1.0);
        let mid = compute_overlay_alpha(false, false, true, false, 20.0, 10.75);
        assert!(mid > 0.3 && mid < 0.7);
        assert_eq!(compute_overlay_alpha(false, false, true, false, 20.0, 12.0), 0.0);
    }

    #[test]
    fn overlay_position_stays_inside_workarea_and_box_pixels_are_opaque() {
        let (dx, dy) = compute_default_overlay_pos(0, 0, 1920, 1032);
        assert_eq!(dx, (1920 - OVERLAY_WIDTH) / 2);
        assert!(dy >= 0 && dy + OVERLAY_HEIGHT <= 1032);

        // 模擬外接螢幕拔除後的超界座標夾緊
        let (cx, cy) = clamp_pos_to_workarea(5000, -200, 0, 0, 1920, 1032);
        assert_eq!(cx, 1920 - OVERLAY_WIDTH);
        assert_eq!(cy, 0);

        let mut pixels = vec![0u32; (OVERLAY_WIDTH * OVERLAY_HEIGHT) as usize];
        draw_rounded_glass_box(&mut pixels, OVERLAY_WIDTH, OVERLAY_HEIGHT, 18, false, false, 205);
        let center = pixels[((OVERLAY_HEIGHT / 2) * OVERLAY_WIDTH + OVERLAY_WIDTH / 2) as usize];
        assert!(((center >> 24) & 0xFF) > 0);
    }
}
