//! Veyntic Guard 獨立命令列入口（< 1 MB）
//! 支援模式：
//! - `--status`：顯示資料根目錄與目前 boot_state 狀態
//! - `--mode=upgrade`：等待主程式退出、備份 v2、寫入新版並啟動 Watchdog
//! - `--mode=rollback`：一鍵還原 v2 備份並重啟 v2
//! - `--mode=restore-taskbar`：強制還原 Windows 原生工作列

use std::env;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use veyntic_guard::{
    execute_rollback, execute_upgrade, load_boot_state, nexora_data_root, RollbackPlan, UpgradePlan,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_COLOR_DEFAULT,
};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_SETSTATE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetPropW, GetWindowLongPtrW, RemovePropW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, GWL_EXSTYLE, LWA_ALPHA, SW_SHOW,
    WS_EX_LAYERED,
};
use windows_core::{w, BOOL, PCWSTR};

/// Veyntic Smooth 隱藏原生工作列時所標記之視窗屬性名稱與原本分層狀態值
const SMOOTH_CLEAR_PROP: PCWSTR = w!("Smooth.Clear");
const WAS_LAYERED: isize = 2;

/// 緊急還原 Windows 原生工作列（可獨立呼叫 --restore-taskbar，或在 rollback 時順帶執行）：
/// 1. 透過 `EnumWindows` 找出所有 `Shell_TrayWnd` 與 `Shell_SecondaryTrayWnd`（支援 3 螢幕以上多副螢幕）；
/// 2. 逐一解除 `DWMWA_CLOAK`、恢復 `DWMWA_BORDER_COLOR = DWMWA_COLOR_DEFAULT`、還原 `WS_EX_LAYERED` 與完全不透明、移除殘留屬性並呼叫 `ShowWindow(SW_SHOW)`；
/// 3. 透過 `SHAppBarMessage(ABM_SETSTATE, 0)` 解除強制自動隱藏。
fn restore_native_windows_taskbar() {
    struct TrayCollector {
        bars: Vec<(HWND, bool)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let collector = &mut *(lparam.0 as *mut TrayCollector);
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            let cls = String::from_utf16_lossy(&buf[..len as usize]);
            if cls == "Shell_TrayWnd" {
                collector.bars.push((hwnd, true));
            } else if cls == "Shell_SecondaryTrayWnd" {
                collector.bars.push((hwnd, false));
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
            if (ex_style & WS_EX_LAYERED.0 as isize) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                if was != WAS_LAYERED {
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

        // 解除原生工作列強制自動隱藏狀態（ABS_AUTOHIDE -> 0）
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

fn parse_arg(args: &[String], key: &str) -> Option<String> {
    let prefix = format!("{}=", key);
    for (i, a) in args.iter().enumerate() {
        if let Some(rest) = a.strip_prefix(&prefix) {
            return Some(rest.to_string());
        }
        if a == key {
            if let Some(next) = args.get(i + 1) {
                return Some(next.clone());
            }
        }
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let data_root = parse_arg(&args, "--data-root")
        .map(PathBuf::from)
        .unwrap_or_else(nexora_data_root);
    let mode = parse_arg(&args, "--mode").unwrap_or_else(|| {
        if has_flag(&args, "--restore-taskbar") || has_flag(&args, "--restore") {
            "restore-taskbar".to_string()
        } else if has_flag(&args, "--rollback") {
            "rollback".to_string()
        } else {
            "status".to_string()
        }
    });

    match mode.as_str() {
        "restore-taskbar" => {
            restore_native_windows_taskbar();
            println!("已強制還原 Windows 原生工作列。");
        }
        "status" => {
            println!("veyntic-guard 就緒，資料根目錄：{}", data_root.display());
            if let Some(st) = load_boot_state(&data_root) {
                println!(
                    "目前狀態：arch={} version={} crash_count={} pending_health_check={}",
                    st.arch, st.version, st.crash_count, st.pending_health_check
                );
            }
        }
        "upgrade" => {
            let plan = UpgradePlan {
                wait_pid: parse_arg(&args, "--pid").and_then(|s| s.parse::<u32>().ok()),
                staging_dir: PathBuf::from(parse_arg(&args, "--staging").unwrap_or_default()),
                target_dir: PathBuf::from(parse_arg(&args, "--target").unwrap_or_default()),
                backup_v2_dir: parse_arg(&args, "--backup")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| data_root.join("Backup").join("v2")),
                data_root,
                exe_name: parse_arg(&args, "--exe").unwrap_or_else(|| "Veyntic.exe".to_string()),
                target_version: parse_arg(&args, "--version")
                    .unwrap_or_else(|| "3.6.0".to_string()),
                target_arch: parse_arg(&args, "--arch").unwrap_or_else(|| "v3".to_string()),
                launch_after: !has_flag(&args, "--no-launch"),
                health_check_secs: parse_arg(&args, "--health-secs")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(15),
            };
            if let Err(err) = execute_upgrade(&plan) {
                eprintln!("升級失敗：{}", err);
                std::process::exit(1);
            }
        }
        "rollback" => {
            restore_native_windows_taskbar();
            let plan = RollbackPlan {
                wait_pid: parse_arg(&args, "--pid").and_then(|s| s.parse::<u32>().ok()),
                target_dir: PathBuf::from(parse_arg(&args, "--target").unwrap_or_default()),
                backup_v2_dir: parse_arg(&args, "--backup")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| data_root.join("Backup").join("v2")),
                data_root,
                exe_name: parse_arg(&args, "--exe").unwrap_or_else(|| "Veyntic.exe".to_string()),
                restore_settings: has_flag(&args, "--restore-settings"),
                launch_after: !has_flag(&args, "--no-launch"),
            };
            if let Err(err) = execute_rollback(&plan) {
                eprintln!("回退失敗：{}", err);
                std::process::exit(1);
            }
        }
        other => {
            eprintln!(
                "未支援的模式：{}（可用：--mode=status | upgrade | rollback | restore-taskbar）",
                other
            );
            std::process::exit(2);
        }
    }
}
