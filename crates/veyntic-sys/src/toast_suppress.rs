//! 非破壞性隱藏 Windows 原生右下角通知橫幅模組
//! - **嚴禁修改登錄檔 `ToastEnabled=0`**（否則會連帶停用 `UserNotificationListener`，導致膠囊收不到通知）。
//! - 採用 Win32 `SetWinEventHook(EVENT_OBJECT_SHOW)` 監聽 `ShellExperienceHost.exe` 跳出的
//!   `Windows.UI.Core.CoreWindow` 通知彈窗，立即以 `DwmSetWindowAttribute(DWMWA_CLOAK)` 與
//!   `ShowWindow(hwnd, SW_HIDE)` 隱藏，讓系統通知照常送達 Veyntic 底部膠囊。
//! - 關閉開關或程式退出（`Drop`）時立即解除 Hook 並結束訊息迴圈執行緒，系統零殘留。

use crate::window_rules::query_process_exe_name;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetMessageW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, PostThreadMessageW, ShowWindow, TranslateMessage,
    EVENT_OBJECT_SHOW, MSG, OBJID_WINDOW, SW_HIDE, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

/// 判斷視窗是否為 Windows 原生右下角通知橫幅（純邏輯，利於單元測試）
pub fn is_native_toast_banner(exe_name: &str, class_name: &str, title: &str) -> bool {
    let exe = exe_name.trim();
    if !exe.eq_ignore_ascii_case("ShellExperienceHost.exe") {
        return false;
    }
    let cls = class_name.trim();
    if !cls.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow") {
        return false;
    }
    let t = title.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower.contains("new notification")
        || lower.contains("toast")
        || t.contains("新通知")
        || t.contains("通知")
}

/// 非破壞性 Windows 原生通知橫幅隱藏控制器
#[derive(Debug)]
pub struct ToastSuppressor {
    enabled: Arc<AtomicBool>,
    worker_tid: Arc<AtomicU32>,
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
            worker: None,
        }
    }

    /// 查詢目前是否啟用隱藏原生通知橫幅
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// 開啟或關閉隱藏原生通知橫幅。
    /// - 開啟時按需啟動背景訊息迴圈執行緒並掛載 `SetWinEventHook(EVENT_OBJECT_SHOW)`。
    /// - 關閉時立即發送 `WM_QUIT`、解除 Hook 並回收執行緒，零系統殘留。
    pub fn set_enabled(&mut self, enable: bool) {
        if enable {
            if self.worker.is_some() {
                self.enabled.store(true, Ordering::SeqCst);
                return;
            }
            self.enabled.store(true, Ordering::SeqCst);
            let flag = Arc::clone(&self.enabled);
            let tid_slot = Arc::clone(&self.worker_tid);
            let handle = thread::Builder::new()
                .name("veyntic-toast-suppress".to_string())
                .spawn(move || run_hook_loop(flag, tid_slot))
                .ok();
            self.worker = handle;
        } else {
            self.stop();
        }
    }

    /// 立即停用並解除 WinEventHook
    pub fn stop(&mut self) {
        self.enabled.store(false, Ordering::SeqCst);
        let tid = self.worker_tid.swap(0, Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, Default::default(), Default::default());
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ToastSuppressor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_hook_loop(enabled: Arc<AtomicBool>, tid_slot: Arc<AtomicU32>) {
    unsafe {
        let tid = GetCurrentThreadId();
        tid_slot.store(tid, Ordering::SeqCst);
        if !enabled.load(Ordering::SeqCst) {
            tid_slot.store(0, Ordering::SeqCst);
            return;
        }

        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(on_object_show),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        if hook.is_invalid() {
            tid_slot.store(0, Ordering::SeqCst);
            return;
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWinEvent(hook);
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
    if !class_name.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow") {
        return;
    }
    let title = query_window_title(hwnd);
    if title.is_empty() {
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
    if is_native_toast_banner(&exe_name, &class_name, &title) {
        let cloak: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&cloak as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let _ = ShowWindow(hwnd, SW_HIDE);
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
            "shellexperiencehost.exe",
            "Windows.UI.Core.CoreWindow",
            "新通知"
        ));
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
    fn suppressor_starts_disabled_with_no_thread() {
        let mut sup = ToastSuppressor::new();
        assert!(!sup.is_enabled());
        sup.stop();
        assert!(!sup.is_enabled());
    }
}
