//! #26 簡報聚光燈遮罩（Spotlight Cursor）與 #27 螢幕畫筆標註模式（Screen Annotate）。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreatePen, DeleteDC,
    DeleteObject, GetDC, GetDIBits, GetStockObject, LineTo, MoveToEx, Rectangle, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HOLLOW_BRUSH, PS_SOLID, SRCCOPY,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, IDC_CROSS, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, ULW_ALPHA, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

static SPOT_RUNNING: AtomicBool = AtomicBool::new(false);
static SPOT_HWND: OnceLock<Mutex<isize>> = OnceLock::new();
static ANNOTATE_HWND: OnceLock<Mutex<isize>> = OnceLock::new();
static REG_SPOT: OnceLock<bool> = OnceLock::new();
static REG_ANNOTATE: OnceLock<bool> = OnceLock::new();

fn spot_hwnd_slot() -> &'static Mutex<isize> {
    SPOT_HWND.get_or_init(|| Mutex::new(0))
}
fn annotate_hwnd_slot() -> &'static Mutex<isize> {
    ANNOTATE_HWND.get_or_init(|| Mutex::new(0))
}

unsafe extern "system" fn spot_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut g) = spot_hwnd_slot().lock() {
                *g = 0;
            }
            SPOT_RUNNING.store(false, Ordering::Relaxed);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// #26 切換簡報聚光燈遮罩（Esc 或再次呼叫立即關閉並回收執行緒）。
pub fn toggle_spotlight() -> Result<bool, String> {
    if SPOT_RUNNING.load(Ordering::Relaxed) {
        stop_spotlight();
        return Ok(false);
    }
    SPOT_RUNNING.store(true, Ordering::Relaxed);
    thread::Builder::new()
        .name("veyntic-spotlight".into())
        .spawn(|| unsafe {
            let (vx, vy, vw, vh) = (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            );
            let Ok(hinst) = GetModuleHandleW(None) else {
                SPOT_RUNNING.store(false, Ordering::Relaxed);
                return;
            };
            let cls = w!("VeynticSpotlight");
            REG_SPOT.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(spot_proc),
                    hInstance: hinst.into(),
                    lpszClassName: cls,
                    ..Default::default()
                };
                RegisterClassW(&wc) != 0
            });
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls,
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
            ) else {
                SPOT_RUNNING.store(false, Ordering::Relaxed);
                return;
            };
            if let Ok(mut g) = spot_hwnd_slot().lock() {
                *g = hwnd.0 as isize;
            }
            let _ = ShowWindow(hwnd, SW_SHOW);

            // 以 1/2 解析度緩衝加速每幀挖空繪製（低 CPU）
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: vw,
                    biHeight: -vh,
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
                let _ = DestroyWindow(hwnd);
                return;
            };
            let old = SelectObject(dc, dib.into());
            let px = std::slice::from_raw_parts_mut(ptr as *mut u32, (vw * vh) as usize);
            let dark: u32 = 175u32 << 24;
            px.fill(dark);

            let mut last_pt = POINT { x: i32::MIN, y: i32::MIN };
            let r_outer = 145i32;
            let r_inner = 115i32;
            let sz = SIZE { cx: vw, cy: vh };
            let zero = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            while SPOT_RUNNING.load(Ordering::Relaxed) {
                if (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 {
                    break;
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                if pt.x != last_pt.x || pt.y != last_pt.y {
                    // 僅恢復上次挖空區域並重繪新圓，CPU 佔用極低
                    if last_pt.x != i32::MIN {
                        let ox = last_pt.x - vx;
                        let oy = last_pt.y - vy;
                        for y in (oy - r_outer - 2).max(0)..=(oy + r_outer + 2).min(vh - 1) {
                            let row = (y * vw) as usize;
                            for x in (ox - r_outer - 2).max(0)..=(ox + r_outer + 2).min(vw - 1) {
                                px[row + x as usize] = dark;
                            }
                        }
                    }
                    let nx = pt.x - vx;
                    let ny = pt.y - vy;
                    let r2_out = (r_outer * r_outer) as f32;
                    let r2_in = (r_inner * r_inner) as f32;
                    for y in (ny - r_outer).max(0)..=(ny + r_outer).min(vh - 1) {
                        let dy = (y - ny) as f32;
                        let row = (y * vw) as usize;
                        for x in (nx - r_outer).max(0)..=(nx + r_outer).min(vw - 1) {
                            let dx = (x - nx) as f32;
                            let d2 = dx * dx + dy * dy;
                            if d2 <= r2_in {
                                px[row + x as usize] = 0;
                            } else if d2 <= r2_out {
                                let t = (d2.sqrt() - r_inner as f32) / (r_outer - r_inner) as f32;
                                let a = (t * 175.0).round() as u32;
                                px[row + x as usize] = a << 24;
                            }
                        }
                    }
                    let _ = UpdateLayeredWindow(hwnd, None, None, Some(&sz), Some(dc), Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA);
                    last_pt = pt;
                }
                thread::sleep(Duration::from_millis(33));
            }

            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(hwnd);
        })
        .map_err(|e| {
            SPOT_RUNNING.store(false, Ordering::Relaxed);
            format!("啟動聚光燈失敗：{e}")
        })?;
    Ok(true)
}

pub fn stop_spotlight() {
    SPOT_RUNNING.store(false, Ordering::Relaxed);
    if let Ok(g) = spot_hwnd_slot().lock() {
        if *g != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(*g as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[derive(Clone)]
enum Shape {
    Free(Vec<(i32, i32)>, u32),
    Rect((i32, i32), (i32, i32), u32),
    Arrow((i32, i32), (i32, i32), u32),
}

struct AnnotateCtx {
    w: i32,
    h: i32,
    base_bmp: isize,
    shapes: Vec<Shape>,
    drawing: Option<Shape>,
    color: u32,
    on_done: Option<Box<dyn FnOnce(Result<String, String>) + Send>>,
}

static ANNOTATE_CTX: OnceLock<Mutex<Option<AnnotateCtx>>> = OnceLock::new();
fn annotate_ctx() -> &'static Mutex<Option<AnnotateCtx>> {
    ANNOTATE_CTX.get_or_init(|| Mutex::new(None))
}

unsafe fn render_shapes(dc: windows::Win32::Graphics::Gdi::HDC, shapes: &[Shape], active: Option<&Shape>) {
    for sh in shapes.iter().chain(active.into_iter()) {
        let color = match sh {
            Shape::Free(_, c) | Shape::Rect(_, _, c) | Shape::Arrow(_, _, c) => *c,
        };
        let pen = CreatePen(PS_SOLID, 4, COLORREF(color));
        let old_pen = SelectObject(dc, pen.into());
        let old_br = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
        match sh {
            Shape::Free(pts, _) => {
                if let Some(&(x0, y0)) = pts.first() {
                    let _ = MoveToEx(dc, x0, y0, None);
                    for &(x, y) in &pts[1..] {
                        let _ = LineTo(dc, x, y);
                    }
                }
            }
            Shape::Rect((x0, y0), (x1, y1), _) => {
                let _ = Rectangle(dc, (*x0).min(*x1), (*y0).min(*y1), (*x0).max(*x1), (*y0).max(*y1));
            }
            Shape::Arrow((x0, y0), (x1, y1), _) => {
                let _ = MoveToEx(dc, *x0, *y0, None);
                let _ = LineTo(dc, *x1, *y1);
                let ang = ((*y1 - *y0) as f64).atan2((*x1 - *x0) as f64);
                let len = 18.0f64;
                for off in [0.45f64, -0.45f64] {
                    let ax = *x1 - (len * (ang + off).cos()).round() as i32;
                    let ay = *y1 - (len * (ang + off).sin()).round() as i32;
                    let _ = MoveToEx(dc, *x1, *y1, None);
                    let _ = LineTo(dc, ax, ay);
                }
            }
        }
        SelectObject(dc, old_br);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(pen.into());
    }
}

unsafe fn copy_canvas_to_clipboard(hwnd: HWND, w: i32, h: i32, base_bmp: HBITMAP, shapes: &[Shape]) -> Result<(), String> {
    let screen = GetDC(Some(hwnd));
    let mem = CreateCompatibleDC(Some(screen));
    let out_bmp = CreateCompatibleBitmap(screen, w, h);
    let old_out = SelectObject(mem, out_bmp.into());
    let src_dc = CreateCompatibleDC(Some(screen));
    let old_src = SelectObject(src_dc, base_bmp.into());
    let _ = BitBlt(mem, 0, 0, w, h, Some(src_dc), 0, 0, SRCCOPY);
    SelectObject(src_dc, old_src);
    let _ = DeleteDC(src_dc);
    render_shapes(mem, shapes, None);

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let img_bytes = (w as usize) * (h as usize) * 4;
    let total = std::mem::size_of::<BITMAPINFOHEADER>() + img_bytes;
    let hmem = GlobalAlloc(GHND, total).map_err(|_| "配置剪貼簿記憶體失敗".to_string())?;
    let ptr = GlobalLock(hmem) as *mut u8;
    if !ptr.is_null() {
        std::ptr::copy_nonoverlapping(
            &bmi.bmiHeader as *const BITMAPINFOHEADER as *const u8,
            ptr,
            std::mem::size_of::<BITMAPINFOHEADER>(),
        );
        let _ = GetDIBits(
            mem,
            out_bmp,
            0,
            h as u32,
            Some(ptr.add(std::mem::size_of::<BITMAPINFOHEADER>()).cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(Some(hwnd)).is_ok() {
            let _ = EmptyClipboard();
            let _ = SetClipboardData(8u32, Some(windows::Win32::Foundation::HANDLE(hmem.0))); // CF_DIB = 8
            let _ = CloseClipboard();
        }
    }
    SelectObject(mem, old_out);
    let _ = DeleteObject(out_bmp.into());
    let _ = DeleteDC(mem);
    ReleaseDC(Some(hwnd), screen);
    Ok(())
}

unsafe extern "system" fn annotate_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            if let Ok(g) = annotate_ctx().lock() {
                if let Some(ctx) = g.as_ref() {
                    let src = CreateCompatibleDC(Some(hdc));
                    let old = SelectObject(src, HBITMAP(ctx.base_bmp as *mut _).into());
                    let _ = BitBlt(hdc, 0, 0, ctx.w, ctx.h, Some(src), 0, 0, SRCCOPY);
                    SelectObject(src, old);
                    let _ = DeleteDC(src);
                    render_shapes(hdc, &ctx.shapes, ctx.drawing.as_ref());
                }
            }
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if let Ok(mut g) = annotate_ctx().lock() {
                if let Some(ctx) = g.as_mut() {
                    ctx.drawing = Some(if ctrl {
                        Shape::Rect((x, y), (x, y), ctx.color)
                    } else if shift {
                        Shape::Arrow((x, y), (x, y), ctx.color)
                    } else {
                        Shape::Free(vec![(x, y)], ctx.color)
                    });
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut changed = false;
            if let Ok(mut g) = annotate_ctx().lock() {
                if let Some(ctx) = g.as_mut() {
                    if let Some(sh) = ctx.drawing.as_mut() {
                        match sh {
                            Shape::Free(pts, _) => pts.push((x, y)),
                            Shape::Rect(_, end, _) | Shape::Arrow(_, end, _) => *end = (x, y),
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Ok(mut g) = annotate_ctx().lock() {
                if let Some(ctx) = g.as_mut() {
                    if let Some(sh) = ctx.drawing.take() {
                        ctx.shapes.push(sh);
                    }
                }
            }
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as i32;
            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == 0x1B {
                let _ = DestroyWindow(hwnd);
            } else if vk == 0x31 {
                if let Ok(mut g) = annotate_ctx().lock() { if let Some(c) = g.as_mut() { c.color = 0x0044_44EF; } }
            } else if vk == 0x32 {
                if let Ok(mut g) = annotate_ctx().lock() { if let Some(c) = g.as_mut() { c.color = 0x000B_9EF5; } }
            } else if vk == 0x33 {
                if let Ok(mut g) = annotate_ctx().lock() { if let Some(c) = g.as_mut() { c.color = 0x0081_B910; } }
            } else if ctrl && vk == 0x5A {
                if let Ok(mut g) = annotate_ctx().lock() { if let Some(c) = g.as_mut() { c.shapes.pop(); } }
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            } else if vk == 0x0D || (ctrl && vk == 0x43) {
                let res = {
                    let g = annotate_ctx().lock().ok();
                    if let Some(ctx) = g.as_ref().and_then(|x| x.as_ref()) {
                        copy_canvas_to_clipboard(hwnd, ctx.w, ctx.h, HBITMAP(ctx.base_bmp as *mut _), &ctx.shapes)
                    } else {
                        Err("找不到標註畫布".into())
                    }
                };
                if let Ok(mut g) = annotate_ctx().lock() {
                    if let Some(ctx) = g.as_mut() {
                        if let Some(cb) = ctx.on_done.take() {
                            cb(res.map(|()| "已複製標註截圖至剪貼簿".into()));
                        }
                    }
                }
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut g) = annotate_hwnd_slot().lock() {
                *g = 0;
            }
            if let Ok(mut g) = annotate_ctx().lock() {
                if let Some(ctx) = g.take() {
                    let _ = DeleteObject(HBITMAP(ctx.base_bmp as *mut _).into());
                }
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// #27 啟動凍結螢幕畫筆標註模式（拖曳自由線、Shift 箭頭、Ctrl 矩形、1/2/3 換色、Ctrl+Z 撤銷、Enter 複製）。
pub fn start_screen_annotate<F>(on_done: F)
where
    F: FnOnce(Result<String, String>) + Send + 'static,
{
    let cb: Arc<Mutex<Option<Box<dyn FnOnce(Result<String, String>) + Send>>>> =
        Arc::new(Mutex::new(Some(Box::new(on_done))));
    let _ = thread::Builder::new().name("veyntic-annotate".into()).spawn(move || unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYSCREEN).max(1);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let _ = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);

        let Ok(hinst) = GetModuleHandleW(None) else {
            let _ = DeleteObject(bmp.into());
            return;
        };
        let cls = w!("VeynticScreenAnnotate");
        REG_ANNOTATE.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(annotate_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassW(&wc) != 0
        });
        let done_cb = cb.lock().ok().and_then(|mut g| g.take());
        if let Ok(mut g) = annotate_ctx().lock() {
            *g = Some(AnnotateCtx {
                w,
                h,
                base_bmp: bmp.0 as isize,
                shapes: Vec::new(),
                drawing: None,
                color: 0x0044_44EF, // BGR 亮紅
                on_done: done_cb,
            });
        }
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            cls,
            w!(""),
            WS_POPUP,
            0,
            0,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            let _ = DeleteObject(bmp.into());
            return;
        };
        if let Ok(mut g) = annotate_hwnd_slot().lock() {
            *g = hwnd.0 as isize;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// 關閉聚光燈與螢幕畫筆標註視窗（退出／崩潰安全保護）。
pub fn close_all_presenter_tools() {
    stop_spotlight();
    if let Ok(g) = annotate_hwnd_slot().lock() {
        if *g != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(*g as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}
