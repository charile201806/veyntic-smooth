//! Write-Ahead Undo 持久化儲存（`%LOCALAPPDATA%\VeynticSmooth\smartpower-undo.json`）
//! 嚴守原則：
//! 1. 任何系統修改之前必先落盤寫入 Undo 紀錄；
//! 2. 修改失敗立即回滾移除該筆紀錄；
//! 3. 還原前必先核對系統現值是否等於當初寫入的 `new_value`，尊重使用者外部手動變更；
//! 4. 程式啟動時若發現殘留紀錄，自動執行復原。

use crate::config::{atomic_write_bytes, ext_data_dir};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Undo 紀錄類型（SmartPower 僅允許修改處理器 EPP 與背景程序優先權）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoKind {
    /// 目前電源計畫的處理器 EPP 值（target 格式：`<scheme_guid>|DC` 或 `<scheme_guid>|AC`）
    Epp,
    /// 背景程序優先權（target 格式：`<pid>|<create_time_100ns>|<exe_path>`）
    Priority,
}

/// 單筆 Write-Ahead Undo 紀錄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub kind: UndoKind,
    pub target: String,
    pub old_value: u32,
    pub new_value: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoFile {
    version: u32,
    records: Vec<UndoRecord>,
}

const UNDO_SCHEMA_VERSION: u32 = 3;

/// 預設 Undo 檔案路徑（`%LOCALAPPDATA%\VeynticSmooth\smartpower-undo.json`）
pub fn default_undo_path() -> PathBuf {
    ext_data_dir().join("smartpower-undo.json")
}

/// 管理 Write-Ahead Undo 紀錄與磁碟同步
#[derive(Debug, Clone)]
pub struct UndoStore {
    path: PathBuf,
    records: Vec<UndoRecord>,
}

impl UndoStore {
    /// 從指定路徑載入既有 Undo 檔案（檔案不存在時建立空清單）
    pub fn load(path: PathBuf) -> Self {
        let records = read_undo_records(&path);
        Self { path, records }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn records(&self) -> &[UndoRecord] {
        &self.records
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn has_kind(&self, kind: UndoKind) -> bool {
        self.records.iter().any(|r| r.kind == kind)
    }

    pub fn find(&self, kind: UndoKind, target: Option<&str>) -> Option<&UndoRecord> {
        self.records.iter().find(|r| {
            r.kind == kind
                && match target {
                    Some(t) => r.target.eq_ignore_ascii_case(t),
                    None => true,
                }
        })
    }

    /// 先落盤再修改：將紀錄加入並原子同步寫入磁碟。
    pub fn push_and_persist(&mut self, record: UndoRecord) -> Result<(), String> {
        self.records.push(record);
        if let Err(err) = self.persist() {
            self.records.pop();
            return Err(err);
        }
        Ok(())
    }

    /// 移除指定紀錄並同步落盤。
    pub fn remove_and_persist(&mut self, kind: UndoKind, target: &str) -> Result<(), String> {
        let before = self.records.len();
        self.records
            .retain(|r| !(r.kind == kind && r.target.eq_ignore_ascii_case(target)));
        if self.records.len() != before {
            self.persist()?;
        }
        Ok(())
    }

    /// 移除指定類型的所有紀錄並同步落盤。
    pub fn clear_kind_and_persist(&mut self, kind: UndoKind) -> Result<(), String> {
        let before = self.records.len();
        self.records.retain(|r| r.kind != kind);
        if self.records.len() != before {
            self.persist()?;
        }
        Ok(())
    }

    /// 原子落盤；若紀錄已清空則刪除檔案避免殘留。
    pub fn persist(&self) -> Result<(), String> {
        if self.records.is_empty() {
            if self.path.exists() {
                let _ = fs::remove_file(&self.path);
            }
            return Ok(());
        }
        let payload = UndoFile {
            version: UNDO_SCHEMA_VERSION,
            records: self.records.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| format!("序列化 SmartPower Undo 失敗：{e}"))?;
        atomic_write_bytes(&self.path, &bytes)
    }
}

fn read_undo_records(path: &Path) -> Vec<UndoRecord> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if meta.len() > 256 * 1024 {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<UndoFile>(&raw) else {
        return Vec::new();
    };
    if parsed.version != UNDO_SCHEMA_VERSION {
        return Vec::new();
    }
    parsed.records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_undo_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("veyntic-undo-{tag}-{nanos}.json"))
    }

    #[test]
    fn write_ahead_undo_persists_reloads_and_cleans_up() {
        let path = temp_undo_path("persist");
        let mut store = UndoStore::load(path.clone());
        assert!(store.is_empty());

        let rec = UndoRecord {
            kind: UndoKind::Epp,
            target: "381b4222-f694-41f0-9685-ff5bb260df2e|DC".to_string(),
            old_value: 33,
            new_value: 43,
        };
        store.push_and_persist(rec.clone()).unwrap();
        assert!(path.exists());

        // 模擬崩潰重啟後重新載入，應仍可見殘留紀錄
        let reloaded = UndoStore::load(path.clone());
        assert_eq!(reloaded.records(), &[rec]);

        // 還原完成移除紀錄後，檔案應一併清理
        store
            .remove_and_persist(UndoKind::Epp, "381b4222-f694-41f0-9685-ff5bb260df2e|DC")
            .unwrap();
        assert!(store.is_empty());
        assert!(!path.exists());
    }
}
