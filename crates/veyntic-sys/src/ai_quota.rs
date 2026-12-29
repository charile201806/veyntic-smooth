//! Antigravity 額度本機設定與手動校準模組
//! - **嚴格遵守存取邊界**：絕不探測任何未公開本機 Port 或讀取私有內部狀態檔。
//! - 透過合法公開的本機 JSON 檔案 `%LOCALAPPDATA%\VeynticSmooth\antigravity-quota.json`
//!   保存使用者校準或匯入的額度視窗（`label`, `used`, `resets_at`, `length`）。
//! - 可選透過官方公開命令 `agy --version` 偵測是否已安裝 Antigravity CLI。

use crate::config::{atomic_write_bytes, ext_data_dir};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// 預設 5 小時視窗長度（秒）
pub const FIVE_HOUR_WINDOW_SECS: u64 = 5 * 60 * 60;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 單一額度視窗資料（與 Smooth AI 額度島嶼視窗欄位對齊）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntigravityQuotaWindow {
    /// 視窗名稱（例如 `"5 小時額度"`、`"每週額度"`）
    pub label: String,
    /// 已使用比例（`0.0` ~ `1.0`）
    pub used: f32,
    /// 重設時間（Unix Epoch 秒數，`0` 表示未指定）
    pub resets_at: i64,
    /// 視窗總長度（秒，預設 `18000` 即 5 小時）
    pub length: u64,
}

impl AntigravityQuotaWindow {
    /// 取得已使用百分比（0 ~ 100）
    pub fn used_percent(&self) -> f32 {
        (self.used.clamp(0.0, 1.0)) * 100.0
    }

    /// 計算距離重設剩餘秒數（若已過期或未設定則回傳 `0`）
    pub fn remaining_secs(&self, now_unix: i64) -> u64 {
        if self.resets_at <= now_unix {
            0
        } else {
            (self.resets_at - now_unix) as u64
        }
    }
}

/// `%LOCALAPPDATA%\VeynticSmooth\antigravity-quota.json` 頂層結構
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntigravityQuotaData {
    /// 最後更新時間（Unix Epoch 秒數）
    #[serde(default)]
    pub updated_at: i64,
    /// 額度視窗清單
    #[serde(default)]
    pub windows: Vec<AntigravityQuotaWindow>,
}

impl Default for AntigravityQuotaData {
    fn default() -> Self {
        Self {
            updated_at: 0,
            windows: vec![AntigravityQuotaWindow {
                label: "5 小時額度".to_string(),
                used: 0.0,
                resets_at: 0,
                length: FIVE_HOUR_WINDOW_SECS,
            }],
        }
    }
}

impl AntigravityQuotaData {
    /// 快速手動校準第一個（5 小時）視窗的已用百分比（0–100）與重設倒數秒數
    pub fn calibrate_primary(&mut self, used_percent: f32, reset_in_secs: u64) {
        let now = unix_now();
        self.updated_at = now;
        let used = (used_percent / 100.0).clamp(0.0, 1.0);
        let resets_at = if reset_in_secs == 0 {
            0
        } else {
            now.saturating_add(reset_in_secs as i64)
        };
        if let Some(first) = self.windows.first_mut() {
            first.used = used;
            first.resets_at = resets_at;
            if first.length == 0 {
                first.length = FIVE_HOUR_WINDOW_SECS;
            }
        } else {
            self.windows.push(AntigravityQuotaWindow {
                label: "5 小時額度".to_string(),
                used,
                resets_at,
                length: FIVE_HOUR_WINDOW_SECS,
            });
        }
    }

    /// 取得主要視窗（通常為 5 小時額度）
    pub fn primary_window(&self) -> Option<&AntigravityQuotaWindow> {
        self.windows.first()
    }
}

/// 取得 `%LOCALAPPDATA%\VeynticSmooth\antigravity-quota.json` 檔案路徑
pub fn antigravity_quota_path() -> PathBuf {
    ext_data_dir().join("antigravity-quota.json")
}

/// 讀取預設路徑的 Antigravity 額度資料（不存在或格式無效時回傳乾淨預設值）
pub fn load_antigravity_quota() -> AntigravityQuotaData {
    load_antigravity_quota_from(&antigravity_quota_path())
}

/// 從指定路徑讀取 Antigravity 額度資料
pub fn load_antigravity_quota_from(path: &Path) -> AntigravityQuotaData {
    let Ok(raw) = fs::read_to_string(path) else {
        return AntigravityQuotaData::default();
    };
    let mut parsed: AntigravityQuotaData =
        serde_json::from_str(&raw).unwrap_or_default();
    for w in &mut parsed.windows {
        w.used = w.used.clamp(0.0, 1.0);
    }
    parsed
}

/// 原子寫入 Antigravity 額度資料至預設路徑
pub fn save_antigravity_quota(data: &AntigravityQuotaData) -> Result<(), String> {
    save_antigravity_quota_to(&antigravity_quota_path(), data)
}

/// 原子寫入 Antigravity 額度資料至指定路徑
pub fn save_antigravity_quota_to(path: &Path, data: &AntigravityQuotaData) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data)
        .map_err(|e| format!("序列化 Antigravity 額度設定失敗：{e}"))?;
    atomic_write_bytes(path, json.as_bytes())
}

/// 供設定頁快速手動校準並直接落盤（`used_percent`: `0.0..=100.0`）
pub fn set_quick_calibration(
    used_percent: f32,
    reset_in_secs: u64,
) -> Result<AntigravityQuotaData, String> {
    let mut data = load_antigravity_quota();
    data.calibrate_primary(used_percent, reset_in_secs);
    save_antigravity_quota(&data)?;
    Ok(data)
}

/// 透過官方公開指令 `agy --version` 偵測本機是否已安裝 Antigravity CLI（找不到時安全回傳 `None`）
pub fn detect_agy_cli_version() -> Option<String> {
    let output = Command::new("agy")
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_roundtrip_and_calibration() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("veyntic-agy-quota-{nanos}.json"));

        let mut data = load_antigravity_quota_from(&path);
        assert_eq!(data.windows.len(), 1);
        assert_eq!(data.windows[0].length, FIVE_HOUR_WINDOW_SECS);

        data.calibrate_primary(42.5, 3600);
        save_antigravity_quota_to(&path, &data).unwrap();

        let reloaded = load_antigravity_quota_from(&path);
        let primary = reloaded.primary_window().unwrap();
        assert!((primary.used_percent() - 42.5).abs() < 0.01);
        assert!(primary.resets_at > 0);
        assert!(primary.remaining_secs(reloaded.updated_at) >= 3590);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn calibration_clamps_out_of_range_percent() {
        let mut data = AntigravityQuotaData::default();
        data.calibrate_primary(150.0, 0);
        assert!((data.primary_window().unwrap().used - 1.0).abs() < f32::EPSILON);
        data.calibrate_primary(-10.0, 0);
        assert!(data.primary_window().unwrap().used.abs() < f32::EPSILON);
    }
}
