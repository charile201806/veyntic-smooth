//! Veyntic Guard 核心引擎：
//! - 等待主行程釋放檔案鎖定（Win32 OpenProcess + WaitForSingleObject）
//! - 升級前備份 v2 執行檔與 settings.v2.bak.json，嚴格跳過 Models/ 與 Data/
//! - 原子替換目標目錄並寫入 boot_state.json
//! - 手動一鍵回退（rollback）與 15 秒存活健康檢查（連續 3 次崩潰自動回退 v2）

use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, COLORREF, HWND, LPARAM, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_COLOR_DEFAULT,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_SETSTATE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetPropW, GetWindowLongPtrW, GetWindowThreadProcessId,
    RemovePropW, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, GWL_EXSTYLE, LWA_ALPHA,
    SW_SHOW, WS_EX_LAYERED,
};
use windows_core::{w, BOOL, PCWSTR, PWSTR};

const SMOOTH_CLEAR_PROP: PCWSTR = w!("Smooth.Clear");
const WAS_PLAIN: isize = 1;

fn is_explorer_hwnd(hwnd: HWND) -> bool {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        path.ends_with("\\explorer.exe")
    }
}

/// 緊急還原 Windows 原生工作列（嚴格過濾僅處理 `explorer.exe` 所屬工作列，並僅在 `was == WAS_PLAIN` 時移除 `WS_EX_LAYERED`）。
pub fn restore_native_windows_taskbar() {
    struct TrayCollector {
        bars: Vec<(HWND, bool)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let collector = &mut *(lparam.0 as *mut TrayCollector);
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            let cls = String::from_utf16_lossy(&buf[..len as usize]);
            if (cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd") && is_explorer_hwnd(hwnd)
            {
                collector.bars.push((hwnd, cls == "Shell_TrayWnd"));
            }
        }
        BOOL(1)
    }

    let mut collector = TrayCollector { bars: Vec::new() };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut collector as *mut TrayCollector as isize),
        );

        let uncloak = BOOL(0);
        let default_border: u32 = DWMWA_COLOR_DEFAULT;
        let mut primary_tray: Option<HWND> = None;

        for (hwnd, is_primary) in collector.bars {
            if hwnd.is_invalid() {
                continue;
            }
            if is_primary && primary_tray.is_none() {
                primary_tray = Some(hwnd);
            }

            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&default_border as *const u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                (&uncloak as *const BOOL).cast::<c_void>(),
                size_of::<BOOL>() as u32,
            );

            let was = GetPropW(hwnd, SMOOTH_CLEAR_PROP).0 as isize;
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if was != 0 && (ex_style & WS_EX_LAYERED.0 as isize) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                if was == WAS_PLAIN {
                    SetWindowLongPtrW(
                        hwnd,
                        GWL_EXSTYLE,
                        ex_style & !(WS_EX_LAYERED.0 as isize),
                    );
                }
            }
            if was != 0 {
                let _ = RemovePropW(hwnd, SMOOTH_CLEAR_PROP);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        if let Some(tray) = primary_tray {
            let mut abd = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: tray,
                lParam: LPARAM(0),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }
    }
}

/// 升級與備份時絕不覆蓋或搬移的受保護資料夾名稱（小寫比對）
const PROTECTED_DIRS: &[&str] = &[
    "models",
    "data",
    "backup",
    "updatetemp",
    "sherpa-model",
    "whisper-model",
];

/// Watchdog 開機健康檢查狀態（boot_state.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootState {
    pub arch: String,
    pub version: String,
    pub crash_count: u32,
    pub pending_health_check: bool,
}

impl BootState {
    /// 連續崩潰達 3 次即觸發自動回退至 v2
    pub const MAX_CRASH_BEFORE_ROLLBACK: u32 = 3;

    pub fn should_auto_rollback(&self) -> bool {
        self.pending_health_check && self.crash_count >= Self::MAX_CRASH_BEFORE_ROLLBACK
    }
}

/// 取得 Veyntic / Nexora 共用資料根目錄（%LOCALAPPDATA%\Nexora）
pub fn nexora_data_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Nexora")
}

/// 升級參數
#[derive(Debug, Clone)]
pub struct UpgradePlan {
    pub wait_pid: Option<u32>,
    pub staging_dir: PathBuf,
    pub target_dir: PathBuf,
    pub backup_v2_dir: PathBuf,
    pub data_root: PathBuf,
    pub exe_name: String,
    pub target_version: String,
    pub target_arch: String,
    pub launch_after: bool,
    pub health_check_secs: u64,
}

/// 回退參數
#[derive(Debug, Clone)]
pub struct RollbackPlan {
    pub wait_pid: Option<u32>,
    pub target_dir: PathBuf,
    pub backup_v2_dir: PathBuf,
    pub data_root: PathBuf,
    pub exe_name: String,
    pub restore_settings: bool,
    pub launch_after: bool,
}

/// 等待指定 PID 行程結束（最多 timeout_ms 毫秒），並額外等待 300ms 確保 Windows 釋放檔案鎖定
pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
    thread::sleep(Duration::from_millis(300));
}

/// 檢查資料夾名稱是否屬於受保護的使用者資料／模型目錄
fn is_protected_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    PROTECTED_DIRS.iter().any(|p| *p == lower)
}

/// 判斷備份目標目錄是否屬於「僅首次保留」的 v2 救援備份（例如 `v2`、`v2-backup`、`backup_v2`）。
/// 若為 v3 升級備份（如 `Backup\v3-prev`），每次升級皆應覆蓋更新為升級前版本，避免後續升級備份鎖死在過舊版。
fn is_preserve_once_v2_backup(backup_dir: &Path) -> bool {
    let Some(name) = backup_dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower == "v2" || lower == "v2-backup" || lower == "backup_v2" || lower.starts_with("v2-")
}

/// 安全覆寫單一檔案（針對 Windows 正在執行或被 `--watch` 守護程序佔用的 `.exe`）：
/// 1. 先嘗試直接覆寫；
/// 2. 自第 3 次嘗試起（`attempt >= 2`），每次重試皆允許利用 Windows「更名執行中檔案」的特性將舊檔移為 `*.old`，
///    若 `*.old` 亦被鎖定則自動改用帶毫秒時間戳的 `*.old.{ms}` 閃避；
/// 3. 最多重試 20 次（總計約 5 秒）等待背景行程或防毒釋放鎖定。
fn copy_single_file_with_retry(src_path: &Path, dst_path: &Path) -> Result<(), String> {
    let mut last_err = None;
    for attempt in 0..20 {
        match fs::copy(src_path, dst_path) {
            Ok(_) => return Ok(()),
            Err(e) => {
                // 第 3 次起（attempt >= 2）每次重試都允許嘗試更名閃避，避免前一次仍短暫鎖檔後失去閃避機會
                if attempt >= 2 && dst_path.exists() {
                    if let Some(name) = dst_path.file_name().and_then(|n| n.to_str()) {
                        let primary_aside = dst_path.with_file_name(format!("{name}.old"));
                        let primary_ready =
                            !primary_aside.exists() || fs::remove_file(&primary_aside).is_ok();
                        let moved_aside =
                            if primary_ready && fs::rename(dst_path, &primary_aside).is_ok() {
                                Some(primary_aside)
                            } else {
                                // `.old` 仍被先前殘留行程鎖定時，改用帶毫秒時間戳的備用名稱閃避
                                let ms = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis())
                                    .unwrap_or(attempt as u128);
                                let stamped_aside =
                                    dst_path.with_file_name(format!("{name}.old.{ms}"));
                                if fs::rename(dst_path, &stamped_aside).is_ok() {
                                    Some(stamped_aside)
                                } else {
                                    None
                                }
                            };

                        if let Some(aside) = moved_aside {
                            if fs::copy(src_path, dst_path).is_ok() {
                                return Ok(());
                            }
                            // 複製失敗時把舊檔還原回去，避免留下空缺
                            let _ = fs::rename(&aside, dst_path);
                        }
                    }
                }
                last_err = Some(e);
                if attempt < 19 {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(format!(
        "複製檔案失敗（{} -> {}）：{}",
        src_path.display(),
        dst_path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// 遞迴複製目錄中的檔案（跳過受保護目錄），附帶重試與更名閃避以避開 `--watch` 或防毒暫時鎖定
pub fn copy_app_files_with_retry(src: &Path, dst: &Path) -> Result<usize, String> {
    if !src.exists() {
        return Err(format!("來源目錄不存在：{}", src.display()));
    }
    fs::create_dir_all(dst).map_err(|e| format!("建立目標目錄失敗：{}", e))?;
    let mut copied = 0usize;

    for entry in fs::read_dir(src).map_err(|e| format!("讀取目錄失敗：{}", e))? {
        let entry = entry.map_err(|e| format!("讀取目錄項目失敗：{}", e))?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        let src_path = entry.path();
        let dst_path = dst.join(&file_name);

        if src_path.is_dir() {
            if is_protected_dir_name(&name_str) {
                continue;
            }
            copied += copy_app_files_with_retry(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            copy_single_file_with_retry(&src_path, &dst_path)?;
            copied += 1;
        }
    }

    Ok(copied)
}

/// 取得 boot_state.json 路徑
pub fn boot_state_path(data_root: &Path) -> PathBuf {
    data_root.join("app").join("boot_state.json")
}

/// 寫入 boot_state.json
pub fn save_boot_state(data_root: &Path, state: &BootState) -> Result<(), String> {
    let path = boot_state_path(data_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建立 app 狀態目錄失敗：{}", e))?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("序列化 boot_state 失敗：{}", e))?;
    fs::write(&path, json).map_err(|e| format!("寫入 boot_state.json 失敗：{}", e))
}

/// 讀取 boot_state.json（不存在時回傳 None）
pub fn load_boot_state(data_root: &Path) -> Option<BootState> {
    let path = boot_state_path(data_root);
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 首次升級至 v3 前備份 settings.json -> settings.v2.bak.json（若已存在則保留原始 v2 快照）
pub fn backup_v2_settings_once(data_root: &Path) -> Result<bool, String> {
    let settings = data_root.join("Data").join("settings.json");
    let bak = data_root.join("Data").join("settings.v2.bak.json");
    if settings.exists() && !bak.exists() {
        fs::copy(&settings, &bak).map_err(|e| format!("備份 settings.v2.bak.json 失敗：{}", e))?;
        return Ok(true);
    }
    Ok(false)
}

/// 執行升級：等待主程式退出 -> 備份原版 v2 執行檔與設定 -> 寫入新版 -> 記錄 boot_state -> 選擇性啟動
pub fn execute_upgrade(plan: &UpgradePlan) -> Result<Option<u32>, String> {
    if let Some(pid) = plan.wait_pid {
        wait_for_process_exit(pid, 15_000);
    }

    // 升級目標為 v3 時備份當前可執行版本：
    // - 若備份目標為 v2 救援目錄（v2 / v2-backup / backup_v2），僅首次尚無備份時建立，永久保留最初 v2 備份；
    // - 若為 v3 -> v3 備份目錄（如 Backup\v3-prev），每次升級皆覆蓋更新為升級前版本。
    if plan.target_arch == "v3" && plan.target_dir.exists() {
        let backup_exe = plan.backup_v2_dir.join(&plan.exe_name);
        let should_backup =
            !is_preserve_once_v2_backup(&plan.backup_v2_dir) || !backup_exe.exists();
        if should_backup {
            copy_app_files_with_retry(&plan.target_dir, &plan.backup_v2_dir)?;
        }
        let _ = backup_v2_settings_once(&plan.data_root)?;
    }

    // 將暫存的新版檔案寫入目標目錄
    copy_app_files_with_retry(&plan.staging_dir, &plan.target_dir)?;

    // 若使用者安裝的主執行檔名不是 Veyntic.exe（例如舊版安裝的 smooth.exe），
    // 且更新包僅提供 Veyntic.exe，同步將新版 Veyntic.exe 寫入原主執行檔名確保原地升級生效
    let expected_stage_exe = plan.staging_dir.join(&plan.exe_name);
    let fallback_stage_exe = plan.staging_dir.join("Veyntic.exe");
    if !expected_stage_exe.exists() && fallback_stage_exe.exists() {
        copy_single_file_with_retry(&fallback_stage_exe, &plan.target_dir.join(&plan.exe_name))?;
    }

    // 寫入健康檢查狀態
    let state = BootState {
        arch: plan.target_arch.clone(),
        version: plan.target_version.clone(),
        crash_count: 0,
        pending_health_check: plan.target_arch == "v3",
    };
    save_boot_state(&plan.data_root, &state)?;

    if plan.launch_after {
        let primary_exe = plan.target_dir.join(&plan.exe_name);
        let exe_path = if primary_exe.exists() {
            primary_exe
        } else {
            plan.target_dir.join("Veyntic.exe")
        };
        let child = Command::new(&exe_path)
            .current_dir(&plan.target_dir)
            .creation_flags(CREATE_NEW_PROCESS_GROUP.0 | DETACHED_PROCESS.0)
            .spawn()
            .map_err(|e| format!("啟動新版主程式失敗（{}）：{}", exe_path.display(), e))?;
        let new_pid = child.id();

        if plan.target_arch == "v3" && plan.health_check_secs > 0 {
            monitor_v3_health(
                new_pid,
                plan.health_check_secs,
                &RollbackPlan {
                    wait_pid: None,
                    target_dir: plan.target_dir.clone(),
                    backup_v2_dir: plan.backup_v2_dir.clone(),
                    data_root: plan.data_root.clone(),
                    exe_name: plan.exe_name.clone(),
                    restore_settings: false,
                    launch_after: true,
                },
            )?;
        }
        return Ok(Some(new_pid));
    }

    Ok(None)
}

/// 執行回退：等待舊行程退出後還原原生工作列、還原備份執行檔，並依備份來源寫入正確 `boot_state.arch`
pub fn execute_rollback(plan: &RollbackPlan) -> Result<Option<u32>, String> {
    if let Some(pid) = plan.wait_pid {
        wait_for_process_exit(pid, 15_000);
    }
    // 在舊行程已退出後再還原 Explorer 原生工作列，避免誤抓 Veyntic 自身偽 Shell_TrayWnd
    restore_native_windows_taskbar();

    let backup_exe = plan.backup_v2_dir.join(&plan.exe_name);
    if !backup_exe.exists() {
        return Err(format!(
            "找不到可還原的 v2 備份執行檔：{}",
            backup_exe.display()
        ));
    }

    copy_app_files_with_retry(&plan.backup_v2_dir, &plan.target_dir)?;

    if plan.restore_settings {
        let bak = plan.data_root.join("Data").join("settings.v2.bak.json");
        let dst = plan.data_root.join("Data").join("settings.json");
        if bak.exists() {
            fs::copy(&bak, &dst).map_err(|e| format!("還原 settings.json 失敗：{}", e))?;
        }
    }

    let is_v3_prev = plan
        .backup_v2_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("v3-prev"));
    let rolled_state = BootState {
        arch: if is_v3_prev { "v3" } else { "v2" }.to_string(),
        version: "rollback".to_string(),
        crash_count: 0,
        pending_health_check: false,
    };
    save_boot_state(&plan.data_root, &rolled_state)?;

    if plan.launch_after {
        let exe_path = plan.target_dir.join(&plan.exe_name);
        let child = Command::new(&exe_path)
            .current_dir(&plan.target_dir)
            .creation_flags(CREATE_NEW_PROCESS_GROUP.0 | DETACHED_PROCESS.0)
            .spawn()
            .map_err(|e| format!("重啟 v2 主程式失敗（{}）：{}", exe_path.display(), e))?;
        return Ok(Some(child.id()));
    }

    Ok(None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlyExitState {
    Survived,
    CleanExit,
    CrashedEarly,
}

/// 依行程結束碼判定早期退出狀態：exit code == 0 視為正常退出，絕不當成閃退誤觸自動降版。
pub fn classify_exit_code(exit_code: u32) -> EarlyExitState {
    if exit_code == 0 {
        EarlyExitState::CleanExit
    } else {
        EarlyExitState::CrashedEarly
    }
}

/// 等待指定行程至多 `health_secs` 秒，回傳早期退出狀態。
fn wait_and_check_early_exit(pid: u32, health_secs: u64) -> EarlyExitState {
    if pid == 0 {
        return EarlyExitState::CrashedEarly;
    }
    let deadline = Instant::now() + Duration::from_secs(health_secs);
    unsafe {
        let Ok(handle) = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) else {
            return EarlyExitState::CrashedEarly;
        };
        let mut exit_state = EarlyExitState::Survived;
        while Instant::now() < deadline {
            let rem = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(500) as u32;
            let wait_res = WaitForSingleObject(handle, rem);
            if wait_res == WAIT_OBJECT_0 {
                let mut code: u32 = 1;
                if GetExitCodeProcess(handle, &mut code).is_ok() {
                    exit_state = classify_exit_code(code);
                } else {
                    exit_state = EarlyExitState::CrashedEarly;
                }
                break;
            }
        }
        let _ = CloseHandle(handle);
        exit_state
    }
}

/// 監控 v3 啟動後是否穩定存活達 `health_secs` 秒；
/// 若於期限內正常結束（exit code 0），立即視為成功結束不強制重啟或回滾；
/// 若非零結束碼提早閃退，累計至 3 次立即觸發自動回滾並還原原生工作列。
pub fn monitor_v3_health(
    pid: u32,
    health_secs: u64,
    rollback_plan: &RollbackPlan,
) -> Result<bool, String> {
    let mut current_pid = Some(pid);

    loop {
        let outcome = match current_pid {
            Some(watch_pid) => wait_and_check_early_exit(watch_pid, health_secs),
            None => EarlyExitState::CrashedEarly,
        };

        let mut state = load_boot_state(&rollback_plan.data_root).unwrap_or(BootState {
            arch: "v3".to_string(),
            version: "3.6.0".to_string(),
            crash_count: 0,
            pending_health_check: true,
        });

        match outcome {
            EarlyExitState::Survived | EarlyExitState::CleanExit => {
                state.crash_count = 0;
                state.pending_health_check = false;
                save_boot_state(&rollback_plan.data_root, &state)?;
                return Ok(true);
            }
            EarlyExitState::CrashedEarly => {}
        }

        // 提早閃退：累計崩潰次數並立即落盤
        state.crash_count = state.crash_count.saturating_add(1);
        state.pending_health_check = true;
        save_boot_state(&rollback_plan.data_root, &state)?;

        if state.should_auto_rollback() {
            let _ = execute_rollback(rollback_plan)?;
            return Ok(false);
        }

        // 尚未達自動回滾門檻：短暫緩衝後於 Watchdog 內重試啟動新版並繼續監控
        thread::sleep(Duration::from_millis(500));
        let primary_exe = rollback_plan.target_dir.join(&rollback_plan.exe_name);
        let exe_path = if primary_exe.exists() {
            primary_exe
        } else {
            rollback_plan.target_dir.join("Veyntic.exe")
        };
        current_pid = Command::new(&exe_path)
            .current_dir(&rollback_plan.target_dir)
            .creation_flags(CREATE_NEW_PROCESS_GROUP.0 | DETACHED_PROCESS.0)
            .spawn()
            .ok()
            .map(|c| c.id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_sandbox(tag: &str) -> PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("veyntic_guard_test_{}_{}", tag, ts));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn upgrade_and_rollback_preserve_models_and_restore_v2() {
        let root = make_temp_sandbox("upgrade_rollback");
        let target = root.join("current");
        let staging = root.join("staging");
        let backup = root.join("backup_v2");
        let data_root = root.join("data_root");

        // 模擬既有 v2 安裝目錄（含受保護 Models）與 settings.json
        fs::create_dir_all(target.join("Models")).unwrap();
        fs::write(target.join("Veyntic.exe"), b"V2_WPF_BINARY").unwrap();
        fs::write(target.join("Models").join("whisper.bin"), b"BIG_MODEL").unwrap();

        fs::create_dir_all(data_root.join("Data")).unwrap();
        fs::write(
            data_root.join("Data").join("settings.json"),
            r#"{"Schema":2,"Language":"zh-TW"}"#,
        )
        .unwrap();

        // 模擬 v3 Rust 暫存包
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("Veyntic.exe"), b"V3_RUST_BINARY").unwrap();

        // 1. 執行升級至 v3
        execute_upgrade(&UpgradePlan {
            wait_pid: None,
            staging_dir: staging.clone(),
            target_dir: target.clone(),
            backup_v2_dir: backup.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            target_version: "3.6.0".to_string(),
            target_arch: "v3".to_string(),
            launch_after: false,
            health_check_secs: 0,
        })
        .unwrap();

        assert_eq!(
            fs::read(target.join("Veyntic.exe")).unwrap(),
            b"V3_RUST_BINARY"
        );
        assert_eq!(
            fs::read(backup.join("Veyntic.exe")).unwrap(),
            b"V2_WPF_BINARY"
        );
        assert!(
            !backup.join("Models").exists(),
            "備份時不應複製大型 Models 目錄"
        );
        assert!(data_root.join("Data").join("settings.v2.bak.json").exists());

        // 2. 模擬 v3 修改了 settings.json 後，使用者一鍵回退並勾選還原設定
        fs::write(
            data_root.join("Data").join("settings.json"),
            r#"{"Schema":2,"v3_ext":{"theme":"oled"}}"#,
        )
        .unwrap();

        execute_rollback(&RollbackPlan {
            wait_pid: None,
            target_dir: target.clone(),
            backup_v2_dir: backup.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            restore_settings: true,
            launch_after: false,
        })
        .unwrap();

        assert_eq!(
            fs::read(target.join("Veyntic.exe")).unwrap(),
            b"V2_WPF_BINARY"
        );
        assert_eq!(
            fs::read(target.join("Models").join("whisper.bin")).unwrap(),
            b"BIG_MODEL"
        );
        let restored = fs::read_to_string(data_root.join("Data").join("settings.json")).unwrap();
        assert!(restored.contains("zh-TW"));

        let state = load_boot_state(&data_root).unwrap();
        assert_eq!(state.arch, "v2");
        assert!(!state.pending_health_check);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn watchdog_triggers_auto_rollback_on_third_early_crash() {
        let root = make_temp_sandbox("watchdog");
        let target = root.join("current");
        let backup = root.join("backup_v2");
        let data_root = root.join("data_root");

        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&backup).unwrap();
        fs::write(target.join("Veyntic.exe"), b"V3_BROKEN").unwrap();
        fs::write(backup.join("Veyntic.exe"), b"V2_SAFE").unwrap();

        // 預設已崩潰 2 次，下一次提早退出（第 3 次）應自動回退 v2
        save_boot_state(
            &data_root,
            &BootState {
                arch: "v3".to_string(),
                version: "3.6.0".to_string(),
                crash_count: 2,
                pending_health_check: true,
            },
        )
        .unwrap();

        // 啟動一個立刻退出的短命行程模擬 v3 閃退
        let mut child = Command::new("cmd")
            .args(["/C", "exit", "1"])
            .spawn()
            .unwrap();
        let pid = child.id();

        let rollback_plan = RollbackPlan {
            wait_pid: None,
            target_dir: target.clone(),
            backup_v2_dir: backup.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            restore_settings: false,
            launch_after: false,
        };

        let healthy = monitor_v3_health(pid, 3, &rollback_plan).unwrap();
        let _ = child.wait();

        assert!(!healthy);
        assert_eq!(
            fs::read(target.join("Veyntic.exe")).unwrap(),
            b"V2_SAFE",
            "連續 3 次提早崩潰後應自動還原 v2 執行檔"
        );
        let state = load_boot_state(&data_root).unwrap();
        assert_eq!(state.arch, "v2");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn v3_prev_backup_is_overwritten_on_subsequent_upgrades() {
        let root = make_temp_sandbox("v3_prev_refresh");
        let target = root.join("current");
        let staging = root.join("staging");
        let backup_v3 = root.join("Backup").join("v3-prev");
        let data_root = root.join("data_root");

        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&staging).unwrap();
        fs::write(target.join("Veyntic.exe"), b"V3_7_0").unwrap();
        fs::write(staging.join("Veyntic.exe"), b"V3_8_0").unwrap();

        // 第一次 v3 -> v3 升級：v3-prev 應為 3.7.0
        execute_upgrade(&UpgradePlan {
            wait_pid: None,
            staging_dir: staging.clone(),
            target_dir: target.clone(),
            backup_v2_dir: backup_v3.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            target_version: "3.8.0".to_string(),
            target_arch: "v3".to_string(),
            launch_after: false,
            health_check_secs: 0,
        })
        .unwrap();
        assert_eq!(fs::read(backup_v3.join("Veyntic.exe")).unwrap(), b"V3_7_0");

        // 第二次 v3 -> v3 升級：v3-prev 應覆蓋更新為 3.8.0，而非鎖死在 3.7.0
        fs::write(staging.join("Veyntic.exe"), b"V3_9_0").unwrap();
        execute_upgrade(&UpgradePlan {
            wait_pid: None,
            staging_dir: staging.clone(),
            target_dir: target.clone(),
            backup_v2_dir: backup_v3.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            target_version: "3.9.0".to_string(),
            target_arch: "v3".to_string(),
            launch_after: false,
            health_check_secs: 0,
        })
        .unwrap();
        assert_eq!(fs::read(target.join("Veyntic.exe")).unwrap(), b"V3_9_0");
        assert_eq!(fs::read(backup_v3.join("Veyntic.exe")).unwrap(), b"V3_8_0");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn watchdog_retries_from_zero_crashes_and_triggers_auto_rollback() {
        let root = make_temp_sandbox("watchdog_retry");
        let target = root.join("current");
        let backup = root.join("Backup").join("v3-prev");
        let data_root = root.join("data_root");

        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&backup).unwrap();
        // 放入無效執行檔內容模擬新版啟動即失敗，備份為可用舊版
        fs::write(target.join("Veyntic.exe"), b"V3_CORRUPTED").unwrap();
        fs::write(backup.join("Veyntic.exe"), b"V3_PREV_SAFE").unwrap();

        save_boot_state(
            &data_root,
            &BootState {
                arch: "v3".to_string(),
                version: "3.9.0".to_string(),
                crash_count: 0,
                pending_health_check: true,
            },
        )
        .unwrap();

        let mut child = Command::new("cmd")
            .args(["/C", "exit", "1"])
            .spawn()
            .unwrap();
        let pid = child.id();

        let rollback_plan = RollbackPlan {
            wait_pid: None,
            target_dir: target.clone(),
            backup_v2_dir: backup.clone(),
            data_root: data_root.clone(),
            exe_name: "Veyntic.exe".to_string(),
            restore_settings: false,
            launch_after: false,
        };

        // 從 crash_count = 0 開始，Watchdog 應自動重試累計至 3 次並觸發自動回滾
        let healthy = monitor_v3_health(pid, 2, &rollback_plan).unwrap();
        let _ = child.wait();

        assert!(!healthy);
        assert_eq!(
            fs::read(target.join("Veyntic.exe")).unwrap(),
            b"V3_PREV_SAFE"
        );
        let rolled = load_boot_state(&data_root).unwrap();
        assert_eq!(rolled.arch, "v3");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clean_exit_code_zero_is_not_classified_as_crash() {
        assert_eq!(classify_exit_code(0), EarlyExitState::CleanExit);
        assert_eq!(classify_exit_code(1), EarlyExitState::CrashedEarly);
        assert_eq!(classify_exit_code(0xC000_0005), EarlyExitState::CrashedEarly);
    }
}
