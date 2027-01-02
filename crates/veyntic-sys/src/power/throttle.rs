//! 一鍵自動背景程序降權引擎（opt-out 智慧防誤傷模式）
//! - 自動將非前景且不受保護之背景程序降為 `BELOW_NORMAL_PRIORITY_CLASS`
//! - 回到前景或開始發聲時立即恢復 `NORMAL_PRIORITY_CLASS`
//! - 內建硬性保護名單：前景程序、自身程序、系統安全、IME、正在發聲的音訊程序（WASAPI）、
//!   通訊通話軟體、主要瀏覽器、編譯與影音重載工具，以及使用者自訂保護名單。

use crate::power::audio_guard::active_audio_session_pids;
use crate::power::undo::{UndoKind, UndoRecord, UndoStore};
use crate::window_rules::{normalize_exe_name, query_process_image_path};
use std::collections::HashSet;
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetPriorityClass, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, SetPriorityClass,
    BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// 內建系統安全與防毒保護名單
const SECURITY_PROTECTED: &[&str] = &[
    "msmpeng.exe",
    "nissrv.exe",
    "securityhealthsystray.exe",
    "securityhealthservice.exe",
    "smartscreen.exe",
    "mpdefendercoreservice.exe",
    "audiodg.exe",
];

/// 內建輸入法（IME）保護名單
const IME_PROTECTED: &[&str] = &[
    "ctfmon.exe",
    "chsime.exe",
    "chtime.exe",
    "textinputhost.exe",
    "msctfmonitor.exe",
    "imebroker.exe",
    "imjpds.exe",
];

/// 內建通訊與語音會議軟體保護名單
const COMMUNICATION_PROTECTED: &[&str] = &[
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "line.exe",
    "teams.exe",
    "ms-teams.exe",
    "zoom.exe",
    "telegram.exe",
    "slack.exe",
    "skype.exe",
    "webex.exe",
    "wechat.exe",
];

/// 內建主要瀏覽器保護名單
const BROWSER_PROTECTED: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
];

/// 內建編譯與影音重載工具保護名單
const HEAVY_WORKLOAD_PROTECTED: &[&str] = &[
    "cargo.exe",
    "rustc.exe",
    "rust-analyzer.exe",
    "msbuild.exe",
    "devenv.exe",
    "csc.exe",
    "cl.exe",
    "link.exe",
    "dotnet.exe",
    "obs64.exe",
    "obs32.exe",
    "ffmpeg.exe",
    "handbrakecli.exe",
    "blender.exe",
    "resolve.exe",
    "afterfx.exe",
    "adobe premiere pro.exe",
    "unrealeditor.exe",
    "unity.exe",
];

/// 程序保護判定輸入資訊（純資料結構，利於單元測試）
#[derive(Debug, Clone)]
pub struct ProcessCheckContext<'a> {
    pub pid: u32,
    pub self_pid: u32,
    pub foreground_pid: u32,
    pub exe_name: &'a str,
    pub exe_path: &'a str,
    pub windows_dir: &'a str,
    pub active_audio_pids: &'a HashSet<u32>,
    pub user_protected: &'a [String],
}

/// 保護原因列舉
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionReason {
    SystemOrSelfPid,
    ForegroundWindow,
    WindowsSystemPath,
    SecurityOrIme,
    ActiveAudioSession,
    CommunicationApp,
    Browser,
    HeavyWorkloadTool,
    UserCustomList,
}

/// 判斷程序是否受硬性保護（受保護則絕不降權，若曾被降權亦須立即還原）。
pub fn check_process_protection(ctx: &ProcessCheckContext<'_>) -> Option<ProtectionReason> {
    if ctx.pid == 0 || ctx.pid == 4 || ctx.pid == ctx.self_pid {
        return Some(ProtectionReason::SystemOrSelfPid);
    }
    if ctx.pid == ctx.foreground_pid {
        return Some(ProtectionReason::ForegroundWindow);
    }
    if ctx.active_audio_pids.contains(&ctx.pid) {
        return Some(ProtectionReason::ActiveAudioSession);
    }
    if !ctx.windows_dir.is_empty()
        && ctx
            .exe_path
            .to_ascii_lowercase()
            .starts_with(&ctx.windows_dir.to_ascii_lowercase())
    {
        return Some(ProtectionReason::WindowsSystemPath);
    }

    let name = normalize_exe_name(ctx.exe_name).to_ascii_lowercase();
    if name.is_empty() {
        return Some(ProtectionReason::WindowsSystemPath);
    }
    if SECURITY_PROTECTED.contains(&name.as_str()) || IME_PROTECTED.contains(&name.as_str()) {
        return Some(ProtectionReason::SecurityOrIme);
    }
    if COMMUNICATION_PROTECTED.contains(&name.as_str()) {
        return Some(ProtectionReason::CommunicationApp);
    }
    if BROWSER_PROTECTED.contains(&name.as_str()) {
        return Some(ProtectionReason::Browser);
    }
    if HEAVY_WORKLOAD_PROTECTED.contains(&name.as_str()) {
        return Some(ProtectionReason::HeavyWorkloadTool);
    }
    if ctx.user_protected.iter().any(|u| {
        let rule = normalize_exe_name(u);
        if rule.is_empty() {
            return false;
        }
        let stem = name.strip_suffix(".exe").unwrap_or(&name);
        let rule_stem = rule.strip_suffix(".exe").unwrap_or(&rule);
        rule.eq_ignore_ascii_case(&name) || rule_stem.eq_ignore_ascii_case(stem)
    }) {
        return Some(ProtectionReason::UserCustomList);
    }
    None
}

/// 執行一輪一鍵自動背景程序降權與即時還原：
/// 1. 若某已降權程序回到前景或開始發聲（或被加入保護名單），立即還原為 `NORMAL_PRIORITY_CLASS`；
/// 2. 將其餘非前景且不受保護之 `NORMAL_PRIORITY_CLASS` 程序安全降權為 `BELOW_NORMAL_PRIORITY_CLASS`。
/// 回傳目前正被降權的程序數量。
pub fn sync_background_priorities(undo: &mut UndoStore, user_protected: &[String]) -> usize {
    let fg_pid = get_foreground_pid();
    let self_pid = std::process::id();
    let audio_pids = active_audio_session_pids();
    let win_dir = windows_directory();

    // 第一階段：檢查既有已降權紀錄，若已回前景／發聲／受保護／已結束則立刻還原並移除紀錄
    let existing: Vec<UndoRecord> = undo
        .records()
        .iter()
        .filter(|r| r.kind == UndoKind::Priority)
        .cloned()
        .collect();

    for rec in existing {
        let Some((pid, expected_create, expected_exe)) = parse_priority_target(&rec.target) else {
            let _ = undo.remove_and_persist(UndoKind::Priority, &rec.target);
            continue;
        };

        let exe_name = normalize_exe_name(&expected_exe);
        let ctx = ProcessCheckContext {
            pid,
            self_pid,
            foreground_pid: fg_pid,
            exe_name: &exe_name,
            exe_path: &expected_exe,
            windows_dir: &win_dir,
            active_audio_pids: &audio_pids,
            user_protected,
        };

        let still_alive = verify_process_identity_by_pid(pid, expected_create, &expected_exe);
        if !still_alive {
            let _ = undo.remove_and_persist(UndoKind::Priority, &rec.target);
            continue;
        }
        if check_process_protection(&ctx).is_some() {
            // 僅在確認還原成功（或行程已不存在）時才移除 Undo 紀錄，避免暫時性失敗遺失追蹤
            if restore_priority_record(&rec).is_ok() {
                let _ = undo.remove_and_persist(UndoKind::Priority, &rec.target);
            }
        }
    }

    // 第二階段：列舉執行中程序，對非前景且不受保護之 NORMAL 程序套用 BELOW_NORMAL
    for pid in enumerate_process_pids() {
        let Some(exe_path) = query_process_image_path(pid) else {
            continue;
        };
        let exe_name = normalize_exe_name(&exe_path);
        let ctx = ProcessCheckContext {
            pid,
            self_pid,
            foreground_pid: fg_pid,
            exe_name: &exe_name,
            exe_path: &exe_path,
            windows_dir: &win_dir,
            active_audio_pids: &audio_pids,
            user_protected,
        };
        if check_process_protection(&ctx).is_some() {
            continue;
        }
        let Some(create_ticks) = query_process_create_time(pid) else {
            continue;
        };
        let target_key = format_priority_target(pid, create_ticks, &exe_path);
        if undo.find(UndoKind::Priority, Some(&target_key)).is_some() {
            continue;
        }
        let _ = lower_process_priority_with_undo(pid, create_ticks, &exe_path, &target_key, undo);
    }

    undo.records()
        .iter()
        .filter(|r| r.kind == UndoKind::Priority)
        .count()
}

/// 還原單筆程序優先權紀錄（於單一 OpenProcess handle 上精確核對啟動時間與執行檔路徑，採 Fail-Closed）
pub fn restore_priority_record(rec: &UndoRecord) -> Result<(), String> {
    if rec.kind != UndoKind::Priority {
        return Ok(());
    }
    let Some((pid, expected_create, expected_exe)) = parse_priority_target(&rec.target) else {
        return Ok(());
    };
    unsafe {
        let Ok(handle) = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
            false,
            pid,
        ) else {
            return Ok(());
        };
        // 於同一 handle 上 Fail-Closed 驗證 PID 建立時間（精確相等）與映像路徑，根除 PID 重用 TOCTOU
        let same_identity = query_handle_create_time(handle) == Some(expected_create)
            && query_handle_image_path(handle)
                .is_some_and(|p| p.eq_ignore_ascii_case(&expected_exe));
        let set_res = if same_identity && GetPriorityClass(handle) == rec.new_value {
            SetPriorityClass(
                handle,
                windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(rec.old_value),
            )
        } else {
            Ok(())
        };
        let _ = CloseHandle(handle);
        set_res.map_err(|e| format!("還原程序 PID {pid} 優先權失敗：{e}"))?;
    }
    Ok(())
}

fn lower_process_priority_with_undo(
    pid: u32,
    expected_create: u64,
    expected_exe: &str,
    target_key: &str,
    undo: &mut UndoStore,
) -> Result<(), String> {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
            false,
            pid,
        )
        .map_err(|_| "無法開啟程序權限".to_string())?;

        // 於同一 handle 上再次確認身分，徹底消除列舉與降權之間的 PID 重用 TOCTOU
        let same_identity = query_handle_create_time(handle) == Some(expected_create)
            && query_handle_image_path(handle)
                .is_some_and(|p| p.eq_ignore_ascii_case(expected_exe));
        if !same_identity {
            let _ = CloseHandle(handle);
            return Ok(());
        }

        let current = GetPriorityClass(handle);
        // 僅對標準 NORMAL_PRIORITY_CLASS 進行溫和降權，絕不碰高優先權或已低於標準的程序
        if current != NORMAL_PRIORITY_CLASS.0 {
            let _ = CloseHandle(handle);
            return Ok(());
        }

        let record = UndoRecord {
            kind: UndoKind::Priority,
            target: target_key.to_string(),
            old_value: NORMAL_PRIORITY_CLASS.0,
            new_value: BELOW_NORMAL_PRIORITY_CLASS.0,
        };

        // Write-Ahead Undo：先落盤再修改
        if let Err(err) = undo.push_and_persist(record) {
            let _ = CloseHandle(handle);
            return Err(err);
        }

        let set_ok = SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS).is_ok();
        let verified = if set_ok {
            GetPriorityClass(handle) == BELOW_NORMAL_PRIORITY_CLASS.0
        } else {
            false
        };
        let _ = CloseHandle(handle);

        if !verified {
            let _ = undo.remove_and_persist(UndoKind::Priority, target_key);
            return Err("變更程序優先權失敗或回讀不符".to_string());
        }
    }
    Ok(())
}

fn format_priority_target(pid: u32, create_ticks: u64, exe_path: &str) -> String {
    format!("{pid}|{create_ticks}|{exe_path}")
}

fn parse_priority_target(target: &str) -> Option<(u32, u64, String)> {
    let mut parts = target.splitn(3, '|');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let create = parts.next()?.parse::<u64>().ok()?;
    let exe = parts.next()?.to_string();
    Some((pid, create, exe))
}

unsafe fn query_handle_create_time(handle: windows::Win32::Foundation::HANDLE) -> Option<u64> {
    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
        .ok()
        .map(|_| ((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64))
}

unsafe fn query_handle_image_path(handle: windows::Win32::Foundation::HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    QueryFullProcessImageNameW(
        handle,
        windows::Win32::System::Threading::PROCESS_NAME_WIN32,
        windows::core::PWSTR(buf.as_mut_ptr()),
        &mut len,
    )
    .ok()?;
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

fn verify_process_identity_by_pid(pid: u32, expected_create: u64, expected_exe: &str) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let same = query_handle_create_time(handle) == Some(expected_create)
            && query_handle_image_path(handle)
                .is_some_and(|p| p.eq_ignore_ascii_case(expected_exe));
        let _ = CloseHandle(handle);
        same
    }
}

fn query_process_create_time(pid: u32) -> Option<u64> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let res = query_handle_create_time(handle);
        let _ = CloseHandle(handle);
        res
    }
}

fn enumerate_process_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID != 0 {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

fn get_foreground_pid() -> u32 {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid
    }
}

fn windows_directory() -> String {
    std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_process_rules_cover_all_safety_categories() {
        let mut audio_pids = HashSet::new();
        audio_pids.insert(5555);
        let user_list = vec!["my-custom-tool.exe".to_string()];

        let make_ctx = |pid: u32, fg: u32, exe: &'static str, path: &'static str| {
            ProcessCheckContext {
                pid,
                self_pid: 100,
                foreground_pid: fg,
                exe_name: exe,
                exe_path: path,
                windows_dir: "C:\\Windows",
                active_audio_pids: &audio_pids,
                user_protected: &user_list,
            }
        };

        // 前景保護
        assert_eq!(
            check_process_protection(&make_ctx(200, 200, "app.exe", "D:\\Apps\\app.exe")),
            Some(ProtectionReason::ForegroundWindow)
        );
        // WASAPI 發聲音訊保護
        assert_eq!(
            check_process_protection(&make_ctx(5555, 200, "spotify.exe", "D:\\Apps\\spotify.exe")),
            Some(ProtectionReason::ActiveAudioSession)
        );
        // 系統安全與 IME 保護
        assert_eq!(
            check_process_protection(&make_ctx(301, 200, "MsMpEng.exe", "D:\\Sec\\MsMpEng.exe")),
            Some(ProtectionReason::SecurityOrIme)
        );
        assert_eq!(
            check_process_protection(&make_ctx(302, 200, "ctfmon.exe", "D:\\IME\\ctfmon.exe")),
            Some(ProtectionReason::SecurityOrIme)
        );
        // 通訊軟體保護
        assert_eq!(
            check_process_protection(&make_ctx(303, 200, "Discord.exe", "D:\\App\\Discord.exe")),
            Some(ProtectionReason::CommunicationApp)
        );
        assert_eq!(
            check_process_protection(&make_ctx(304, 200, "LINE.exe", "D:\\App\\LINE.exe")),
            Some(ProtectionReason::CommunicationApp)
        );
        // 瀏覽器與編譯/影音重載保護
        assert_eq!(
            check_process_protection(&make_ctx(305, 200, "chrome.exe", "D:\\App\\chrome.exe")),
            Some(ProtectionReason::Browser)
        );
        assert_eq!(
            check_process_protection(&make_ctx(306, 200, "cargo.exe", "D:\\Rust\\cargo.exe")),
            Some(ProtectionReason::HeavyWorkloadTool)
        );
        assert_eq!(
            check_process_protection(&make_ctx(307, 200, "obs64.exe", "D:\\OBS\\obs64.exe")),
            Some(ProtectionReason::HeavyWorkloadTool)
        );
        // 使用者自訂保護名單（含省略 .exe 後綴）
        assert_eq!(
            check_process_protection(&make_ctx(
                308,
                200,
                "MY-CUSTOM-TOOL.EXE",
                "D:\\Tool\\my-custom-tool.exe"
            )),
            Some(ProtectionReason::UserCustomList)
        );
        let mut ctx_stem = make_ctx(309, 200, "spotify.exe", "D:\\App\\spotify.exe");
        let custom_stem = vec!["spotify".to_string()];
        ctx_stem.user_protected = &custom_stem;
        assert_eq!(
            check_process_protection(&ctx_stem),
            Some(ProtectionReason::UserCustomList)
        );
        // 一般背景非關鍵程式可安全降權
        assert_eq!(
            check_process_protection(&make_ctx(400, 200, "notepad.exe", "D:\\Tools\\notepad.exe")),
            None
        );
    }
}
