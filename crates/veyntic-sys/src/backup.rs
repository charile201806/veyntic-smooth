//! #50 設定檔／便利貼／佈局快照一鍵打包備份與還原（嚴格排除 `secrets.bin` 與任何憑證）。

use crate::config::{atomic_write_bytes, load_settings, save_settings, ExtSettings};
use crate::profiles::{list_profiles, load_profile, sanitize_profile_name, save_profile};
use crate::sticky_notes::{load_notes, save_notes, StickyNote};
use crate::window_layout::{layouts_path, list_layout_snapshots, LayoutSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 單檔完整備份封包（`.veyntic-backup.json`），不含任何 API Key 或 DPAPI 金鑰。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VeynticBackupBundle {
    pub version: String,
    pub exported_at_unix: i64,
    #[serde(default)]
    pub smooth_toml: Option<String>,
    #[serde(default)]
    pub ext_settings: ExtSettings,
    #[serde(default)]
    pub sticky_notes: Vec<StickyNote>,
    #[serde(default)]
    pub layouts: Vec<LayoutSnapshot>,
    #[serde(default)]
    pub profiles: BTreeMap<String, String>,
}

/// 匯出設定、便利貼、佈局與配置檔至單一 JSON 備份檔（絕不包含 `secrets.bin`）。
pub fn export_backup_to(smooth_cfg_path: &Path, dest: &Path) -> Result<usize, String> {
    let smooth_toml = fs::read_to_string(smooth_cfg_path).ok();
    let mut profiles = BTreeMap::new();
    for name in list_profiles() {
        if let Ok(content) = load_profile(&name) {
            profiles.insert(name, content);
        }
    }
    let exported_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let bundle = VeynticBackupBundle {
        version: crate::CRATE_VERSION.to_string(),
        exported_at_unix,
        smooth_toml,
        ext_settings: load_settings(),
        sticky_notes: load_notes(),
        layouts: list_layout_snapshots(),
        profiles,
    };
    let json = serde_json::to_vec_pretty(&bundle).map_err(|e| format!("序列化備份失敗：{e}"))?;
    atomic_write_bytes(dest, &json)?;
    Ok(json.len())
}

/// 從備份檔還原設定、便利貼、佈局與配置檔（不碰 `secrets.bin`）。
pub fn import_backup_from(smooth_cfg_path: &Path, src: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(src).map_err(|e| format!("讀取備份檔失敗：{e}"))?;
    let bundle: VeynticBackupBundle =
        serde_json::from_str(&raw).map_err(|e| format!("備份檔格式無效：{e}"))?;
    if let Some(toml) = &bundle.smooth_toml {
        atomic_write_bytes(smooth_cfg_path, toml.as_bytes())?;
    }
    save_settings(&bundle.ext_settings)?;
    save_notes(&bundle.sticky_notes)?;
    if let Ok(bytes) = serde_json::to_vec_pretty(&bundle.layouts) {
        atomic_write_bytes(&layouts_path(), &bytes)?;
    }
    let mut prof_ok = 0usize;
    for (k, v) in &bundle.profiles {
        if let Some(safe) = sanitize_profile_name(k) {
            if save_profile(&safe, v).is_ok() {
                prof_ok += 1;
            }
        }
    }
    Ok(format!(
        "已還原備份（含 {} 則便利貼、{} 份佈局、{} 份配置檔，未動用金鑰）",
        bundle.sticky_notes.len(),
        bundle.layouts.len(),
        prof_ok
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_bundle_serializes_without_secrets() {
        let b = VeynticBackupBundle {
            version: "3.9.0".into(),
            exported_at_unix: 1700000000,
            smooth_toml: Some("[general]\nsize = 100\n".into()),
            ext_settings: ExtSettings::default(),
            sticky_notes: vec![],
            layouts: vec![],
            profiles: BTreeMap::new(),
        };
        let s = serde_json::to_string(&b).unwrap();
        assert!(!s.contains("secrets.bin"));
        assert!(!s.contains("api_key"));
        let decoded: VeynticBackupBundle = serde_json::from_str(&s).unwrap();
        assert_eq!(decoded.version, "3.9.0");
    }
}
