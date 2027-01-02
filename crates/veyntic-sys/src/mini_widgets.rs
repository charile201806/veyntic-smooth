//! #21 迷你專輯封面浮窗、#23 麥克風靜音紅點浮窗、#25 簡報倒數計時角標。
//! 全部採用按需建立分層置頂視窗（`visible=false` 即銷毀並回收執行緒，零常駐耗電）。

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FW_BOLD, HBITMAP,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW,
    ShowWindow, TranslateMessage, UpdateLayeredWindow, HTCAPTION, IDC_ARROW, SM_CXSCREEN, SW_SHOW,
    ULW_ALPHA, WM_CLOSE, WM_DESTROY, WM_LBUTTONDOWN, WM_NCLBUTTONDOWN, WM_RBUTTONUP, WM_USER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MINI_REFRESH: u32 = WM_USER + 71;

#[derive(Clone)]
struct MicData {
    hwnd: isize,
    muted: bool,
    on_toggle: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Clone)]
struct TimerData {
    hwnd: isize,
    secs: u64,
    label: String,
}

#[derive(Clone)]
struct MediaData {
    hwnd: isize,
    title: String,
    cover: Option<(u32, u32, Vec<u8>)>,
    on_toggle: Option<Arc<dyn Fn() + Send + Sync>>,
}

static MIC_STATE: OnceLock<Mutex<Option<MicData>>> = OnceLock::new();
static TIMER_STATE: OnceLock<Mutex<Option<TimerData>>> = OnceLock::new();
static MEDIA_STATE: OnceLock<Mutex<Option<MediaData>>> = OnceLock::new();
static REG_MIC: OnceLock<bool> = OnceLock::new();
static REG_TIMER: OnceLock<bool> = OnceLock::new();
static REG_MEDIA: OnceLock<bool> = OnceLock::new();

fn mic_slot() -> &'static Mutex<Option<MicData>> {
    MIC_STATE.get_or_init(|| Mutex::new(None))
}
fn timer_slot() -> &'static Mutex<Option<TimerData>> {
    TIMER_STATE.get_or_init(|| Mutex::new(None))
}
fn media_slot() -> &'static Mutex<Option<MediaData>> {
    MEDIA_STATE.get_or_init(|| Mutex::new(None))
}

unsafe fn draw_rounded_rect(px: &mut [u32], w: i32, h: i32, r: i32, argb_bg: u32, argb_border: u32) {
    let rf = r as f32;
    for y in 0..h {
        for x in 0..w {
            let dx = if x < r { rf - x as f32 } else if x >= w - r { (x - (w - r - 1)) as f32 } else { 0.0 };
            let dy = if y < r { rf - y as f32 } else if y >= h - r { (y - (h - r - 1)) as f32 } else { 0.0 };
            let d = (dx * dx + dy * dy).sqrt();
            if d <= rf {
                let border = d >= rf - 1.3 || x == 0 || y == 0 || x == w - 1 || y == h - 1;
                px[(y * w + x) as usize] = if border { argb_border } else { argb_bg };
            }
        }
    }
}

unsafe fn draw_circle(px: &mut [u32], w: i32, h: i32, cx: f32, cy: f32, r: f32, argb: u32) {
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            if dx * dx + dy * dy <= r * r {
                px[(y * w + x) as usize] = argb;
            }
        }
    }
}

unsafe fn premul(a: u32, r: u32, g: u32, b: u32) -> u32 {
    (a << 24) | (((r * a) / 255) << 16) | (((g * a) / 255) << 8) | ((b * a) / 255)
}

unsafe fn push_surface(hwnd: HWND, w: i32, h: i32, draw: impl FnOnce(windows::Win32::Graphics::Gdi::HDC, &mut [u32])) {
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let Ok(dib): Result<HBITMAP, _> = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut ptr, None, 0) else {
        let _ = DeleteDC(dc);
        return;
    };
    if ptr.is_null() {
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
        return;
    }
    let old = SelectObject(dc, dib.into());
    let px = std::slice::from_raw_parts_mut(ptr as *mut u32, (w * h) as usize);
    px.fill(0);
    draw(dc, px);
    let sz = SIZE { cx: w, cy: h };
    let pt = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(hwnd, None, None, Some(&sz), Some(dc), Some(&pt), COLORREF(0), Some(&blend), ULW_ALPHA);
    SelectObject(dc, old);
    let _ = DeleteObject(dib.into());
    let _ = DeleteDC(dc);
}

unsafe fn draw_center_text(dc: windows::Win32::Graphics::Gdi::HDC, px: &mut [u32], text: &str, h: i32, color_bgr: u32, rect: RECT) {
    let face: Vec<u16> = "Microsoft JhengHei UI\0".encode_utf16().collect();
    let font = CreateFontW(
        -h,
        0,
        0,
        0,
        FW_BOLD.0 as i32,
        0,
        0,
        0,
        windows::Win32::Graphics::Gdi::FONT_CHARSET(1),
        windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
        windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
        windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
        0,
        windows::core::PCWSTR(face.as_ptr()),
    );
    let old = SelectObject(dc, font.into());
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, COLORREF(color_bgr));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = rect;
    let _ = DrawTextW(dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    SelectObject(dc, old);
    let _ = DeleteObject(font.into());
    for p in px.iter_mut() {
        if (*p & 0x00FF_FFFF) != 0 && (*p >> 24) == 0 {
            *p |= 0xFF00_0000;
        }
    }
}

unsafe extern "system" fn mic_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MINI_REFRESH => {
            let muted = mic_slot().lock().ok().and_then(|g| g.as_ref().map(|d| d.muted)).unwrap_or(false);
            push_surface(hwnd, 40, 40, |_dc, px| {
                draw_circle(px, 40, 40, 19.5, 19.5, 19.0, premul(225, 18, 22, 32));
                let dot = if muted { premul(255, 100, 116, 139) } else { premul(255, 239, 68, 68) };
                draw_circle(px, 40, 40, 19.5, 19.5, 8.5, dot);
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut p0 = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p0);
            let _ = ReleaseCapture();
            let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            let mut p1 = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p1);
            if (p1.x - p0.x).abs() <= 3 && (p1.y - p0.y).abs() <= 3 {
                let cb = mic_slot().lock().ok().and_then(|g| g.as_ref().and_then(|d| d.on_toggle.clone()));
                if let Some(f) = cb {
                    f();
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut g) = mic_slot().lock() {
                *g = None;
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn timer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MINI_REFRESH => {
            let (secs, _label) = timer_slot()
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|d| (d.secs, d.label.clone())))
                .unwrap_or((0, String::new()));
            let bg = if secs <= 30 {
                premul(230, 127, 29, 29)
            } else if secs <= 120 {
                premul(225, 146, 64, 14)
            } else {
                premul(220, 15, 23, 42)
            };
            let mm = secs / 60;
            let ss = secs % 60;
            let txt = format!("{mm:02}:{ss:02}");
            push_surface(hwnd, 132, 44, |dc, px| {
                draw_rounded_rect(px, 132, 44, 14, bg, premul(140, 255, 255, 255));
                draw_center_text(dc, px, &txt, 22, 0x00FFFFFF, RECT { left: 4, top: 2, right: 128, bottom: 42 });
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = ReleaseCapture();
            let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut g) = timer_slot().lock() {
                *g = None;
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn media_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MINI_REFRESH => {
            let data = media_slot().lock().ok().and_then(|g| g.as_ref().map(|d| (d.title.clone(), d.cover.clone())));
            let (title, cover) = data.unwrap_or_default();
            push_surface(hwnd, 72, 72, |dc, px| {
                draw_rounded_rect(px, 72, 72, 16, premul(230, 30, 41, 59), premul(140, 255, 255, 255));
                if let Some((cw, ch, bytes)) = cover {
                    if cw > 0 && ch > 0 && bytes.len() >= (cw * ch * 4) as usize {
                        for dy in 4..68 {
                            for dx in 4..68 {
                                let sx = (((dx - 4) as u64) * (cw as u64) / 64).min((cw - 1) as u64) as usize;
                                let sy = (((dy - 4) as u64) * (ch as u64) / 64).min((ch - 1) as u64) as usize;
                                let i = (sy * cw as usize + sx) * 4;
                                let b = bytes[i] as u32;
                                let g = bytes[i + 1] as u32;
                                let r = bytes[i + 2] as u32;
                                px[(dy * 72 + dx) as usize] = premul(255, r, g, b);
                            }
                        }
                    }
                } else {
                    let glyph = if title.is_empty() { "♪" } else { "♫" };
                    draw_center_text(dc, px, glyph, 28, 0x00F8FAFC, RECT { left: 0, top: 0, right: 72, bottom: 72 });
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut p0 = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p0);
            let _ = ReleaseCapture();
            let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            let mut p1 = POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p1);
            if (p1.x - p0.x).abs() <= 3 && (p1.y - p0.y).abs() <= 3 {
                let cb = media_slot().lock().ok().and_then(|g| g.as_ref().and_then(|d| d.on_toggle.clone()));
                if let Some(f) = cb {
                    f();
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut g) = media_slot().lock() {
                *g = None;
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn spawn_mini(
    name: &'static str,
    reg: &'static OnceLock<bool>,
    class_name: &'static str,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    on_created: impl FnOnce(isize) + Send + 'static,
) {
    let _ = thread::Builder::new().name(name.into()).spawn(move || unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let cls_wide: Vec<u16> = class_name.encode_utf16().chain(Some(0)).collect();
        let cls_ptr = windows::core::PCWSTR(cls_wide.as_ptr());
        reg.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: cls_ptr,
                ..Default::default()
            };
            RegisterClassW(&wc) != 0
        });
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls_ptr,
            w!(""),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        on_created(hwnd.0 as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = PostMessageW(Some(hwnd), WM_MINI_REFRESH, WPARAM(0), LPARAM(0));
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// #23 顯示或關閉麥克風靜音紅點浮窗。
pub fn set_mic_indicator(visible: bool, muted: bool, on_toggle: Option<Arc<dyn Fn() + Send + Sync>>) {
    let existing = mic_slot().lock().ok().and_then(|mut g| {
        if !visible {
            return g.take().map(|d| (d.hwnd, false));
        }
        if let Some(d) = g.as_mut() {
            d.muted = muted;
            if on_toggle.is_some() {
                d.on_toggle = on_toggle.clone();
            }
            Some((d.hwnd, true))
        } else {
            None
        }
    });
    if let Some((h, keep)) = existing {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), if keep { WM_MINI_REFRESH } else { WM_CLOSE }, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if !visible {
        return;
    }
    if let Ok(mut g) = mic_slot().lock() {
        *g = Some(MicData { hwnd: 0, muted, on_toggle });
    }
    let sx = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    spawn_mini("veyntic-mic-dot", &REG_MIC, "VeynticMicDot", mic_proc, (sx - 64).max(20), 20, 40, 40, |h| {
        if let Ok(mut g) = mic_slot().lock() {
            if let Some(d) = g.as_mut() {
                d.hwnd = h;
            }
        }
    });
}

/// #25 顯示或更新簡報倒數計時浮動角標。
pub fn set_timer_corner(visible: bool, remaining_secs: u64, label: &str) {
    let existing = timer_slot().lock().ok().and_then(|mut g| {
        if !visible {
            return g.take().map(|d| (d.hwnd, false));
        }
        if let Some(d) = g.as_mut() {
            d.secs = remaining_secs;
            d.label = label.to_string();
            Some((d.hwnd, true))
        } else {
            None
        }
    });
    if let Some((h, keep)) = existing {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), if keep { WM_MINI_REFRESH } else { WM_CLOSE }, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if !visible {
        return;
    }
    if let Ok(mut g) = timer_slot().lock() {
        *g = Some(TimerData { hwnd: 0, secs: remaining_secs, label: label.to_string() });
    }
    let sx = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    spawn_mini("veyntic-timer-corner", &REG_TIMER, "VeynticTimerCorner", timer_proc, (sx - 156).max(20), 68, 132, 44, |h| {
        if let Ok(mut g) = timer_slot().lock() {
            if let Some(d) = g.as_mut() {
                d.hwnd = h;
            }
        }
    });
}

/// #21 顯示或更新迷你專輯封面懸浮角標。
pub fn set_mini_media(
    visible: bool,
    title: &str,
    cover: Option<(u32, u32, Vec<u8>)>,
    on_toggle: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let existing = media_slot().lock().ok().and_then(|mut g| {
        if !visible {
            return g.take().map(|d| (d.hwnd, false));
        }
        if let Some(d) = g.as_mut() {
            d.title = title.to_string();
            d.cover = cover.clone();
            if on_toggle.is_some() {
                d.on_toggle = on_toggle.clone();
            }
            Some((d.hwnd, true))
        } else {
            None
        }
    });
    if let Some((h, keep)) = existing {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), if keep { WM_MINI_REFRESH } else { WM_CLOSE }, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if !visible {
        return;
    }
    if let Ok(mut g) = media_slot().lock() {
        *g = Some(MediaData { hwnd: 0, title: title.to_string(), cover, on_toggle });
    }
    spawn_mini("veyntic-mini-media", &REG_MEDIA, "VeynticMiniMedia", media_proc, 24, 24, 72, 72, |h| {
        if let Ok(mut g) = media_slot().lock() {
            if let Some(d) = g.as_mut() {
                d.hwnd = h;
            }
        }
    });
}

/// 關閉全部迷你浮窗（程式退出與崩潰安全還原用）。
pub fn close_all_mini_widgets() {
    set_mic_indicator(false, false, None);
    set_timer_corner(false, 0, "");
    set_mini_media(false, "", None, None);
}
