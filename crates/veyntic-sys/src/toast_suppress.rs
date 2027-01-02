//! 非破壞性隱藏 Windows 原生右下角通知橫幅模組
//! - **嚴禁修改登錄檔 `ToastEnabled=0`**（否則會連帶停用 `UserNotificationListener`，導致膠囊收不到通知）。
//! - 採用 Win32 `SetWinEventHook(EVENT_OBJECT_SHOW)` 監聽 `ShellExperienceHost.exe` 跳出的
//!   `Windows.UI.Core.CoreWindow` 通知彈窗，立即以 `DwmSetWindowAttribute(DWMWA_CLOAK)` 與
//!   `ShowWindow(hwnd, SW_HIDE)` 隱藏，讓系統通知照常送達 Veyntic 底部膠囊。
//! - 關閉開關或程式退出（`Drop`）時立即解除 Hook 並結束訊息迴圈執行緒，系統零殘留。

use crate::window_rules::query_process_exe_name;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, PeekMessageW,
    PostThreadMessageW, SetWindowPos, TranslateMessage, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, MSG, OBJID_WINDOW, PM_NOREMOVE, SM_CXSCREEN,
    SM_CYSCREEN, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

/// 紀錄所有曾經被本模組隱藏／移出螢幕的原生通知視窗 HWND 與其原始螢幕座標，
/// 以便在停用或程式結束（`stop()` / `Drop`）時完整解除 `DWMWA_CLOAK` 並歸位。
static HIDDEN_TOASTS: OnceLock<Mutex<HashMap<isize, RECT>>> = OnceLock::new();

fn hidden_toasts() -> &'static Mutex<HashMap<isize, RECT>> {
    HIDDEN_TOASTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 判斷視窗是否為 Windows 原生右下角通知橫幅（純邏輯，利於單元測試）
/// - 支援舊版 Windows 10/11 的 `ShellExperienceHost.exe`，以及 Windows 11 24H2/25H2/26H1（Build 26100+）改名後的 `ShellHost.exe`。
/// - 對 `Windows.UI.Core.CoreWindow` 採精準標題比對，嚴格排除「通知中心／快速設定／控制中心／通知區域」等系統面板。
pub fn is_native_toast_banner(exe_name: &str, class_name: &str, title: &str) -> bool {
    let exe = exe_name.trim();
    if !exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
        && !exe.eq_ignore_ascii_case("ShellHost.exe")
    {
        return false;
    }
    let cls = class_name.trim();
    if !cls.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow")
        && !cls.eq_ignore_ascii_case("Xaml_WindowedPopupClass")
    {
        return false;
    }
    let t = title.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    // 嚴格排除系統面板（通知中心、快速設定、控制中心、通知區域等），絕不誤殺
    if lower.contains("notification center")
        || lower.contains("notification area")
        || lower.contains("quick settings")
        || lower.contains("control center")
        || t.contains("通知中心")
        || t.contains("快速設定")
        || t.contains("控制中心")
        || t.contains("通知區域")
    {
        return false;
    }
    lower == "new notification"
        || lower == "new notifications"
        || t.eq_ignore_ascii_case("notification")
        || lower.contains("new notification")
        || lower.contains("toast")
        || t.contains("新通知")
        || t == "通知"
}

/// 依 DPI 縮放比例將實體像素換算為邏輯 DIP，驗證無標題的 `ShellHost.exe` + `Xaml_WindowedPopupClass` 彈窗是否符合右下角 Toast 橫幅特徵。
pub fn is_shellhost_toast_popup_rect_dpi(
    rect: &RECT,
    screen_w: i32,
    screen_h: i32,
    dpi: u32,
) -> bool {
    if screen_w <= 0 || screen_h <= 0 {
        return false;
    }
    let scale = (dpi.max(96) as f64) / 96.0;
    let w = ((rect.right - rect.left) as f64 / scale).round() as i32;
    let h = ((rect.bottom - rect.top) as f64 / scale).round() as i32;
    if !(240..=460).contains(&w) || !(60..=260).contains(&h) {
        return false;
    }
    let margin_x = (480.0 * scale).round() as i32;
    let margin_y = (360.0 * scale).round() as i32;
    let edge_tol = (8.0 * scale).round() as i32;
    let region_left = (screen_w - margin_x).max(0);
    let region_top = (screen_h - margin_y).max(0);
    rect.left >= region_left
        && rect.top >= region_top
        && rect.right <= screen_w + edge_tol
        && rect.bottom <= screen_h + edge_tol
}

/// 檢查無標題的 `ShellHost.exe` + `Xaml_WindowedPopupClass` 彈窗是否符合主螢幕右下角 Toast 橫幅幾何特徵（96 DPI 相容包裝）。
pub fn is_shellhost_toast_popup_rect(rect: &RECT, screen_w: i32, screen_h: i32) -> bool {
    is_shellhost_toast_popup_rect_dpi(rect, screen_w, screen_h, 96)
}

/// 非破壞性 Windows 原生通知橫幅隱藏控制器
#[derive(Debug)]
pub struct ToastSuppressor {
    enabled: Arc<AtomicBool>,
    worker_tid: Arc<AtomicU32>,
    queue_ready: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl Default for ToastSuppressor {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastSuppressor {
    /// 建立控制器（預設關閉，未啟用時零背景執行緒、零 Hook）
    pub fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            worker_tid: Arc::new(AtomicU32::new(0)),
            queue_ready: Arc::new((Mutex::new(false), Condvar::new())),
            worker: None,
        }
    }

    /// 查詢目前是否啟用隱藏原生通知橫幅
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// 開啟或關閉隱藏原生通知橫幅。
    /// - 開啟時按需啟動背景訊息迴圈執行緒並掛載 `SetWinEventHook(EVENT_OBJECT_SHOW)`。
    /// - 關閉時立即等待訊息佇列就緒後發送 `WM_QUIT`、解除 Hook、回收執行緒並還原曾隱藏的通知視窗。
    pub fn set_enabled(&mut self, enable: bool) {
        if enable {
            if self.worker.is_some() {
                self.enabled.store(true, Ordering::SeqCst);
                return;
            }
            self.enabled.store(true, Ordering::SeqCst);
            self.worker_tid.store(0, Ordering::SeqCst);
            {
                let (lock, _) = &*self.queue_ready;
                if let Ok(mut ready) = lock.lock() {
                    *ready = false;
                }
            }
            let flag = Arc::clone(&self.enabled);
            let tid_slot = Arc::clone(&self.worker_tid);
            let queue_ready = Arc::clone(&self.queue_ready);
            let handle = thread::Builder::new()
                .name("veyntic-toast-suppress".to_string())
                .spawn(move || run_hook_loop(flag, tid_slot, queue_ready))
                .ok();
            self.worker = handle;
        } else {
            self.stop();
        }
    }

    /// 立即停用並解除 WinEventHook，並還原所有曾隱藏的通知視窗
    pub fn stop(&mut self) {
        self.enabled.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            // 等待工作執行緒建立訊息佇列並寫入 TID（最多 500ms），確保 WM_QUIT 必定送達絕不死鎖
            {
                let (lock, cvar) = &*self.queue_ready;
                if let Ok(guard) = lock.lock() {
                    let _ = cvar.wait_timeout_while(
                        guard,
                        Duration::from_millis(500),
                        |ready| !*ready,
                    );
                }
            }
            let tid = self.worker_tid.swap(0, Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(
                        tid,
                        WM_QUIT,
                        Default::default(),
                        Default::default(),
                    );
                }
            }
            let _ = handle.join();
        } else {
            self.worker_tid.store(0, Ordering::SeqCst);
        }
        // 解除 Hook 並確認工作執行緒已結束後，逐一還原曾隱藏的通知視窗
        restore_hidden_toasts();
    }
}

impl Drop for ToastSuppressor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 解除所有曾隱藏視窗的 `DWMWA_CLOAK` 並將有效原始座標歸位（重新驗證行程身分、夾緊螢幕範圍並使用非同步 API 防卡死）。
fn restore_hidden_toasts() {
    let entries: Vec<(isize, RECT)> = match hidden_toasts().lock() {
        Ok(mut map) => map.drain().collect(),
        Err(poisoned) => poisoned.into_inner().drain().collect(),
    };
    if entries.is_empty() {
        return;
    }
    unsafe {
        let uncloak: u32 = 0;
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(720);
        for (raw_hwnd, orig) in entries {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
                continue;
            }
            // 重新驗證視窗所屬行程，防止長時間運行後 HWND 重用誤移其他程式視窗
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let Some(exe) = query_process_exe_name(pid) else {
                continue;
            };
            if !exe.eq_ignore_ascii_case("ShellHost.exe")
                && !exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
            {
                continue;
            }
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                (&uncloak as *const u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            );
            if orig.left > -10000 && orig.top > -10000 {
                let x = orig.left.clamp(0, (screen_w - 64).max(0));
                let y = orig.top.clamp(0, (screen_h - 64).max(0));
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_ASYNCWINDOWPOS,
                );
            }
        }
    }
    recover_orphaned_cloaked_toasts();
}

/// 掃描並復原前次異常崩潰／強制結束後殘留在螢幕外或遭 `DWMWA_CLOAK` 隱藏的 Windows 原生通知視窗。
pub fn recover_orphaned_cloaked_toasts() {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, SWP_ASYNCWINDOWPOS};
    use windows_core::BOOL;

    unsafe extern "system" fn enum_proc(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        if hwnd.0.is_null() {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        if rect.left > -10000 && rect.top > -10000 {
            return BOOL(1);
        }
        let class_name = query_window_class(hwnd);
        if !class_name.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow")
            && !class_name.eq_ignore_ascii_case("Xaml_WindowedPopupClass")
        {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let Some(exe) = query_process_exe_name(pid) else {
            return BOOL(1);
        };
        if !exe.eq_ignore_ascii_case("ShellHost.exe")
            && !exe.eq_ignore_ascii_case("ShellExperienceHost.exe")
        {
            return BOOL(1);
        }
        let uncloak: u32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&uncloak as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(720);
        let w = (rect.right - rect.left).max(0);
        let h = (rect.bottom - rect.top).max(0);
        let x = (screen_w - w - 16).max(0);
        let y = (screen_h - h - 64).max(0);
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(0));
    }
}

fn signal_queue_ready(queue_ready: &(Mutex<bool>, Condvar)) {
    let (lock, cvar) = queue_ready;
    if let Ok(mut ready) = lock.lock() {
        *ready = true;
        cvar.notify_all();
    }
}

fn run_hook_loop(
    enabled: Arc<AtomicBool>,
    tid_slot: Arc<AtomicU32>,
    queue_ready: Arc<(Mutex<bool>, Condvar)>,
) {
    unsafe {
        // 寫入 TID 前先呼叫 PeekMessageW 強制建立執行緒訊息佇列，防止 PostThreadMessageW(WM_QUIT) 遺失導致死鎖
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

        let tid = GetCurrentThreadId();
        tid_slot.store(tid, Ordering::SeqCst);
        signal_queue_ready(&queue_ready);

        if !enabled.load(Ordering::SeqCst) {
            tid_slot.store(0, Ordering::SeqCst);
            return;
        }

        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        // 同時監聽 SHOW、NAMECHANGE 與 UNCLOAKED：Windows 11 24H2+ 的 ShellHost.exe 通知視窗常採預建後取消隱藏（UNCLOAKED）方式彈出
        let hooks = [
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(on_object_show),
                0,
                0,
                flags,
            ),
            SetWinEventHook(
                EVENT_OBJECT_NAMECHANGE,
                EVENT_OBJECT_NAMECHANGE,
                None,
                Some(on_object_show),
                0,
                0,
                flags,
            ),
            SetWinEventHook(
                EVENT_OBJECT_UNCLOAKED,
                EVENT_OBJECT_UNCLOAKED,
                None,
                Some(on_object_show),
                0,
                0,
                flags,
            ),
        ];
        if hooks.iter().all(|h| h.is_invalid()) {
            tid_slot.store(0, Ordering::SeqCst);
            return;
        }

        if enabled.load(Ordering::SeqCst) {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        for hook in hooks {
            if !hook.is_invalid() {
                let _ = UnhookWinEvent(hook);
            }
        }
        tid_slot.store(0, Ordering::SeqCst);
    }
}

unsafe extern "system" fn on_object_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW.0 || hwnd.0.is_null() {
        return;
    }
    let class_name = query_window_class(hwnd);
    if !class_name.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow")
        && !class_name.eq_ignore_ascii_case("Xaml_WindowedPopupClass")
    {
        return;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return;
    }
    let Some(exe_name) = query_process_exe_name(pid) else {
        return;
    };
    let title = query_window_title(hwnd);
    let mut orig_rect = RECT::default();
    let got_rect = GetWindowRect(hwnd, &mut orig_rect).is_ok();

    let is_toast = if is_native_toast_banner(&exe_name, &class_name, &title) {
        true
    } else if title.is_empty()
        && exe_name.eq_ignore_ascii_case("ShellHost.exe")
        && class_name.eq_ignore_ascii_case("Xaml_WindowedPopupClass")
    {
        // Windows 11 24H2+ 無標題 Xaml_WindowedPopupClass：依視窗 DPI 換算邏輯 DIP 後驗證右下角橫幅特徵
        if got_rect {
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
            is_shellhost_toast_popup_rect_dpi(&orig_rect, screen_w, screen_h, dpi)
        } else {
            false
        }
    } else {
        false
    };

    if is_toast {
        // 隱藏前先記錄原始座標（僅在未移出螢幕外 left > -10000 時記錄，避免覆蓋成 -32000）
        let key = hwnd.0 as isize;
        if let Ok(mut map) = hidden_toasts().lock() {
            if got_rect && orig_rect.left > -10000 {
                map.entry(key)
                    .and_modify(|existing| {
                        if existing.left <= -10000 {
                            *existing = orig_rect;
                        }
                    })
                    .or_insert(orig_rect);
            } else {
                map.entry(key).or_insert(RECT {
                    left: -32000,
                    top: -32000,
                    right: -32000,
                    bottom: -32000,
                });
            }
        }

        let cloak: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&cloak as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(hwnd, SW_HIDE);
        let _ = SetWindowPos(
            hwnd,
            None,
            -32000,
            -32000,
            0,
            0,
            SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOACTIVATE
                | SWP_HIDEWINDOW
                | windows::Win32::UI::WindowsAndMessaging::SWP_ASYNCWINDOWPOS,
        );
    }
}

unsafe fn query_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

unsafe fn query_window_title(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 || len > 512 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(hwnd, &mut buf);
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_english_and_traditional_chinese_toast_banners() {
        assert!(is_native_toast_banner(
            "ShellExperienceHost.exe",
            "Windows.UI.Core.CoreWindow",
            "New notification"
        ));
        assert!(is_native_toast_banner(
            "ShellExperienceHost.exe",
            "Windows.UI.Core.CoreWindow",
            "New notifications"
        ));
        assert!(is_native_toast_banner(
            "ShellExperienceHost.exe",
            "Windows.UI.Core.CoreWindow",
            "Notification"
        ));
        assert!(is_native_toast_banner(
            "shellexperiencehost.exe",
            "Windows.UI.Core.CoreWindow",
            "新通知"
        ));
        assert!(is_native_toast_banner(
            "ShellHost.exe",
            "Windows.UI.Core.CoreWindow",
            "通知"
        ));
        // Windows 11 24H2/25H2/26H1（Build 26100+）使用 ShellHost.exe
        assert!(is_native_toast_banner(
            "ShellHost.exe",
            "Windows.UI.Core.CoreWindow",
            "新通知"
        ));
        assert!(is_native_toast_banner(
            "ShellHost.exe",
            "Xaml_WindowedPopupClass",
            "New notification"
        ));
        // 嚴格排除通知中心、快速設定、控制中心、通知區域等系統面板
        for excluded in [
            "通知中心",
            "Notification Center",
            "快速設定",
            "Quick Settings",
            "控制中心",
            "Control Center",
            "通知區域",
            "通知設定",
        ] {
            assert!(
                !is_native_toast_banner(
                    "ShellHost.exe",
                    "Windows.UI.Core.CoreWindow",
                    excluded
                ),
                "不應誤殺系統面板：{excluded}"
            );
        }
        // 必須忽略一般程式與其他 ShellExperienceHost 視窗（如音量／開始選單）
        assert!(!is_native_toast_banner(
            "ShellExperienceHost.exe",
            "Windows.UI.Core.CoreWindow",
            "Volume"
        ));
        assert!(!is_native_toast_banner(
            "notepad.exe",
            "Windows.UI.Core.CoreWindow",
            "New notification"
        ));
        assert!(!is_native_toast_banner(
            "ShellExperienceHost.exe",
            "Shell_TrayWnd",
            "New notification"
        ));
    }

    #[test]
    fn shellhost_empty_title_popup_requires_bottom_right_toast_geometry() {
        // 1920x1080 主螢幕右下角標準 Toast 橫幅（364x110）
        let toast = RECT {
            left: 1540,
            top: 910,
            right: 1904,
            bottom: 1020,
        };
        assert!(is_shellhost_toast_popup_rect(&toast, 1920, 1080));

        // 位於螢幕中央的正常彈窗不得誤殺
        let center_popup = RECT {
            left: 780,
            top: 480,
            right: 1144,
            bottom: 590,
        };
        assert!(!is_shellhost_toast_popup_rect(&center_popup, 1920, 1080));

        // 右下角過大的面板（如快速設定 380x420）不得誤殺
        let quick_settings = RECT {
            left: 1530,
            top: 620,
            right: 1910,
            bottom: 1040,
        };
        assert!(!is_shellhost_toast_popup_rect(&quick_settings, 1920, 1080));
    }

    #[test]
    fn suppressor_starts_disabled_with_no_thread() {
        let mut sup = ToastSuppressor::new();
        assert!(!sup.is_enabled());
        sup.stop();
        assert!(!sup.is_enabled());
    }

    #[test]
    fn shellhost_toast_popup_supports_high_dpi() {
        // 2560x1440 @ 150% DPI (144)：364x100 DIP -> 546x150 physical px
        let toast_150 = RECT {
            left: 2560 - 546 - 24,
            top: 1440 - 150 - 90,
            right: 2560 - 24,
            bottom: 1440 - 90,
        };
        assert!(is_shellhost_toast_popup_rect_dpi(&toast_150, 2560, 1440, 144));
        // 3840x2160 @ 200% DPI (192)：364x100 DIP -> 728x200 physical px
        let toast_200 = RECT {
            left: 3840 - 728 - 32,
            top: 2160 - 200 - 120,
            right: 3840 - 32,
            bottom: 2160 - 120,
        };
        assert!(is_shellhost_toast_popup_rect_dpi(&toast_200, 3840, 2160, 192));
    }
}
