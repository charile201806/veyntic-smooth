//! #2 原生視窗分屏網格與工作區佈局快照、#3 視窗一鍵置頂與透明度微調、#49 跨螢幕一鍵甩窗。
//! 全數採用標準 Win32 API，免管理員權限；所有修改皆記錄於受管清單並於 `emergency_restore()` 自動還原。

use crate::config::{atomic_write_bytes, ext_data_dir};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SetLayeredWindowAttributes, SetWindowLongW, SetWindowPos, ShowWindow, GetCursorPos,
    SetCursorPos, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_RESTORE,
    SW_SHOW, WS_EX_LAYERED, WS_EX_TOPMOST,
};

/// 視窗分屏區域。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapZone {
    LeftHalf,
    RightHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    LeftThird,
    CenterThird,
    RightThird,
    Center75,
    Maximize,
    // #19 寬螢幕專屬三分／五分版面
    WideLeft25,
    WideCenter50,
    WideRight25,
    WideLeft40,
    WideRight60,
    LeftTwoThirds,
    RightTwoThirds,
}

impl SnapZone {
    pub fn label(self) -> &'static str {
        match self {
            Self::LeftHalf => "左半",
            Self::RightHalf => "右半",
            Self::TopLeft => "左上",
            Self::TopRight => "右上",
            Self::BottomLeft => "左下",
            Self::BottomRight => "右下",
            Self::LeftThird => "左 1/3",
            Self::CenterThird => "中 1/3",
            Self::RightThird => "右 1/3",
            Self::Center75 => "置中 75%",
            Self::Maximize => "最大化",
            Self::WideLeft25 => "左 25%",
            Self::WideCenter50 => "中 50%",
            Self::WideRight25 => "右 25%",
            Self::WideLeft40 => "左 40%",
            Self::WideRight60 => "右 60%",
            Self::LeftTwoThirds => "左 2/3",
            Self::RightTwoThirds => "右 2/3",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SavedWindowTweak {
    orig_ex_style: i32,
    had_topmost: bool,
    had_layered: bool,
    alpha: u8,
}

#[derive(Default)]
struct LayoutState {
    tweaks: HashMap<isize, SavedWindowTweak>,
    last_rect: Option<(isize, RECT)>,
    boss_hidden: Vec<isize>,
}

static STATE: OnceLock<Mutex<LayoutState>> = OnceLock::new();

fn state() -> &'static Mutex<LayoutState> {
    STATE.get_or_init(|| Mutex::new(LayoutState::default()))
}

/// 單一視窗快照項目。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindowEntry {
    pub exe: String,
    pub title: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub maximized: bool,
}

/// 命名工作區佈局快照。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutSnapshot {
    pub name: String,
    pub windows: Vec<SavedWindowEntry>,
}

pub fn layouts_path() -> PathBuf {
    ext_data_dir().join("layouts.json")
}

/// 依工作區矩形計算分屏目標矩形（純函式，便於單元測試）。
pub fn compute_snap_rect(work: (i32, i32, i32, i32), zone: SnapZone) -> (i32, i32, i32, i32) {
    let (wl, wt, wr, wb) = work;
    let w = (wr - wl).max(100);
    let h = (wb - wt).max(100);
    let hw = w / 2;
    let hh = h / 2;
    let tw = w / 3;
    match zone {
        SnapZone::LeftHalf => (wl, wt, hw, h),
        SnapZone::RightHalf => (wl + hw, wt, w - hw, h),
        SnapZone::TopLeft => (wl, wt, hw, hh),
        SnapZone::TopRight => (wl + hw, wt, w - hw, hh),
        SnapZone::BottomLeft => (wl, wt + hh, hw, h - hh),
        SnapZone::BottomRight => (wl + hw, wt + hh, w - hw, h - hh),
        SnapZone::LeftThird => (wl, wt, tw, h),
        SnapZone::CenterThird => (wl + tw, wt, tw, h),
        SnapZone::RightThird => (wl + tw * 2, wt, w - tw * 2, h),
        SnapZone::Center75 => {
            let cw = w * 3 / 4;
            let ch = h * 3 / 4;
            (wl + (w - cw) / 2, wt + (h - ch) / 2, cw, ch)
        }
        SnapZone::Maximize => (wl, wt, w, h),
        SnapZone::WideLeft25 => (wl, wt, w / 4, h),
        SnapZone::WideCenter50 => {
            let lw = w / 4;
            (wl + lw, wt, w / 2, h)
        }
        SnapZone::WideRight25 => {
            let rw = w / 4;
            (wl + w - rw, wt, rw, h)
        }
        SnapZone::WideLeft40 => (wl, wt, w * 2 / 5, h),
        SnapZone::WideRight60 => {
            let lw = w * 2 / 5;
            (wl + lw, wt, w - lw, h)
        }
        SnapZone::LeftTwoThirds => (wl, wt, tw * 2, h),
        SnapZone::RightTwoThirds => (wl + tw, wt, w - tw, h),
    }
}

/// 依來源與目標螢幕工作區等比換算視窗位置與大小（純函式）。
pub fn map_rect_proportional(
    win: (i32, i32, i32, i32),
    src_work: (i32, i32, i32, i32),
    dst_work: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let sw = (src_work.2 - src_work.0).max(1) as f64;
    let sh = (src_work.3 - src_work.1).max(1) as f64;
    let dw = (dst_work.2 - dst_work.0).max(1) as f64;
    let dh = (dst_work.3 - dst_work.1).max(1) as f64;

    let rx = (win.0 - src_work.0) as f64 / sw;
    let ry = (win.1 - src_work.1) as f64 / sh;
    let rw = (win.2 - win.0).max(120) as f64 / sw;
    let rh = (win.3 - win.1).max(80) as f64 / sh;

    let nx = dst_work.0 + (rx * dw).round() as i32;
    let ny = dst_work.1 + (ry * dh).round() as i32;
    let nw = ((rw * dw).round() as i32).clamp(240, dst_work.2 - dst_work.0);
    let nh = ((rh * dh).round() as i32).clamp(160, dst_work.3 - dst_work.1);
    let clamped_x = nx.clamp(dst_work.0, (dst_work.2 - nw).max(dst_work.0));
    let clamped_y = ny.clamp(dst_work.1, (dst_work.3 - nh).max(dst_work.1));
    (clamped_x, clamped_y, nw, nh)
}

fn is_manageable_window(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let mut cls = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut cls);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }
    }
    true
}

fn monitor_work_area(hwnd: windows::Win32::Foundation::HWND) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            Some((w.left, w.top, w.right, w.bottom))
        } else {
            None
        }
    }
}

fn list_monitor_work_areas() -> Vec<(i32, i32, i32, i32)> {
    unsafe extern "system" fn cb(
        mon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<(i32, i32, i32, i32)>);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            list.push((w.left, w.top, w.right, w.bottom));
        }
        BOOL(1)
    }
    let mut list: Vec<(i32, i32, i32, i32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|r| (r.0, r.1));
    list
}

/// 將指定視窗分屏至目標區域。
pub fn snap_window(hwnd_raw: isize, zone: SnapZone) -> Result<String, String> {
    if !is_manageable_window(hwnd_raw) {
        return Err("目前視窗不支援分屏調整".into());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    let work = monitor_work_area(hwnd).ok_or_else(|| "無法取得螢幕工作區".to_string())?;
    unsafe {
        let mut prev = RECT::default();
        if GetWindowRect(hwnd, &mut prev).is_ok() {
            if let Ok(mut st) = state().lock() {
                st.last_rect = Some((hwnd_raw, prev));
            }
        }
        if zone == SnapZone::Maximize {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            return Ok("已最大化視窗".into());
        }
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let (x, y, w, h) = compute_snap_rect(work, zone);
        SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)
            .map_err(|_| "移動視窗失敗（目標可能為系統管理員權限視窗）".to_string())?;
    }
    Ok(format!("已分屏至{}", zone.label()))
}

/// 還原上一次分屏前的視窗大小與位置。
pub fn undo_last_snap() -> Result<String, String> {
    let saved = state().lock().ok().and_then(|mut s| s.last_rect.take());
    let Some((hwnd_raw, rc)) = saved else {
        return Err("沒有可還原的分屏操作".into());
    };
    if !is_manageable_window(hwnd_raw) {
        return Err("原視窗已關閉".into());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            rc.left,
            rc.top,
            (rc.right - rc.left).max(120),
            (rc.bottom - rc.top).max(80),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(|_| "還原視窗位置失敗".to_string())?;
    }
    Ok("已還原視窗位置".into())
}

/// #3 切換指定視窗的「永遠置頂（Topmost）」狀態，回傳切換後是否置頂。
pub fn toggle_topmost(hwnd_raw: isize) -> Result<bool, String> {
    if !is_manageable_window(hwnd_raw) {
        return Err("目前視窗不支援置頂".into());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let is_top = (ex & WS_EX_TOPMOST.0 as i32) != 0;
        if let Ok(mut st) = state().lock() {
            st.tweaks.entry(hwnd_raw).or_insert(SavedWindowTweak {
                orig_ex_style: ex,
                had_topmost: is_top,
                had_layered: (ex & WS_EX_LAYERED.0 as i32) != 0,
                alpha: 255,
            });
        }
        let target = if is_top { HWND_NOTOPMOST } else { HWND_TOPMOST };
        SetWindowPos(hwnd, Some(target), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
            .map_err(|_| "切換視窗置頂失敗（可能為高權限視窗）".to_string())?;
        Ok(!is_top)
    }
}

/// #3 循環調整視窗透明度（100% → 90% → 75% → 60% → 100%）。
pub fn cycle_opacity(hwnd_raw: isize, forced: Option<u8>) -> Result<u8, String> {
    if !is_manageable_window(hwnd_raw) {
        return Err("目前視窗不支援透明度調整".into());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let next = if let Ok(mut st) = state().lock() {
            let entry = st.tweaks.entry(hwnd_raw).or_insert(SavedWindowTweak {
                orig_ex_style: ex,
                had_topmost: (ex & WS_EX_TOPMOST.0 as i32) != 0,
                had_layered: (ex & WS_EX_LAYERED.0 as i32) != 0,
                alpha: 255,
            });
            let next_alpha = forced.unwrap_or(match entry.alpha {
                231..=255 => 230,
                192..=230 => 191,
                154..=191 => 153,
                _ => 255,
            });
            entry.alpha = next_alpha;
            next_alpha
        } else {
            255
        };
        if next == 255 {
            let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
            if let Ok(st) = state().lock() {
                if let Some(t) = st.tweaks.get(&hwnd_raw) {
                    if !t.had_layered {
                        let cleaned = GetWindowLongW(hwnd, GWL_EXSTYLE) & !(WS_EX_LAYERED.0 as i32);
                        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, cleaned);
                        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
                    }
                }
            }
        } else {
            if (ex & WS_EX_LAYERED.0 as i32) == 0 {
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as i32);
            }
            SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), next, LWA_ALPHA)
                .map_err(|_| "設定透明度失敗".to_string())?;
        }
        Ok(next)
    }
}

/// 還原所有本程式修改過置頂、透明度或 Boss Key 隱藏的視窗（結束／崩潰安全保護）。
pub fn restore_all_window_tweaks() {
    let (entries, hidden): (Vec<(isize, SavedWindowTweak)>, Vec<isize>) = state()
        .lock()
        .map(|mut s| (s.tweaks.drain().collect(), s.boss_hidden.drain(..).collect()))
        .unwrap_or_default();
    for h in hidden {
        let hwnd = windows::Win32::Foundation::HWND(h as *mut _);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }
    }
    for (hwnd_raw, saved) in entries {
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                continue;
            }
            if !saved.had_topmost {
                let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            if saved.alpha < 255 {
                let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
            }
            if !saved.had_layered {
                let cur = GetWindowLongW(hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, cur & !(WS_EX_LAYERED.0 as i32));
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
            }
            let _ = saved.orig_ex_style;
        }
    }
}

/// #49 將指定視窗依比例甩至上／下一個螢幕（`delta` 例如 `1` 或 `-1`）。
pub fn throw_window_to_monitor(hwnd_raw: isize, delta: i32) -> Result<String, String> {
    if !is_manageable_window(hwnd_raw) {
        return Err("目前視窗無法跨螢幕移動".into());
    }
    let monitors = list_monitor_work_areas();
    if monitors.len() < 2 {
        return Err("目前僅偵測到 1 台螢幕".into());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    let src = monitor_work_area(hwnd).ok_or_else(|| "無法取得來源螢幕工作區".to_string())?;
    let cur_idx = monitors.iter().position(|m| *m == src).unwrap_or(0);
    let dst_idx = (cur_idx as i32 + delta).rem_euclid(monitors.len() as i32) as usize;
    let dst = monitors[dst_idx];
    unsafe {
        let was_max = IsZoomed(hwnd).as_bool();
        if was_max {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc).map_err(|_| "無法讀取視窗座標".to_string())?;
        let (x, y, w, h) = map_rect_proportional((rc.left, rc.top, rc.right, rc.bottom), src, dst);
        SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)
            .map_err(|_| "跨螢幕移動視窗失敗".to_string())?;
        if was_max {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }
    Ok(format!("已移動至螢幕 {}", dst_idx + 1))
}

/// #13 視窗「Boss Key」一鍵暫時隱身／還原（崩潰或退出時由 `restore_all_window_tweaks` 自動 `SW_SHOW`）。
pub fn toggle_boss_key(own_hwnds: &[isize]) -> Result<(bool, usize), String> {
    let prev: Vec<isize> = state()
        .lock()
        .map(|mut s| s.boss_hidden.drain(..).collect())
        .unwrap_or_default();
    if !prev.is_empty() {
        let mut shown = 0usize;
        for h in prev {
            let hwnd = windows::Win32::Foundation::HWND(h as *mut _);
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    shown += 1;
                }
            }
        }
        return Ok((false, shown));
    }
    let list = collect_visible_windows();
    let mut hidden = Vec::new();
    for (h, _) in list {
        if own_hwnds.contains(&h) || !is_manageable_window(h) {
            continue;
        }
        let hwnd = windows::Win32::Foundation::HWND(h as *mut _);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            hidden.push(h);
        }
    }
    let count = hidden.len();
    if let Ok(mut s) = state().lock() {
        s.boss_hidden = hidden;
    }
    Ok((true, count))
}

/// #14 跨螢幕滑鼠指標瞬間置中跳躍至下一台螢幕。
pub fn jump_cursor_next_monitor() -> Result<String, String> {
    let monitors = list_monitor_work_areas();
    if monitors.is_empty() {
        return Err("找不到螢幕資訊".into());
    }
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        GetCursorPos(&mut pt).map_err(|_| "無法讀取滑鼠位置".to_string())?;
    }
    let cur = monitors
        .iter()
        .position(|(l, t, r, b)| pt.x >= *l && pt.x < *r && pt.y >= *t && pt.y < *b)
        .unwrap_or(0);
    let next = (cur + 1) % monitors.len();
    let (l, t, r, b) = monitors[next];
    let cx = l + (r - l) / 2;
    let cy = t + (b - t) / 2;
    unsafe {
        SetCursorPos(cx, cy).map_err(|_| "移動滑鼠指標失敗".to_string())?;
    }
    Ok(format!("滑鼠已移至螢幕 {} 中央", next + 1))
}

/// #16 將新開啟的特定 App 等比移至指定索引之副螢幕（若無該螢幕則略過）。
pub fn move_window_to_monitor_index(hwnd_raw: isize, target_idx: usize) -> Result<String, String> {
    let monitors = list_monitor_work_areas();
    if target_idx >= monitors.len() || !is_manageable_window(hwnd_raw) {
        return Ok(String::new());
    }
    let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
    let Some(src) = monitor_work_area(hwnd) else {
        return Ok(String::new());
    };
    let dst = monitors[target_idx];
    if src == dst {
        return Ok(String::new());
    }
    unsafe {
        let was_max = IsZoomed(hwnd).as_bool();
        if was_max {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc).map_err(|_| "無法讀取視窗座標".to_string())?;
        let (x, y, w, h) = map_rect_proportional((rc.left, rc.top, rc.right, rc.bottom), src, dst);
        SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)
            .map_err(|_| "移動視窗至指定螢幕失敗".to_string())?;
        if was_max {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }
    Ok(format!("已移至螢幕 {}", target_idx + 1))
}

fn query_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().map(|s| s.to_ascii_lowercase())
    }
}

fn collect_visible_windows() -> Vec<(isize, SavedWindowEntry)> {
    unsafe extern "system" fn cb(hwnd: windows::Win32::Foundation::HWND, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<(isize, SavedWindowEntry)>);
        let raw = hwnd.0 as isize;
        if !is_manageable_window(raw) || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let tlen = GetWindowTextLengthW(hwnd);
        if tlen <= 0 {
            return BOOL(1);
        }
        let mut tbuf = vec![0u16; (tlen + 1) as usize];
        let n = GetWindowTextW(hwnd, &mut tbuf);
        let title = String::from_utf16_lossy(&tbuf[..n.max(0) as usize]);
        if title.trim().is_empty() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Some(exe) = query_exe_name(pid) else {
            return BOOL(1);
        };
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return BOOL(1);
        }
        if rc.right - rc.left < 150 || rc.bottom - rc.top < 100 {
            return BOOL(1);
        }
        out.push((
            raw,
            SavedWindowEntry {
                exe,
                title,
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
                maximized: IsZoomed(hwnd).as_bool(),
            },
        ));
        BOOL(1)
    }
    let mut out = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub fn list_layout_snapshots() -> Vec<LayoutSnapshot> {
    let Ok(text) = std::fs::read_to_string(layouts_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_layout_snapshots(list: &[LayoutSnapshot]) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(list).map_err(|e| format!("序列化佈局失敗：{e}"))?;
    atomic_write_bytes(&layouts_path(), &json)
}

/// 擷取目前所有可見視窗位置作為命名佈局快照。
pub fn capture_layout_snapshot(name: &str) -> Result<usize, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("佈局名稱不可為空".into());
    }
    let windows: Vec<SavedWindowEntry> = collect_visible_windows().into_iter().map(|(_, e)| e).collect();
    let count = windows.len();
    let mut list = list_layout_snapshots();
    list.retain(|s| !s.name.eq_ignore_ascii_case(name));
    list.push(LayoutSnapshot { name: name.to_string(), windows });
    save_layout_snapshots(&list)?;
    Ok(count)
}

/// 還原指定名稱的工作區佈局快照。
pub fn restore_layout_snapshot(name: &str) -> Result<usize, String> {
    let list = list_layout_snapshots();
    let snap = list
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| format!("找不到佈局快照：{name}"))?;
    let mut current = collect_visible_windows();
    let mut restored = 0usize;
    for target in &snap.windows {
        let best = current
            .iter()
            .position(|(_, w)| w.exe == target.exe && w.title == target.title)
            .or_else(|| current.iter().position(|(_, w)| w.exe == target.exe));
        let Some(idx) = best else { continue };
        let (hwnd_raw, _) = current.remove(idx);
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut _);
        unsafe {
            if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let ok = SetWindowPos(
                hwnd,
                None,
                target.left,
                target.top,
                (target.right - target.left).max(150),
                (target.bottom - target.top).max(100),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .is_ok();
            if ok {
                if target.maximized {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                restored += 1;
            }
        }
    }
    Ok(restored)
}

pub fn delete_layout_snapshot(name: &str) -> Result<(), String> {
    let mut list = list_layout_snapshots();
    list.retain(|s| !s.name.eq_ignore_ascii_case(name.trim()));
    save_layout_snapshots(&list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_snap_zones_accurately() {
        let work = (0, 0, 1920, 1040);
        assert_eq!(compute_snap_rect(work, SnapZone::LeftHalf), (0, 0, 960, 1040));
        assert_eq!(compute_snap_rect(work, SnapZone::RightHalf), (960, 0, 960, 1040));
        assert_eq!(compute_snap_rect(work, SnapZone::TopLeft), (0, 0, 960, 520));
        assert_eq!(compute_snap_rect(work, SnapZone::BottomRight), (960, 520, 960, 520));
        assert_eq!(compute_snap_rect(work, SnapZone::LeftThird), (0, 0, 640, 1040));
        assert_eq!(compute_snap_rect(work, SnapZone::CenterThird), (640, 0, 640, 1040));
        assert_eq!(compute_snap_rect(work, SnapZone::RightThird), (1280, 0, 640, 1040));
        assert_eq!(compute_snap_rect(work, SnapZone::Center75), (240, 130, 1440, 780));
    }

    #[test]
    fn maps_window_rect_proportionally_across_monitors() {
        let src = (0, 0, 1920, 1080);
        let dst = (1920, 0, 4480, 1440);
        let (x, y, w, h) = map_rect_proportional((0, 0, 960, 540), src, dst);
        assert_eq!((x, y, w, h), (1920, 0, 1280, 720));
    }
}
