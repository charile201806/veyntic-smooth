//! #48 多情境工作列配置檔管理（儲存／載入／列出／刪除）與螢幕拓撲自動切換輔助。
//! 所有設定檔儲存於 `%LOCALAPPDATA%\VeynticSmooth\profiles\<sanitized_name>.toml`，嚴防路徑穿越。

use crate::config::{atomic_write_bytes, ext_data_dir};
use std::fs;
use std::path::PathBuf;

pub fn profiles_dir() -> PathBuf {
    ext_data_dir().join("profiles")
}

/// 消毒配置檔名稱（僅保留英數、中文、連字號與底線，移除任何路徑符號）。
pub fn sanitize_profile_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .collect();
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() || trimmed.len() > 48 {
        None
    } else {
        Some(trimmed)
    }
}

fn profile_path(name: &str) -> Option<PathBuf> {
    let safe = sanitize_profile_name(name)?;
    Some(profiles_dir().join(format!("{safe}.toml")))
}

pub fn list_profiles() -> Vec<String> {
    let dir = profiles_dir();
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("toml")) {
                p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string())
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

pub fn save_profile(name: &str, toml_content: &str) -> Result<String, String> {
    let safe = sanitize_profile_name(name).ok_or_else(|| "配置檔名稱無效".to_string())?;
    let path = profiles_dir().join(format!("{safe}.toml"));
    atomic_write_bytes(&path, toml_content.as_bytes())?;
    Ok(safe)
}

pub fn load_profile(name: &str) -> Result<String, String> {
    let path = profile_path(name).ok_or_else(|| "配置檔名稱無效".to_string())?;
    fs::read_to_string(&path).map_err(|e| format!("讀取配置檔失敗：{e}"))
}

pub fn delete_profile(name: &str) -> Result<(), String> {
    let path = profile_path(name).ok_or_else(|| "配置檔名稱無效".to_string())?;
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("刪除配置檔失敗：{e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_profile_names_against_traversal() {
        assert_eq!(sanitize_profile_name("../../evil/name"), Some("evilname".into()));
        assert_eq!(sanitize_profile_name("辦公室 雙螢幕"), Some("辦公室 雙螢幕".into()));
        assert_eq!(sanitize_profile_name("   "), None);
        assert_eq!(sanitize_profile_name("..."), None);
    }
}
