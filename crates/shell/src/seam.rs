//! 螢幕底緣 2px 無縫遮色層：
//! 當 Windows 11 原生工作列處於 `ABS_AUTOHIDE` 時，Chromium／Electron 最大化視窗（如 Antigravity、Chrome、VS Code）
//! 會主動將最底部 2px 裁為非工作區，於淺色系統模式下呈現刺眼的 `#F3F3F3` 白線。
//! 本模組在「不更動 `ABS_AUTOHIDE`（絕不與 Explorer 互搶工作區）」的前提下，於有最大化視窗且非獨佔全螢幕時，
//! 取樣 `y = m.h - 3` 該條 1px 實際畫面像素並逐像素無縫延展填滿最底緣 2px（完全穿透滑鼠、不遮蓋工作列）。

use std::ptr::copy_nonoverlapping;
use std::time::{Duration, Instant};
use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 覆蓋高度（精準對應 Chromium `kAutoHideTaskbarThicknessPx = 2`）
const SEAM_HEIGHT: i32 = 2;
/// 一般輪詢重新取樣間隔，避免不必要的 GDI 取樣
const MIN_REFRESH: Duration = Duration::from_millis(250);

pub struct Seam {
    hwnd: isize,
    x: i32,
    y: i32,
    w: i32,
    visible: bool,
    last_row: Vec<u8>,
    last_at: Option<Instant>,
}

impl Seam {
    pub fn new(mon_x: i32, mon_y: i32, mon_w: i32, mon_h: i32) -> Option<Self> {
        if mon_w <= 0 || mon_h <= SEAM_HEIGHT + 2 {
            return None;
        }
        let y = mon_y + mon_h - SEAM_HEIGHT;
        let hwnd = unsafe {
            let hi = GetModuleHandleW(None).ok()?;
            let ex = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TOPMOST;
            let h = CreateWindowExW(
                ex,
                crate::win::CLASS,
                w!(""),
                WS_POPUP,
                mon_x,
                y,
                mon_w,
                SEAM_HEIGHT,
                None,
                None,
                Some(hi.into()),
                None,
            )
            .ok()?;
            let _ = SetPropW(h, w!("NonRudeHWND"), Some(HANDLE(1 as _)));
            let on = BOOL(1);
            let no_border: u32 = DWMWA_COLOR_NONE;
            let no_round: u32 = DWMWCP_DONOTROUND.0 as u32;
            let nc_disabled: u32 = DWMNCRP_DISABLED.0 as u32;
            let _ = DwmSetWindowAttribute(h, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
            let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &no_border as *const _ as _, 4);
            let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &no_round as *const _ as _, 4);
            let _ = DwmSetWindowAttribute(h, DWMWA_NCRENDERING_POLICY, &nc_disabled as *const _ as _, 4);
            h.0 as isize
        };
        Some(Self {
            hwnd,
            x: mon_x,
            y,
            w: mon_w,
            visible: false,
            last_row: Vec::new(),
            last_at: None,
        })
    }

    /// 隱藏遮色層（於全螢幕遊戲／影片或無最大化視窗時呼叫）。
    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            self.last_row.clear();
            crate::win::visible(self.hwnd, false);
        }
    }

    /// 將遮色層維持在指定視窗後方（支援 `BehindWindow` 非置頂退讓模式，絕不壓在例外軟體或工作列上方）。
    pub fn stack_below(&self, anchor: isize, behind_guest: bool) {
        if !self.visible {
            return;
        }
        unsafe {
            let h = HWND(self.hwnd as _);
            let anchor_vis = anchor != 0 && IsWindowVisible(HWND(anchor as _)).as_bool();
            if behind_guest {
                // Topmost 視窗不能直接排到 Non-topmost 視窗之後，需先降級為 HWND_NOTOPMOST
                let _ = SetWindowPos(
                    h,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
                if anchor_vis {
                    let _ = SetWindowPos(
                        h,
                        Some(HWND(anchor as _)),
                        self.x,
                        self.y,
                        self.w,
                        SEAM_HEIGHT,
                        SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
            } else {
                // Non-topmost 視窗傳入具體 topmost HWND 不會恢復 WS_EX_TOPMOST，須先重設 HWND_TOPMOST 再排至 anchor 下方
                let _ = SetWindowPos(
                    h,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
                let after = if anchor_vis { HWND(anchor as _) } else { HWND_TOPMOST };
                let _ = SetWindowPos(
                    h,
                    Some(after),
                    self.x,
                    self.y,
                    self.w,
                    SEAM_HEIGHT,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    /// 依目前螢幕狀態更新底緣 2px 遮色層。
    /// `anchor` 為 Veyntic `show` 或 `input` 視窗，確保遮色層一律位於工作列下方。
    pub fn sync(&mut self, active: bool, force: bool, anchor: isize, behind_guest: bool) {
        if !active {
            self.hide();
            return;
        }
        let now = Instant::now();
        if self.visible && !force && self.last_at.is_some_and(|t| now.duration_since(t) < MIN_REFRESH) {
            self.stack_below(anchor, behind_guest);
            return;
        }
        self.last_at = Some(now);

        let Some(row) = capture_row_bgra(self.x, self.y - 1, self.w) else {
            return;
        };
        if self.visible && self.last_row == row {
            // 即使像素未變仍同步 Z-order，避免工作列顯隱或切換退讓模式後被遮色層誤蓋
            self.stack_below(anchor, behind_guest);
            return;
        }
        if present_seam(HWND(self.hwnd as _), self.x, self.y, self.w, &row) {
            self.last_row = row;
            if !self.visible {
                self.visible = true;
                crate::win::visible(self.hwnd, true);
            }
            self.stack_below(anchor, behind_guest);
        }
    }
}

impl Drop for Seam {
    fn drop(&mut self) {
        crate::win::destroy(self.hwnd);
    }
}

/// 擷取螢幕指定水平列 `(x, y)` 寬度 `w` 的 1px BGRA 像素，並將所有像素 Alpha 設為 255。
fn capture_row_bgra(x: i32, y: i32, w: i32) -> Option<Vec<u8>> {
    if w <= 0 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -1, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let out = match dib {
            Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => {
                let prev = SelectObject(mem_dc, bmp.into());
                let ok = BitBlt(mem_dc, 0, 0, w, 1, Some(screen_dc), x, y, SRCCOPY).is_ok();
                let res = if ok {
                    let byte_len = (w as usize) * 4;
                    let mut buf = vec![0u8; byte_len];
                    copy_nonoverlapping(bits as *const u8, buf.as_mut_ptr(), byte_len);
                    for px in buf.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                    Some(buf)
                } else {
                    None
                };
                SelectObject(mem_dc, prev);
                let _ = DeleteObject(bmp.into());
                res
            }
            _ => None,
        };
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        out
    }
}

/// 將 1px 取樣列複製成 2px 高度並透過 `UpdateLayeredWindow` 原子寫入遮色視窗（零閃爍）。
fn present_seam(hwnd: HWND, x: i32, y: i32, w: i32, row: &[u8]) -> bool {
    let stride = (w as usize) * 4;
    if row.len() != stride {
        return false;
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return false;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return false;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -SEAM_HEIGHT, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let ok = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => {
                let dst = bits as *mut u8;
                for r in 0..(SEAM_HEIGHT as usize) {
                    copy_nonoverlapping(row.as_ptr(), dst.add(r * stride), stride);
                }
                let prev = SelectObject(mem_dc, bmp.into());
                let pt_dst = POINT { x, y };
                let size = SIZE { cx: w, cy: SEAM_HEIGHT };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let updated = UpdateLayeredWindow(
                    hwnd,
                    Some(screen_dc),
                    Some(&pt_dst),
                    Some(&size),
                    Some(mem_dc),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
                SelectObject(mem_dc, prev);
                let _ = DeleteObject(bmp.into());
                updated
            }
            _ => false,
        };
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        ok
    }
}
