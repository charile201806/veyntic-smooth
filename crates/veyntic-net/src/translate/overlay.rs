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
    SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, HTCAPTION, HWND_TOPMOST, MSG,
    PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_NCLBUTTONDOWN,
    WM_TIMER, WM_USER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const OVERLAY_WIDTH: i32 = 760;
const OVERLAY_HEIGHT: i32 = 96;
const FADE_IDLE_SECS: f32 = 6.0;
const FADE_DURATION_SECS: f32 = 1.2;
const TIMER_FADE_ID: usize = 1;
const WM_APP_REFRESH: u32 = WM_USER + 41;
const WM_APP_CLOSE: u32 = WM_USER + 42;
const WM_APP_SET_EDIT: u32 = WM_USER + 43;
const WM_APP_RESET_POS: u32 = WM_USER + 44;

struct OverlayShared {
    source_text: String,
    translated_text: String,
    last_voice: Instant,
    edit_mode: bool,
    position: (i32, i32),
    on_position_changed: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    hwnd_raw: isize,
}

/// 雙語懸浮字幕視窗控制器（Drop 時自動關閉視窗並回收背景執行緒）
pub struct SubtitleOverlay {
    shared: Arc<Mutex<OverlayShared>>,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl SubtitleOverlay {
    /// 啟動原生雙語懸浮字幕視窗（`initial_pos` 為 `None` 時自動置於主螢幕底部中央）
    pub fn start(
        initial_pos: Option<(i32, i32)>,
        on_position_changed: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    ) -> Self {
        let default_pos = default_overlay_position();
        let pos = initial_pos.unwrap_or(default_pos);
        let shared = Arc::new(Mutex::new(OverlayShared {
            source_text: String::new(),
            translated_text: String::new(),
            last_voice: Instant::now() - Duration::from_secs(10),
            edit_mode: false,
            position: pos,
            on_position_changed,
            hwnd_raw: 0,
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
            handle,
        }
    }

    /// 更新雙語字幕內容並立即淡入重繪
    pub fn update_text(&self, source: &str, translated: &str) {
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.source_text = source.to_string();
            g.translated_text = translated.to_string();
            g.last_voice = Instant::now();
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

    /// 重置懸浮字幕條位置至主螢幕底部中央
    pub fn reset_position(&self) {
        let pos = default_overlay_position();
        let hwnd_raw = if let Ok(mut g) = self.shared.lock() {
            g.position = pos;
            if let Some(ref cb) = g.on_position_changed {
                cb(pos.0, pos.1);
            }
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
    pub fn close(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Ok(g) = self.shared.lock() {
            post_msg(g.hwnd_raw, WM_APP_CLOSE, 0);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for SubtitleOverlay {
    fn drop(&mut self) {
        self.close();
    }
}

fn default_overlay_position() -> (i32, i32) {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(720);
        ((sw - OVERLAY_WIDTH) / 2, sh - OVERLAY_HEIGHT - 84)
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

        let (x, y) = shared
            .lock()
            .map(|g| g.position)
            .unwrap_or_else(|_| default_overlay_position());

        let ex_style = WS_EX_NOACTIVATE
            | WS_EX_TOPMOST
            | WS_EX_LAYERED
            | WS_EX_TOOLWINDOW
            | WS_EX_TRANSPARENT;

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
        if let Ok(mut g) = shared.lock() {
            g.hwnd_raw = hwnd.0 as isize;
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
                if let Ok(mut g) = shared.lock() {
                    g.position = (rect.left, rect.top);
                    if let Some(ref cb) = g.on_position_changed {
                        cb(rect.left, rect.top);
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn render_overlay_surface(hwnd: HWND, shared: &Arc<Mutex<OverlayShared>>) {
    render_overlay_surface_ref(hwnd, shared.as_ref());
}

unsafe fn render_overlay_surface_ref(hwnd: HWND, shared: &Mutex<OverlayShared>) {
    let (source, translated, edit_mode, alpha_f) = {
        let Ok(g) = shared.lock() else {
            return;
        };
        let elapsed = g.last_voice.elapsed().as_secs_f32();
        let has_content = !g.source_text.trim().is_empty() || !g.translated_text.trim().is_empty();
        let alpha = if g.edit_mode {
            1.0f32
        } else if !has_content || elapsed >= FADE_IDLE_SECS + FADE_DURATION_SECS {
            0.0f32
        } else if elapsed <= FADE_IDLE_SECS {
            1.0f32
        } else {
            1.0 - (elapsed - FADE_IDLE_SECS) / FADE_DURATION_SECS
        };
        (
            g.source_text.clone(),
            g.translated_text.clone(),
            g.edit_mode,
            alpha.clamp(0.0, 1.0),
        )
    };

    let mem_dc = CreateCompatibleDC(None);
    if mem_dc.is_invalid() {
        return;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: OVERLAY_WIDTH,
            biHeight: -OVERLAY_HEIGHT, // top-down DIB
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

    let old_bmp = SelectObject(mem_dc, dib.into());
    let pixels = std::slice::from_raw_parts_mut(
        bits_ptr as *mut u32,
        (OVERLAY_WIDTH * OVERLAY_HEIGHT) as usize,
    );
    pixels.fill(0);

    if alpha_f > 0.01 {
        draw_rounded_glass_box(pixels, OVERLAY_WIDTH, OVERLAY_HEIGHT, 18, edit_mode);

        let src_line = if edit_mode && source.trim().is_empty() {
            "調整位置模式：拖曳此字幕條至理想位置"
        } else {
            source.trim()
        };
        let trans_line = if edit_mode && translated.trim().is_empty() {
            "完成後請於主面板關閉「調整位置」即可恢復滑鼠穿透"
        } else {
            translated.trim()
        };

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        draw_text_line(
            mem_dc,
            src_line,
            18,
            FW_MEDIUM.0 as i32,
            0x00CBD5E1, // BGR 淡灰藍原文
            RECT {
                left: 24,
                top: 12,
                right: OVERLAY_WIDTH - 24,
                bottom: 42,
            },
        );
        draw_text_line(
            mem_dc,
            trans_line,
            24,
            FW_SEMIBOLD.0 as i32,
            0x00FFFFFF, // 清晰純白譯文
            RECT {
                left: 24,
                top: 44,
                right: OVERLAY_WIDTH - 24,
                bottom: OVERLAY_HEIGHT - 12,
            },
        );

        // 修正 GDI DrawTextW 繪製出的文字像素 alpha（GDI 寫出 alpha=0，需補回非零透明度）
        fix_text_alpha(pixels);
    }

    let size = SIZE {
        cx: OVERLAY_WIDTH,
        cy: OVERLAY_HEIGHT,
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

fn draw_rounded_glass_box(pixels: &mut [u32], w: i32, h: i32, radius: i32, edit_mode: bool) {
    let r = radius as f32;
    let bg_a = 212u32;
    let bg_r = (14 * bg_a) / 255;
    let bg_g = (18 * bg_a) / 255;
    let bg_b = (28 * bg_a) / 255;
    let bg_px = (bg_a << 24) | (bg_r << 16) | (bg_g << 8) | bg_b;

    let border_px = if edit_mode {
        // 調整位置模式顯示亮藍外框
        let a = 240u32;
        (a << 24) | (((56 * a) / 255) << 16) | (((189 * a) / 255) << 8) | ((248 * a) / 255)
    } else {
        let a = 90u32;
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
