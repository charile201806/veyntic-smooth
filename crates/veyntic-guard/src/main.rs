//! Veyntic Guard 獨立命令列入口（< 1 MB）
//! 支援模式：
//! - `--status`：顯示資料根目錄與目前 boot_state 狀態
//! - `--mode=upgrade`：等待主程式退出、備份 v2、寫入新版並啟動 Watchdog
//! - `--mode=rollback`：一鍵還原 v2 備份並重啟 v2
//! - `--mode=restore-taskbar`：強制還原 Windows 原生工作列

use std::env;
use std::path::PathBuf;
use veyntic_guard::{
    execute_rollback, execute_upgrade, load_boot_state, nexora_data_root, RollbackPlan, UpgradePlan,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, ShowWindow, SW_SHOW};
use windows_core::w;

/// 緊急還原 Windows 原生工作列（可獨立呼叫 --restore-taskbar，或在 rollback 時順帶執行）
fn restore_native_windows_taskbar() {
    unsafe {
        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !tray.is_invalid() {
                let _ = ShowWindow(tray, SW_SHOW);
            }
        }
        if let Ok(sec) = FindWindowW(w!("Shell_SecondaryTrayWnd"), None) {
            if !sec.is_invalid() {
                let _ = ShowWindow(sec, SW_SHOW);
            }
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
