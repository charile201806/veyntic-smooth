//! #28 全域快速收件匣筆記（Markdown / Obsidian 相容）。
//! 以本地時間戳條目附加寫入 `Documents\Veyntic-Inbox.md`（或使用者自訂路徑）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::Win32::System::SystemInformation::GetLocalTime;

pub fn default_inbox_path() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir());
    profile.join("Documents").join("Veyntic-Inbox.md")
}

/// 產生本地時間戳 `- [YYYY-MM-DD HH:MM] <text>` 格式條目。
pub fn format_inbox_line(year: u16, month: u16, day: u16, hour: u16, min: u16, text: &str) -> String {
    let clean = text.trim().replace("\r\n", " ").replace('\n', " ");
    format!("- [{year:04}-{month:02}-{day:02} {hour:02}:{min:02}] {clean}\n")
}

/// 附加寫入一筆快速筆記至 Markdown 收件匣，回傳實際寫入路徑。
pub fn append_inbox_note(custom_path: Option<&Path>, text: &str) -> Result<PathBuf, String> {
    if text.trim().is_empty() {
        return Err("筆記內容不可為空".into());
    }
    let path = custom_path
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(default_inbox_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建立筆記資料夾失敗：{e}"))?;
    }
    let st = unsafe { GetLocalTime() };
    let line = format_inbox_line(st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, text);
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("開啟收件匣檔案失敗：{e}"))?;
    if f.metadata().map(|m| m.len() == 0).unwrap_or(false) {
        let _ = f.write_all("# Veyntic 快速收件匣\n\n".as_bytes());
    }
    f.write_all(line.as_bytes())
        .map_err(|e| format!("寫入收件匣失敗：{e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_appends_inbox_note() {
        let line = format_inbox_line(2027, 1, 2, 19, 30, "測試\n換行");
        assert_eq!(line, "- [2027-01-02 19:30] 測試 換行\n");

        let dir = std::env::temp_dir().join(format!("veyntic_inbox_{}", std::process::id()));
        let p = dir.join("inbox.md");
        let _ = fs::remove_dir_all(&dir);
        let written = append_inbox_note(Some(&p), "第一筆筆記").unwrap();
        assert_eq!(written, p);
        let content = fs::read_to_string(&p).unwrap();
        assert!(content.contains("# Veyntic 快速收件匣"));
        assert!(content.contains("第一筆筆記"));
        let _ = fs::remove_dir_all(&dir);
    }
}
