//! #47 唯讀系統健康診斷中心（零改機、零輸出敏感金鑰）。

use crate::{config, ocr};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

/// 讀取目前行程記憶體佔用 `(WorkingSet MB, Private MB)`（唯讀零副作用）。
pub fn query_self_memory_mb() -> (f64, f64) {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        )
        .is_ok()
        {
            (
                pmc.WorkingSetSize as f64 / (1024.0 * 1024.0),
                pmc.PrivateUsage as f64 / (1024.0 * 1024.0),
            )
        } else {
            (0.0, 0.0)
        }
    }
}

/// #40 單次按需 TCP 連線延遲測速（免 ICMP 提權，逾時 1.5 秒）。
pub fn measure_network_latency() -> String {
    let targets = [("本機迴路", "127.0.0.1:80"), ("Cloudflare", "1.1.1.1:443"), ("Google DNS", "8.8.8.8:443")];
    let mut parts = Vec::new();
    for (name, addr) in targets {
        if let Ok(sa) = addr.parse::<SocketAddr>() {
            let t0 = Instant::now();
            match TcpStream::connect_timeout(&sa, Duration::from_millis(1500)) {
                Ok(_) => parts.push(format!("{name}: {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0)),
                Err(e) if name == "本機迴路" && e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    parts.push(format!("{name}: <1 ms"));
                }
                Err(_) => parts.push(format!("{name}: 逾時")),
            }
        }
    }
    parts.join(" ｜ ")
}

/// #40 按需單次查詢公網 IP（僅使用者手動點擊按鈕時才連線至 api.ipify.org）。
pub fn fetch_public_ip_once() -> Result<String, String> {
    let ip = crate::updater::http::fetch_text("https://api.ipify.org", 128)?;
    let trimmed = ip.trim().to_string();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("無法取得有效公網 IP".into());
    }
    Ok(trimmed)
}

/// 產生脫敏後的唯讀系統診斷報告文字（可直接複製提供除錯）。
pub fn build_diagnostic_report(
    app_version: &str,
    transfer_running: bool,
    awake_active: bool,
    translate_running: bool,
    rf_ip_count: usize,
    startup_ms: u64,
) -> String {
    let monitors = unsafe { GetSystemMetrics(SM_CMONITORS) }.max(1);
    let dpi = unsafe { GetDpiForSystem() };
    let scale_pct = (dpi as f32 / 96.0 * 100.0).round() as u32;
    let ocr_ok = ocr::is_ocr_available();
    let has_key = config::has_gemini_api_key();
    let ext_dir = config::ext_data_dir();
    let undo_exists = ext_dir.join("smartpower-undo.json").exists();
    let profiles_count = crate::profiles::list_profiles().len();
    let layouts_count = crate::window_layout::list_layout_snapshots().len();
    let notes_count = crate::sticky_notes::load_notes().len();
    let (ws_mb, priv_mb) = query_self_memory_mb();

    format!(
        "=== Veyntic 系統診斷報告（唯讀脫敏）===\n\
         版本：v{app_version}\n\
         啟動耗時：{startup_ms} ms\n\
         記憶體佔用：Working Set {ws_mb:.1} MB ｜ Private {priv_mb:.1} MB\n\
         螢幕數量：{monitors}\n\
         系統 DPI：{dpi} ({scale_pct}%)\n\
         離線 OCR (Windows.Media.Ocr)：{}\n\
         可用 RFC1918 網卡數：{rf_ip_count}\n\
         Gemini API Key（DPAPI）：{}\n\
         跨裝置快傳：{}\n\
         防休眠 Awake：{}\n\
         即時字幕：{}\n\
         SmartPower Undo 紀錄：{}\n\
         工作列配置檔數：{profiles_count}\n\
         視窗佈局快照數：{layouts_count}\n\
         桌面便利貼數：{notes_count}",
        if ocr_ok { "可用" } else { "未安裝語言包" },
        if has_key { "已設定" } else { "未設定" },
        if transfer_running { "運行中" } else { "待機" },
        if awake_active { "啟用中" } else { "關閉" },
        if translate_running { "運行中" } else { "待機" },
        if undo_exists { "存在" } else { "無殘留" },
    )
}
