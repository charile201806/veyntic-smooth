//! 工作列覆蓋例外軟體規則模組
//! - 管理「特定軟體不覆蓋」例外名單（依執行檔名不分大小寫比對）
//! - 提供列舉目前開啟可見頂層視窗清單（供 UI 一鍵勾選加入）
//! - 精準觸發判定：僅當命中名單之視窗在目標螢幕處於最大化，或為前景視窗且其
//!   `DWMWA_EXTENDED_FRAME_BOUNDS` 與該螢幕工作列矩形實際重疊時，回傳退讓動作。

use crate::config::NonOverlayMode;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, GWL_EXSTYLE,
    WS_EX_TOOLWINDOW,
};

/// 螢幕矩形座標（像素單位，對齊 Win32 `RECT`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 矩形是否具正寬高
    pub const fn is_valid(&self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    /// 判斷兩個矩形是否實際相交
    pub const fn intersects(&self, other: &Self) -> bool {
        self.is_valid()
            && other.is_valid()
            && self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    /// 計算與另一矩形之重疊面積（像素平方）
    pub fn overlap_area(&self, other: &Self) -> i64 {
        let w = (self.right.min(other.right) - self.left.max(other.left)).max(0) as i64;
        let h = (self.bottom.min(other.bottom) - self.top.max(other.top)).max(0) as i64;
        w * h
    }

    /// 矩形中心點
    pub const fn center(&self) -> (i32, i32) {
        (
            self.left + (self.right - self.left) / 2,
            self.top + (self.bottom - self.top) / 2,
        )
    }

    /// 判斷點是否落在矩形內
    pub const fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 目前可見頂層視窗資訊（供 UI 一鍵勾選加入名單與規則判定使用）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleWindowInfo {
    /// Win32 視窗控制代碼（以 `isize` 表示，便於跨模組傳遞）
    pub hwnd: isize,
    /// 所屬程序 PID
    pub pid: u32,
    /// 執行檔檔名（例如 `code.exe`）
    pub exe_name: String,
    /// 視窗標題
    pub title: String,
    /// 視窗實際可見邊界（優先取 `DWMWA_EXTENDED_FRAME_BOUNDS`）
    pub bounds: PixelRect,
    /// 是否處於最大化狀態
    pub is_maximized: bool,
    /// 是否為目前系統前景視窗
    pub is_foreground: bool,
}

/// 工作列退讓決策結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetreatAction {
    /// 不需退讓，維持覆蓋於視窗上方
    None,
    /// 自動收合滑出螢幕下緣（預設）
    AutoHideSlideOut,
    /// 退至指定前景／最大化視窗 Z-order 後方
    BehindWindow { target_hwnd: isize },
}

/// 正規化執行檔名（去除空白與路徑前綴，保留純檔名）
pub fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

/// 判斷執行檔名稱是否命中例外不覆蓋規則（不分大小寫；自動容錯是否帶有 `.exe`）
pub fn matches_non_overlay_rule(exe_name: &str, rules: &[String]) -> bool {
    let target = normalize_exe_name(exe_name);
    if target.is_empty() {
        return false;
    }
    let target_lower = target.to_ascii_lowercase();
    let target_stem = target_lower.strip_suffix(".exe").unwrap_or(&target_lower);

    rules.iter().any(|r| {
        let rule = normalize_exe_name(r);
        if rule.is_empty() {
            return false;
        }
        let rule_lower = rule.to_ascii_lowercase();
        if rule_lower == target_lower {
            return true;
        }
        let rule_stem = rule_lower.strip_suffix(".exe").unwrap_or(&rule_lower);
        rule_stem == target_stem
    })
}

/// 將執行檔名加入例外名單（自動去重、不分大小寫），回傳是否實際新增。
pub fn add_non_overlay_rule(rules: &mut Vec<String>, exe_name: &str) -> bool {
    let normalized = normalize_exe_name(exe_name);
    if normalized.is_empty() || matches_non_overlay_rule(&normalized, rules) {
        return false;
    }
    rules.push(normalized);
    true
}

/// 自例外名單移除指定執行檔名（不分大小寫），回傳是否實際移除。
pub fn remove_non_overlay_rule(rules: &mut Vec<String>, exe_name: &str) -> bool {
    let target = normalize_exe_name(exe_name);
    if target.is_empty() {
        return false;
    }
    let before = rules.len();
    rules.retain(|r| !matches_non_overlay_rule(r, std::slice::from_ref(&target)));
    rules.len() != before
}

/// 純函式核心判定：計算指定螢幕上的 Smooth 工作列是否應針對例外軟體執行退讓。
///
/// 觸發條件（多螢幕彼此獨立、小浮動未重疊視窗絕不誤觸、切換視窗立即恢復工作列）：
/// 1. 目前前景視窗（`is_foreground == true`）所屬執行檔必須命中 `rules`；
///    若已切換至其他未在名單內的軟體或桌面，即使例外軟體仍在背景最大化未最小化，也立即回傳 `RetreatAction::None` 讓工作列恢復顯示；
/// 2. 該前景視窗必須位於目標螢幕（中心點落於 `monitor_rect` 內，或與 `monitor_rect` 有實質重疊）；
/// 3. 且滿足以下任一條件：
///    - 該前景視窗在目標螢幕處於**最大化**狀態，或其邊界與 `taskbar_rect` **實際重疊**；或
///    - 該前景視窗為同一個例外軟體的小型子對話框，且同螢幕後方正有同一軟體的最大化視窗（避免在例外軟體內開啟小彈窗時工作列閃跳）。
pub fn evaluate_window_retreat_pure(
    windows: &[VisibleWindowInfo],
    monitor_rect: PixelRect,
    taskbar_rect: PixelRect,
    rules: &[String],
    mode: NonOverlayMode,
) -> RetreatAction {
    if rules.is_empty() || !monitor_rect.is_valid() {
        return RetreatAction::None;
    }

    // 僅依據目前的前景焦點視窗決定是否退讓；切換到其他視窗或桌面時立即恢復工作列
    let Some(fg) = windows.iter().find(|w| w.is_foreground) else {
        return RetreatAction::None;
    };

    if !matches_non_overlay_rule(&fg.exe_name, rules) {
        return RetreatAction::None;
    }
    if !is_window_on_monitor(&fg.bounds, &monitor_rect) {
        return RetreatAction::None;
    }

    let matched_hwnd = if fg.is_maximized || fg.bounds.intersects(&taskbar_rect) {
        Some(fg.hwnd)
    } else {
        // 若前景視窗是同一例外軟體開啟的小彈窗，且同螢幕後方有該軟體的最大化主視窗，維持退讓避免閃爍
        let fg_exe = normalize_exe_name(&fg.exe_name);
        windows
            .iter()
            .find(|w| {
                w.is_maximized
                    && normalize_exe_name(&w.exe_name).eq_ignore_ascii_case(&fg_exe)
                    && is_window_on_monitor(&w.bounds, &monitor_rect)
            })
            .map(|w| w.hwnd)
    };

    match matched_hwnd {
        None => RetreatAction::None,
        Some(target_hwnd) => match mode {
            NonOverlayMode::AutoHideSlideOut => RetreatAction::AutoHideSlideOut,
            NonOverlayMode::BehindWindow => RetreatAction::BehindWindow { target_hwnd },
        },
    }
}

/// 判斷視窗是否影響指定螢幕（含跨螢幕延伸視窗）：
/// - 中心點落於該螢幕內；或
/// - 與該螢幕交集面積達視窗面積 20% 以上；或
/// - 與該螢幕水平重疊 >= 80px 且交集高度 >= 40px（兼顧跨螢幕視窗於次螢幕退讓，並排除 7–8px 最大化隱形邊框溢位）
fn is_window_on_monitor(bounds: &PixelRect, monitor_rect: &PixelRect) -> bool {
    if !bounds.is_valid() || !monitor_rect.is_valid() {
        return false;
    }
    let (cx, cy) = bounds.center();
    if monitor_rect.contains_point(cx, cy) {
        return true;
    }
    let overlap_w = (bounds.right.min(monitor_rect.right) - bounds.left.max(monitor_rect.left)).max(0) as i64;
    let overlap_h = (bounds.bottom.min(monitor_rect.bottom) - bounds.top.max(monitor_rect.top)).max(0) as i64;
    let overlap = overlap_w * overlap_h;
    if overlap <= 0 {
        return false;
    }
    let win_area = ((bounds.right - bounds.left) as i64) * ((bounds.bottom - bounds.top) as i64);
    if overlap * 5 >= win_area {
        return true;
    }
    overlap_w >= 80 && overlap_h >= 40
}

/// 實時列舉目前開啟的可見頂層視窗清單（供 UI 一鍵勾選加入例外名單與規則判定使用）。
/// 已自動過濾最小化、無標題工具視窗、UWP Cloaked 隱藏視窗與自身程序視窗。
pub fn enumerate_visible_windows() -> Vec<VisibleWindowInfo> {
    struct EnumCtx {
        fg_hwnd: HWND,
        self_pid: u32,
        out: Vec<VisibleWindowInfo>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        // 排除 DWM Cloaked（如虛擬桌面或其他隱藏 UWP 視窗）
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.self_pid {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut title_buf = vec![0u16; (title_len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut title_buf);
        let title = String::from_utf16_lossy(&title_buf[..copied as usize]).trim().to_string();
        if title.is_empty() {
            return BOOL(1);
        }

        let Some(exe_name) = query_process_exe_name(pid) else {
            return BOOL(1);
        };
        let bounds = query_window_bounds(hwnd);
        if !bounds.is_valid() {
            return BOOL(1);
        }

        ctx.out.push(VisibleWindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            exe_name,
            title,
            bounds,
            is_maximized: IsZoomed(hwnd).as_bool(),
            is_foreground: hwnd == ctx.fg_hwnd,
        });
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        fg_hwnd: unsafe { GetForegroundWindow() },
        self_pid: std::process::id(),
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut EnumCtx) as isize));
    }
    ctx.out
}

/// 依執行檔名去重列出目前開啟中的可見應用程式（供設定 UI「從目前開啟視窗一鍵勾選」使用）
pub fn list_open_window_apps() -> Vec<VisibleWindowInfo> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for win in enumerate_visible_windows() {
        let key = win.exe_name.to_ascii_lowercase();
        if seen.insert(key) {
            result.push(win);
        }
    }
    result.sort_by(|a, b| a.exe_name.to_ascii_lowercase().cmp(&b.exe_name.to_ascii_lowercase()));
    result
}

/// 即時評估指定螢幕是否應觸發工作列退讓（整合實時視窗列舉與精準重疊判定）。
pub fn evaluate_screen_retreat(
    monitor_rect: PixelRect,
    taskbar_rect: PixelRect,
    rules: &[String],
    mode: NonOverlayMode,
) -> RetreatAction {
    if rules.is_empty() {
        return RetreatAction::None;
    }
    let windows = enumerate_visible_windows();
    evaluate_window_retreat_pure(&windows, monitor_rect, taskbar_rect, rules, mode)
}

/// 優先以 `DWMWA_EXTENDED_FRAME_BOUNDS` 取得視窗真實視覺邊界（扣除隱形陰影邊框），失敗時退回 `GetWindowRect`。
fn query_window_bounds(hwnd: HWND) -> PixelRect {
    unsafe {
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            return PixelRect::new(rect.left, rect.top, rect.right, rect.bottom);
        }
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            return PixelRect::new(rect.left, rect.top, rect.right, rect.bottom);
        }
    }
    PixelRect::new(0, 0, 0, 0)
}

/// 透過 `QueryFullProcessImageNameW` 查詢指定 PID 的純執行檔名（如 `code.exe`）。
pub(crate) fn query_process_exe_name(pid: u32) -> Option<String> {
    let full = query_process_image_path(pid)?;
    let name = normalize_exe_name(&full);
    (!name.is_empty()).then_some(name)
}

/// 透過 `QueryFullProcessImageNameW` 查詢指定 PID 的完整執行檔路徑。
pub(crate) fn query_process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_monitor() -> (PixelRect, PixelRect) {
        let monitor = PixelRect::new(0, 0, 1920, 1080);
        let taskbar = PixelRect::new(200, 1020, 1720, 1072);
        (monitor, taskbar)
    }

    #[test]
    fn rule_matching_is_case_insensitive_and_deduplicated() {
        let mut rules = Vec::new();
        assert!(add_non_overlay_rule(&mut rules, "Code.exe"));
        assert!(!add_non_overlay_rule(&mut rules, "code.exe"));
        assert!(matches_non_overlay_rule("CODE.EXE", &rules));
        assert!(matches_non_overlay_rule("Code.Exe", &rules));
        assert!(matches_non_overlay_rule("code", &rules));
        assert!(matches_non_overlay_rule("code.eXe", &["Code.Exe".to_string()]));
        assert!(!matches_non_overlay_rule("notepad.exe", &rules));

        assert!(remove_non_overlay_rule(&mut rules, "CODE.exe"));
        assert!(rules.is_empty());
    }

    #[test]
    fn non_overlapping_small_floating_window_does_not_retreat() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["code.exe".to_string()];
        let windows = vec![VisibleWindowInfo {
            hwnd: 101,
            pid: 1000,
            exe_name: "Code.exe".to_string(),
            title: "Editor".to_string(),
            bounds: PixelRect::new(100, 100, 900, 700), // 遠離底部工作列
            is_maximized: false,
            is_foreground: true,
        }];
        let action = evaluate_window_retreat_pure(
            &windows,
            monitor,
            taskbar,
            &rules,
            NonOverlayMode::AutoHideSlideOut,
        );
        assert_eq!(action, RetreatAction::None);
    }

    #[test]
    fn foreground_overlapping_window_triggers_retreat() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["code.exe".to_string()];
        let windows = vec![VisibleWindowInfo {
            hwnd: 202,
            pid: 1001,
            exe_name: "code.exe".to_string(),
            title: "Editor".to_string(),
            bounds: PixelRect::new(300, 200, 1400, 1050), // 與工作列 y=1020..1072 重疊
            is_maximized: false,
            is_foreground: true,
        }];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::AutoHideSlideOut
        );
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::BehindWindow
            ),
            RetreatAction::BehindWindow { target_hwnd: 202 }
        );
    }

    #[test]
    fn maximized_window_on_other_monitor_does_not_affect_primary_monitor() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["excel.exe".to_string()];
        let windows = vec![VisibleWindowInfo {
            hwnd: 303,
            pid: 2000,
            exe_name: "EXCEL.EXE".to_string(),
            title: "Sheet".to_string(),
            bounds: PixelRect::new(1920, 0, 3840, 1080), // 第二螢幕
            is_maximized: true,
            is_foreground: true,
        }];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::None
        );
    }

    #[test]
    fn maximized_matched_window_in_foreground_triggers_retreat() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["antigravity.exe".to_string()];
        let windows = vec![VisibleWindowInfo {
            hwnd: 404,
            pid: 2001,
            exe_name: "Antigravity.exe".to_string(),
            title: "Antigravity".to_string(),
            bounds: PixelRect::new(0, 0, 1920, 1080),
            is_maximized: true,
            is_foreground: true,
        }];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::AutoHideSlideOut
        );
    }

    #[test]
    fn switching_away_from_maximized_matched_window_restores_taskbar() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["antigravity.exe".to_string()];
        let windows = vec![
            VisibleWindowInfo {
                hwnd: 404,
                pid: 2001,
                exe_name: "Antigravity.exe".to_string(),
                title: "Antigravity".to_string(),
                bounds: PixelRect::new(0, 0, 1920, 1080),
                is_maximized: true,
                is_foreground: false,
            },
            VisibleWindowInfo {
                hwnd: 505,
                pid: 3001,
                exe_name: "chrome.exe".to_string(),
                title: "Browser".to_string(),
                bounds: PixelRect::new(200, 100, 1400, 900),
                is_maximized: false,
                is_foreground: true,
            },
        ];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::None
        );
    }

    #[test]
    fn focusing_desktop_with_background_maximized_matched_window_restores_taskbar() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["antigravity.exe".to_string()];
        let windows = vec![VisibleWindowInfo {
            hwnd: 404,
            pid: 2001,
            exe_name: "Antigravity.exe".to_string(),
            title: "Antigravity".to_string(),
            bounds: PixelRect::new(0, 0, 1920, 1080),
            is_maximized: true,
            is_foreground: false,
        }];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::None
        );
    }

    #[test]
    fn same_app_dialog_over_maximized_window_keeps_retreat() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["antigravity.exe".to_string()];
        let windows = vec![
            VisibleWindowInfo {
                hwnd: 404,
                pid: 2001,
                exe_name: "Antigravity.exe".to_string(),
                title: "Antigravity".to_string(),
                bounds: PixelRect::new(0, 0, 1920, 1080),
                is_maximized: true,
                is_foreground: false,
            },
            VisibleWindowInfo {
                hwnd: 405,
                pid: 2001,
                exe_name: "Antigravity.exe".to_string(),
                title: "Settings".to_string(),
                bounds: PixelRect::new(500, 300, 1100, 700),
                is_maximized: false,
                is_foreground: true,
            },
        ];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::AutoHideSlideOut
        );
    }

    #[test]
    fn same_app_dialog_matches_case_insensitively() {
        let (monitor, taskbar) = sample_monitor();
        let rules = vec!["code.exe".to_string()];
        let windows = vec![
            VisibleWindowInfo {
                hwnd: 601,
                pid: 4001,
                exe_name: "code.exe".to_string(),
                title: "VS Code".to_string(),
                bounds: PixelRect::new(0, 0, 1920, 1080),
                is_maximized: true,
                is_foreground: false,
            },
            VisibleWindowInfo {
                hwnd: 602,
                pid: 4001,
                exe_name: "Code.exe".to_string(),
                title: "Open File".to_string(),
                bounds: PixelRect::new(500, 300, 1100, 700),
                is_maximized: false,
                is_foreground: true,
            },
        ];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                monitor,
                taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::AutoHideSlideOut
        );
    }

    #[test]
    fn cross_monitor_window_triggers_retreat_on_secondary_monitor() {
        let secondary_monitor = PixelRect::new(1920, 0, 3840, 1080);
        let secondary_taskbar = PixelRect::new(2020, 1020, 3740, 1072);
        let rules = vec!["code.exe".to_string()];
        // 視窗主體在主螢幕，向右延伸進入副螢幕 240px 且覆蓋副螢幕工作列
        let windows = vec![VisibleWindowInfo {
            hwnd: 701,
            pid: 5001,
            exe_name: "Code.exe".to_string(),
            title: "Wide Editor".to_string(),
            bounds: PixelRect::new(400, 100, 2160, 1060),
            is_maximized: false,
            is_foreground: true,
        }];
        assert_eq!(
            evaluate_window_retreat_pure(
                &windows,
                secondary_monitor,
                secondary_taskbar,
                &rules,
                NonOverlayMode::AutoHideSlideOut
            ),
            RetreatAction::AutoHideSlideOut
        );
    }
}
