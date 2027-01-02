//! #9 本機檔案批量重新命名工具（防覆蓋碰撞檢查、失敗自動回滾與單次 Undo）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 批量重命名規則
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenameRule {
    pub prefix: String,
    pub suffix: String,
    pub find: String,
    pub replace: String,
    /// 若為 `Some(start)`，於檔名末尾加上 `_01`, `_02` 遞增序號。
    pub start_index: Option<u32>,
}

fn has_illegal_win_chars(name: &str) -> bool {
    name.is_empty()
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control())
}

/// 預覽改名對應 `(原路徑, 新路徑)`，並嚴格檢查非法字元與批次內名稱碰撞。
pub fn preview_rename(paths: &[PathBuf], rule: &RenameRule) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut pairs = Vec::with_capacity(paths.len());
    let mut seen_lower = HashSet::new();
    for (i, path) in paths.iter().enumerate() {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("無法解析檔名：{}", path.display()))?;
        let ext = path.extension().and_then(|s| s.to_str());
        let mut new_stem = if !rule.find.is_empty() {
            stem.replace(&rule.find, &rule.replace)
        } else {
            stem.to_string()
        };
        if let Some(start) = rule.start_index {
            new_stem = format!("{new_stem}_{:02}", start.saturating_add(i as u32));
        }
        new_stem = format!("{}{}{}", rule.prefix, new_stem, rule.suffix);
        let new_name = match ext {
            Some(e) if !e.is_empty() => format!("{new_stem}.{e}"),
            _ => new_stem,
        };
        if has_illegal_win_chars(&new_name) {
            return Err(format!("目標檔名含非法字元：{new_name}"));
        }
        let target = parent.join(&new_name);
        let key = target.to_string_lossy().to_ascii_lowercase();
        if !seen_lower.insert(key) {
            return Err(format!("批次改名結果出現重複檔名：{new_name}"));
        }
        pairs.push((path.clone(), target));
    }
    Ok(pairs)
}

/// 執行批量改名：絕不覆蓋現有他檔，若中途失敗自動回滾已更名項目，成功回傳可用於復原的反向配對。
pub fn apply_rename(pairs: &[(PathBuf, PathBuf)]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (src, dst) in pairs {
        if src == dst {
            continue;
        }
        if dst.exists() && !src.eq_ignore_ascii_case_path(dst) {
            let _ = undo_rename(&done);
            return Err(format!("目標檔案已存在，已取消以防覆蓋：{}", dst.display()));
        }
        if let Err(e) = fs::rename(src, dst) {
            let _ = undo_rename(&done);
            return Err(format!("改名失敗（已自動回滾）：{e}"));
        }
        done.push((dst.clone(), src.clone()));
    }
    Ok(done)
}

trait PathCmpExt {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool;
}

impl PathCmpExt for PathBuf {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool {
        self.to_string_lossy().eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

/// 依 `apply_rename` 回傳的反向配對復原檔名。
pub fn undo_rename(undo_pairs: &[(PathBuf, PathBuf)]) -> Result<usize, String> {
    let mut restored = 0usize;
    for (cur, orig) in undo_pairs.iter().rev() {
        if cur.exists() && !orig.exists() {
            fs::rename(cur, orig).map_err(|e| format!("復原檔名失敗：{e}"))?;
            restored += 1;
        }
    }
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_applies_and_undoes_batch_rename() {
        let dir = std::env::temp_dir().join(format!("veyntic-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.txt");
        let f2 = dir.join("b.txt");
        fs::write(&f1, "1").unwrap();
        fs::write(&f2, "2").unwrap();

        let rule = RenameRule {
            prefix: "doc_".into(),
            start_index: Some(1),
            ..Default::default()
        };
        let pairs = preview_rename(&[f1.clone(), f2.clone()], &rule).unwrap();
        assert_eq!(pairs[0].1.file_name().unwrap().to_str().unwrap(), "doc_a_01.txt");
        assert_eq!(pairs[1].1.file_name().unwrap().to_str().unwrap(), "doc_b_02.txt");

        let undo = apply_rename(&pairs).unwrap();
        assert!(pairs[0].1.exists() && !f1.exists());
        assert_eq!(undo_rename(&undo).unwrap(), 2);
        assert!(f1.exists() && f2.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
