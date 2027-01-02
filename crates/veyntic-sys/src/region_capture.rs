//! 共用全虛擬桌面螢幕框選擷取器（供 #9 截圖釘選與 #10 離線螢幕 OCR 共用）。
//! 單一背景執行緒執行訊息迴圈，絕不阻塞 UI 主執行緒；所有 GDI 資源皆嚴格配對釋放。

use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, FillRect, FrameRect, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TextOutW, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    LoadCursorW, PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow, TranslateMessage,
    IDC_CROSS, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// 框選完成後的原始桌面區域（top-down 32-bit BGRA，Alpha 強制 255）。
#[derive(Clone, Debug)]
pub struct CapturedRegion {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

struct CaptureCtx {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    full_bgra: Vec<u8>,
    mem_dc_raw: isize,
    dragging: bool,
    start: (i32, i32),
    cur: (i32, i32),
    result: Option<CapturedRegion>,
}

static ACTIVE_CTX: OnceLock<Mutex<Option<CaptureCtx>>> = OnceLock::new();
static REGISTERED: OnceLock<bool> = OnceLock::new();

fn ctx_slot() -> &'static Mutex<Option<CaptureCtx>> {
    ACTIVE_CTX.get_or_init(|| Mutex::new(None))
}

fn crop_bgra(full: &[u8], full_w: i32, x0: i32, y0: i32, w: i32, h: i32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        let src_off = (((y0 + row) * full_w + x0) * 4) as usize;
        let dst_off = (row * w * 4) as usize;
        let len = (w * 4) as usize;
        if src_off + len <= full.len() && dst_off + len <= out.len() {
            out[dst_off..dst_off + len].copy_from_slice(&full[src_off..src_off + len]);
            // 確保所有像素 Alpha 為 255（供 WinRT OCR 與 DWM 浮窗使用）
            for px in out[dst_off..dst_off + len].chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
    }
    out
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            if let Ok(mut g) = ctx_slot().lock() {
                if let Some(c) = g.as_mut() {
                    c.dragging = true;
                    c.start = (x, y);
                    c.cur = (x, y);
                }
            }
            let _ = SetCapture(hwnd);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            let mut redraw = false;
            if let Ok(mut g) = ctx_slot().lock() {
                if let Some(c) = g.as_mut() {
                    if c.dragging {
                        c.cur = (x, y);
                        redraw = true;
                    }
                }
            }
            if redraw {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            if let Ok(mut g) = ctx_slot().lock() {
                if let Some(c) = g.as_mut() {
                    if c.dragging {
                        c.dragging = false;
                        let x0 = c.start.0.min(x).clamp(0, c.vw);
                        let y0 = c.start.1.min(y).clamp(0, c.vh);
                        let x1 = c.start.0.max(x).clamp(0, c.vw);
                        let y1 = c.start.1.max(y).clamp(0, c.vh);
                        let w = x1 - x0;
                        let h = y1 - y0;
                        if w >= 8 && h >= 8 {
                            let bgra = crop_bgra(&c.full_bgra, c.vw, x0, y0, w, h);
                            c.result = Some(CapturedRegion {
                                x: c.vx + x0,
                                y: c.vy + y0,
                                w,
                                h,
                                bgra,
                            });
                        }
                    }
                }
            }
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            if let Ok(g) = ctx_slot().lock() {
                if let Some(c) = g.as_ref() {
                    let back_dc = CreateCompatibleDC(Some(hdc));
                    let back_bmp = CreateCompatibleBitmap(hdc, c.vw, c.vh);
                    let old_back = SelectObject(back_dc, back_bmp.into());
                    let src_dc = HDC(c.mem_dc_raw as *mut c_void);
                    let _ = BitBlt(back_dc, 0, 0, c.vw, c.vh, Some(src_dc), 0, 0, SRCCOPY);

                    // 繪製選區亮框與尺寸標籤
                    if c.dragging {
                        let x0 = c.start.0.min(c.cur.0);
                        let y0 = c.start.1.min(c.cur.1);
                        let x1 = c.start.0.max(c.cur.0);
                        let y1 = c.start.1.max(c.cur.1);
                        let border_brush = CreateSolidBrush(COLORREF(0x00FFAA33));
                        let sel_rc = RECT { left: x0, top: y0, right: x1, bottom: y1 };
                        let _ = FrameRect(back_dc, &sel_rc, border_brush);
                        let inner_rc = RECT {
                            left: x0 + 1,
                            top: y0 + 1,
                            right: (x1 - 1).max(x0 + 1),
                            bottom: (y1 - 1).max(y0 + 1),
                        };
                        let _ = FrameRect(back_dc, &inner_rc, border_brush);
                        let _ = DeleteObject(border_brush.into());

                        let dim_text = format!("{} × {} px（放開確認 / Esc 取消）", (x1 - x0).abs(), (y1 - y0).abs());
                        let tag_bg = CreateSolidBrush(COLORREF(0x00222222));
                        let tag_y = if y0 > 26 { y0 - 24 } else { y1 + 4 };
                        let tag_rc = RECT { left: x0, top: tag_y, right: x0 + 230, bottom: tag_y + 22 };
                        let _ = FillRect(back_dc, &tag_rc, tag_bg);
                        let _ = DeleteObject(tag_bg.into());
                        let _ = SetBkMode(back_dc, TRANSPARENT);
                        let _ = SetTextColor(back_dc, COLORREF(0x00FFFFFF));
                        let wide: Vec<u16> = dim_text.encode_utf16().collect();
                        let _ = TextOutW(back_dc, x0 + 6, tag_y + 3, &wide);
                    } else {
                        let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FFAA33));
                        let old_p = SelectObject(back_dc, pen.into());
                        let _ = SelectObject(back_dc, old_p);
                        let _ = DeleteObject(pen.into());
                        let hint = "左鍵拖曳框選區域｜Esc 或右鍵取消";
                        let tag_bg = CreateSolidBrush(COLORREF(0x00222222));
                        let tag_rc = RECT { left: 24, top: 24, right: 300, bottom: 52 };
                        let _ = FillRect(back_dc, &tag_rc, tag_bg);
                        let _ = DeleteObject(tag_bg.into());
                        let _ = SetBkMode(back_dc, TRANSPARENT);
                        let _ = SetTextColor(back_dc, COLORREF(0x00FFFFFF));
                        let wide: Vec<u16> = hint.encode_utf16().collect();
                        let _ = TextOutW(back_dc, 34, 30, &wide);
                    }

                    let _ = BitBlt(hdc, 0, 0, c.vw, c.vh, Some(back_dc), 0, 0, SRCCOPY);
                    let _ = SelectObject(back_dc, old_back);
                    let _ = DeleteObject(back_bmp.into());
                    let _ = DeleteDC(back_dc);
                }
            }
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 在獨立背景執行緒開啟全螢幕框選遮罩，完成後回傳 `Option<CapturedRegion>`（不阻塞呼叫端）。
pub fn capture_region_async<F>(on_done: F)
where
    F: FnOnce(Option<CapturedRegion>) + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("veyntic-region-cap".into()).spawn(move || {
        let res = capture_region_blocking();
        let _ = tx.send(res);
    });
    let _ = std::thread::Builder::new().name("veyntic-region-cb".into()).spawn(move || {
        let res = rx.recv().ok().flatten();
        on_done(res);
    });
}

/// 阻塞式全螢幕框選擷取（僅可在背景執行緒呼叫）。
pub fn capture_region_blocking() -> Option<CapturedRegion> {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return None;
        }

        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vw,
                biHeight: -vh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(mem_bmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        };
        let old_bmp = SelectObject(mem_dc, mem_bmp.into());
        let _ = BitBlt(mem_dc, 0, 0, vw, vh, Some(screen_dc), vx, vy, SRCCOPY);
        let _ = ReleaseDC(None, screen_dc);

        let byte_len = (vw as usize) * (vh as usize) * 4;
        let full_bgra = if !bits.is_null() {
            std::slice::from_raw_parts(bits as *const u8, byte_len).to_vec()
        } else {
            let _ = SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(mem_bmp.into());
            let _ = DeleteDC(mem_dc);
            return None;
        };

        let hinst = GetModuleHandleW(None).ok()?;
        let class_name = w!("VeynticRegionCapture");
        REGISTERED.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc) != 0
        });

        {
            let Ok(mut g) = ctx_slot().lock() else {
                let _ = SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp.into());
                let _ = DeleteDC(mem_dc);
                return None;
            };
            *g = Some(CaptureCtx {
                vx,
                vy,
                vw,
                vh,
                full_bgra,
                mem_dc_raw: mem_dc.0 as isize,
                dragging: false,
                start: (0, 0),
                cur: (0, 0),
                result: None,
            });
        }

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!(""),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst.into()),
            None,
        );
        if let Ok(h) = hwnd {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let taken = ctx_slot().lock().ok().and_then(|mut g| g.take());
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp.into());
        let _ = DeleteDC(mem_dc);
        taken.and_then(|c| c.result)
    }
}
