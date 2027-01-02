//! #6 工作階段時間軸日誌（被動附加記錄待辦完成與計時結束，零背景輪詢）。

use crate::config::ext_data_dir;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub fn worklog_dir() -> PathBuf {
    ext_data_dir().join("worklog")
}

pub fn today_worklog_path() -> PathBuf {
    let st = unsafe { GetLocalTime() };
    worklog_dir().join(format!("{:04}-{:02}-{:02}.md", st.wYear, st.wMonth, st.wDay))
}

/// 附加一筆工作誌紀錄至今日 Markdown 檔（`%LOCALAPPDATA%\VeynticSmooth\worklog\YYYY-MM-DD.md`）。
pub fn append_entry(category: &str, text: &str) -> Result<(), String> {
    let clean = text.replace(['\r', '\n'], " ").trim().to_string();
    if clean.is_empty() {
        return Ok(());
    }
    let dir = worklog_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("建立工作誌目錄失敗：{e}"))?;
    let st = unsafe { GetLocalTime() };
    let path = dir.join(format!("{:04}-{:02}-{:02}.md", st.wYear, st.wMonth, st.wDay));
    let is_new = !path.exists();
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("開啟工作誌失敗：{e}"))?;
    if is_new {
        let _ = writeln!(f, "# Veyntic 工作回顧（{:04}-{:02}-{:02}）\n", st.wYear, st.wMonth, st.wDay);
    }
    writeln!(f, "- [{:02}:{:02}] [{}] {}", st.wHour, st.wMinute, category, clean)
        .map_err(|e| format!("寫入工作誌失敗：{e}"))?;
    Ok(())
}

/// 讀取今日工作誌 Markdown 內容。
pub fn read_today_markdown() -> Result<String, String> {
    let path = today_worklog_path();
    if !path.exists() {
        return Ok("今日尚無工作誌紀錄（完成待辦或計時器時會自動紀錄）。".into());
    }
    fs::read_to_string(&path).map_err(|e| format!("讀取工作誌失敗：{e}"))
}
