//! #9 截圖釘選桌面浮窗（Screen Pin）。
//! 獨立置頂無邊框分層視窗：左鍵拖曳移動、滾輪縮放（25%～400%）、Ctrl+滾輪調透明度、雙擊／右鍵／Esc 關閉。

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject,
    EndPaint, FrameRect, SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, IDC_SIZEALL, LWA_ALPHA,
    MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WM_NCRBUTTONUP, WM_PAINT, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, HTCAPTION,
};

struct PinState {
    orig_w: i32,
    orig_h: i32,
    scale: f32,
    alpha: u8,
    bgra: Vec<u8>,
}

static PINS: OnceLock<Mutex<HashMap<isize, PinState>>> = OnceLock::new();
static NEXT_ID: AtomicIsize = AtomicIsize::new(1);
static REGISTERED: OnceLock<bool> = OnceLock::new();

fn pins() -> &'static Mutex<HashMap<isize, PinState>> {
    PINS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "system" fn pin_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_NCHITTEST => {
            // 允許任意區域左鍵拖曳視窗
            LRESULT(HTCAPTION as isize)
        }
        WM_NCLBUTTONDBLCLK | WM_NCRBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONUP | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = ReleaseCapture();
            let _ = SetCapture(hwnd);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if let Ok(mut map) = pins().lock() {
                if let Some(st) = map.get_mut(&key) {
                    if ctrl {
                        let next = (st.alpha as i32 + if delta > 0 { 15 } else { -15 }).clamp(76, 255) as u8;
                        st.alpha = next;
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), next, LWA_ALPHA);
                    } else {
                        let next = (st.scale + if delta > 0 { 0.1 } else { -0.1 }).clamp(0.25, 4.0);
                        st.scale = next;
                        let nw = ((st.orig_w as f32 * next).round() as i32).max(40);
                        let nh = ((st.orig_h as f32 * next).round() as i32).max(40);
                        let _ = SetWindowPos(hwnd, None, 0, 0, nw, nh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let dw = (rc.right - rc.left).max(1);
            let dh = (rc.bottom - rc.top).max(1);
            if let Ok(map) = pins().lock() {
                if let Some(st) = map.get(&key) {
                    let mem_dc = CreateCompatibleDC(Some(hdc));
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: st.orig_w,
                            biHeight: -st.orig_h,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut bits: *mut c_void = std::ptr::null_mut();
                    if let Ok(bmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                        if !bits.is_null() {
                            std::ptr::copy_nonoverlapping(
                                st.bgra.as_ptr(),
                                bits as *mut u8,
                                st.bgra.len().min((st.orig_w * st.orig_h * 4) as usize),
                            );
                        }
                        let old = SelectObject(mem_dc, bmp.into());
                        let _ = SetStretchBltMode(hdc, HALFTONE);
                        let _ = StretchBlt(hdc, 0, 0, dw, dh, Some(mem_dc), 0, 0, st.orig_w, st.orig_h, SRCCOPY);
                        let _ = SelectObject(mem_dc, old);
                        let _ = DeleteObject(bmp.into());
                    }
                    let _ = DeleteDC(mem_dc);
                }
            }
            let border = CreateSolidBrush(COLORREF(0x00FFAA44));
            let _ = FrameRect(hdc, &rc, border);
            let _ = DeleteObject(border.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut map) = pins().lock() {
                map.remove(&key);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 將 BGRA 截圖釘選為置頂可拖曳／縮放的桌面浮窗。
pub fn pin_bgra(x: i32, y: i32, w: i32, h: i32, bgra: Vec<u8>) -> Result<(), String> {
    if w <= 0 || h <= 0 || bgra.len() < (w * h * 4) as usize {
        return Err("截圖資料無效".into());
    }
    let _id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("veyntic-screen-pin".into())
        .spawn(move || unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else { return };
            let class_name = w!("VeynticScreenPin");
            REGISTERED.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(pin_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassW(&wc) != 0
            });
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class_name,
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
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            if let Ok(mut map) = pins().lock() {
                map.insert(
                    hwnd.0 as isize,
                    PinState {
                        orig_w: w,
                        orig_h: h,
                        scale: 1.0,
                        alpha: 255,
                        bgra,
                    },
                );
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .map_err(|e| format!("建立釘選浮窗執行緒失敗：{e}"))?;
    Ok(())
}

/// #38 將純 Rust QR Code 矩陣渲染為白底黑碼 260×260 置頂浮窗（含 4 格靜區）。
pub fn pin_qr_code(size: usize, modules: &[bool]) -> Result<(), String> {
    if size == 0 || modules.len() < size * size {
        return Err("QR Code 矩陣資料無效".into());
    }
    let quiet = 4usize;
    let total_mods = size + quiet * 2;
    let cell = (260usize / total_mods).max(3);
    let dim = (total_mods * cell) as i32;
    let mut bgra = vec![0xFFu8; (dim * dim * 4) as usize];
    for my in 0..size {
        for mx in 0..size {
            if modules[my * size + mx] {
                let px0 = (mx + quiet) * cell;
                let py0 = (my + quiet) * cell;
                for dy in 0..cell {
                    for dx in 0..cell {
                        let idx = ((py0 + dy) * (dim as usize) + (px0 + dx)) * 4;
                        bgra[idx] = 0x11;
                        bgra[idx + 1] = 0x11;
                        bgra[idx + 2] = 0x11;
                        bgra[idx + 3] = 0xFF;
                    }
                }
            }
        }
    }
    let x = ((unsafe { GetSystemMetrics(SM_CXSCREEN) }) - dim) / 2;
    let y = ((unsafe { GetSystemMetrics(SM_CYSCREEN) }) - dim) / 2;
    pin_bgra(x.max(40), y.max(40), dim, dim, bgra)
}

/// 關閉所有目前開啟中的截圖釘選浮窗（結束／崩潰安全保護）。
pub fn close_all_pins() {
    let handles: Vec<isize> = pins().lock().map(|m| m.keys().copied().collect()).unwrap_or_default();
    for h in handles {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}
