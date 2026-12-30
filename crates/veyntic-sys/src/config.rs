//! 擴充設定與機密金鑰管理模組
//! - 讀寫 `%LOCALAPPDATA%\VeynticSmooth\ext-settings.json`（零寫死個人稱呼或本機路徑）
//! - 透過 Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`)
//!   加密儲存 Gemini API Key 於 `secrets.bin`
//! - 若偵測到舊版 `%LOCALAPPDATA%\Nexora\gemini.key` 存在且尚未遷移，自動安全讀取並遷移至 `secrets.bin`（不刪除原檔）

use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACEFILE_IGNORE_MERGE_ERRORS};

/// 退讓模式：工作列遇見例外軟體重疊時的行為
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NonOverlayMode {
    /// 自動收合滑出螢幕下緣，僅保留 3px 感應帶（預設）
    #[serde(alias = "auto_hide_slide")]
    AutoHideSlideOut,
    /// 暫時解除置頂並退至前景視窗 Z-order 後方
    #[serde(alias = "send_behind")]
    BehindWindow,
}

impl Default for NonOverlayMode {
    fn default() -> Self {
        Self::AutoHideSlideOut
    }
}

/// `%LOCALAPPDATA%\VeynticSmooth\ext-settings.json` 頂層設定結構
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtSettings {
    /// 通知彈出時鎖定膠囊高度、僅水平拉長（預設開啟）
    #[serde(default = "default_true")]
    pub pill_lock_height_on_notify: bool,
    /// 例外不覆蓋軟體執行檔名清單（不分大小寫，如 `code.exe`）
    #[serde(default)]
    pub non_overlay_rules: Vec<String>,
    /// 例外不覆蓋時的退讓模式
    #[serde(default)]
    pub non_overlay_mode: NonOverlayMode,
    /// 智慧省電使用者自訂保護名單（永不降權）
    #[serde(default)]
    pub power_protected_processes: Vec<String>,
    /// 快傳預設收檔資料夾（未設定時由快傳模組自動取用下載資料夾）
    #[serde(default)]
    pub transfer_save_dir: Option<PathBuf>,
    /// 區網顯示名稱（空字串時預設採用系統主機名稱，絕不寫死個人稱呼）
    #[serde(default)]
    pub transfer_device_name: String,
    /// 快傳收到手機 .heic / .heif 照片時自動轉為通用 .jpg（預設開啟）
    #[serde(default = "default_true")]
    pub transfer_convert_heic_to_jpg: bool,
    /// Gemini Live Translate 模型 ID
    #[serde(default = "default_translate_model")]
    pub translate_model: String,
    /// 即時字幕目標翻譯語言（預設繁體中文）
    #[serde(default = "default_translate_lang")]
    pub translate_target_lang: String,
    /// 即時字幕懸浮視窗自訂座標（None 表示自動置中偏下）
    #[serde(default)]
    pub translate_overlay_pos: Option<(i32, i32)>,
    /// 是否於啟動後背景自動檢查更新
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// 自訂更新清單網址（空字串時採用預設公開 Release 索引）
    #[serde(default)]
    pub update_manifest_url: String,
    /// 是否以非破壞性 WinEventHook 隱藏 Windows 原生右下角通知橫幅（預設關閉，絕不更動 ToastEnabled 登錄檔）
    #[serde(default)]
    pub suppress_windows_toast_banners: bool,
    /// 是否啟用播放音樂即時同步歌詞顯示（預設開啟）
    #[serde(default = "default_true")]
    pub music_lyrics_enabled: bool,
    /// 是否於 AI 額度島嶼顯示 Antigravity 額度（預設開啟）
    #[serde(default = "default_true")]
    pub show_antigravity_quota: bool,
    /// 是否啟用真正的液態玻璃（Liquid Glass）外觀材質（預設開啟）
    #[serde(default = "default_true")]
    pub liquid_glass_enabled: bool,
}

fn default_true() -> bool {
    true
}

fn default_translate_model() -> String {
    "models/gemini-4-live-translate".to_string()
}

fn default_translate_lang() -> String {
    "zh-TW".to_string()
}

impl Default for ExtSettings {
    fn default() -> Self {
        Self {
            pill_lock_height_on_notify: true,
            non_overlay_rules: Vec::new(),
            non_overlay_mode: NonOverlayMode::AutoHideSlideOut,
            power_protected_processes: Vec::new(),
            transfer_save_dir: None,
            transfer_device_name: String::new(),
            transfer_convert_heic_to_jpg: true,
            translate_model: default_translate_model(),
            translate_target_lang: default_translate_lang(),
            translate_overlay_pos: None,
            auto_check_updates: true,
            update_manifest_url: String::new(),
            suppress_windows_toast_banners: false,
            music_lyrics_enabled: true,
            show_antigravity_quota: true,
            liquid_glass_enabled: true,
        }
    }
}

/// 取得 VeynticSmooth 擴充資料目錄（`%LOCALAPPDATA%\VeynticSmooth`）
/// 支援 `VEYNTIC_SMOOTH_HOME` 環境變數覆寫以利測試隔離。
pub fn ext_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("VEYNTIC_SMOOTH_HOME") {
        let path = PathBuf::from(custom);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("VeynticSmooth")
}

/// 取得設定檔路徑（`%LOCALAPPDATA%\VeynticSmooth\ext-settings.json`）
pub fn settings_path() -> PathBuf {
    ext_data_dir().join("ext-settings.json")
}

/// 取得 DPAPI 加密金鑰檔路徑（`%LOCALAPPDATA%\VeynticSmooth\secrets.bin`）
pub fn secrets_path() -> PathBuf {
    ext_data_dir().join("secrets.bin")
}

/// 取得舊版 v2 Nexora 加密 Gemini 金鑰路徑（`%LOCALAPPDATA%\Nexora\gemini.key`）
pub fn legacy_nexora_gemini_key_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Nexora").join("gemini.key")
}

/// 讀取預設路徑的擴充設定；若檔案不存在或格式異常則回傳預設值。
pub fn load_settings() -> ExtSettings {
    load_settings_from(&settings_path())
}

/// 從指定路徑讀取擴充設定。
pub fn load_settings_from(path: &Path) -> ExtSettings {
    let Ok(raw) = fs::read_to_string(path) else {
        return ExtSettings::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// 原子寫入擴充設定至預設路徑。
pub fn save_settings(settings: &ExtSettings) -> Result<(), String> {
    save_settings_to(&settings_path(), settings)
}

/// 原子寫入擴充設定至指定路徑（先寫暫存檔再取代，避免寫入中斷損毀）。
pub fn save_settings_to(path: &Path, settings: &ExtSettings) -> Result<(), String> {
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("序列化擴充設定失敗：{e}"))?;
    atomic_write_bytes(path, json.as_bytes())
}

/// 使用 Windows DPAPI (`CryptProtectData` + `CRYPTPROTECT_UI_FORBIDDEN`) 加密資料。
/// 僅限目前登入的 Windows 使用者帳號可解密，絕不彈出系統互動視窗。
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plaintext.len()).map_err(|_| "加密資料長度超過上限".to_string())?,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI 加密失敗（0x{:08X}）", e.code().0 as u32))?;

        let result = if output.pbData.is_null() || output.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        };
        if !output.pbData.is_null() {
            let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        }
        Ok(result)
    }
}

/// 使用 Windows DPAPI (`CryptUnprotectData` + `CRYPTPROTECT_UI_FORBIDDEN`) 解密資料。
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() {
        return Ok(Vec::new());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(ciphertext.len()).map_err(|_| "解密資料長度超過上限".to_string())?,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI 解密失敗（0x{:08X}）", e.code().0 as u32))?;

        let result = if output.pbData.is_null() || output.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        };
        if !output.pbData.is_null() {
            let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        }
        Ok(result)
    }
}

/// 加密儲存 Gemini API Key 至 `%LOCALAPPDATA%\VeynticSmooth\secrets.bin`。
/// 若傳入空白字串，則移除 `secrets.bin`。
pub fn save_gemini_api_key(api_key: &str) -> Result<(), String> {
    save_gemini_api_key_at(&secrets_path(), api_key)
}

/// 加密儲存 Gemini API Key 至指定檔案路徑（供測試與內部使用）。
pub fn save_gemini_api_key_at(path: &Path, api_key: &str) -> Result<(), String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        if path.exists() {
            fs::remove_file(path).map_err(|e| format!("移除金鑰檔失敗：{e}"))?;
        }
        return Ok(());
    }
    let encrypted = dpapi_protect(trimmed.as_bytes())?;
    atomic_write_bytes(path, &encrypted)
}

/// 讀取並解密 Gemini API Key。
/// 優先讀取 `%LOCALAPPDATA%\VeynticSmooth\secrets.bin`；若不存在，會自動偵測舊版
/// `%LOCALAPPDATA%\Nexora\gemini.key` 並安全遷移寫入 `secrets.bin`（不刪除原檔）。
pub fn load_gemini_api_key() -> Result<Option<String>, String> {
    load_gemini_api_key_at(&secrets_path(), &legacy_nexora_gemini_key_path())
}

/// 從指定路徑讀取並解密 Gemini API Key，必要時自舊版路徑安全遷移。
pub fn load_gemini_api_key_at(
    target_secrets: &Path,
    legacy_key: &Path,
) -> Result<Option<String>, String> {
    if target_secrets.exists() {
        let encrypted = fs::read(target_secrets).map_err(|e| format!("讀取加密金鑰檔失敗：{e}"))?;
        let plain = dpapi_unprotect(&encrypted)?;
        let key = String::from_utf8(plain)
            .map_err(|_| "解密後的金鑰不是有效的 UTF-8 字串".to_string())?;
        let trimmed = key.trim().to_string();
        return Ok((!trimmed.is_empty()).then_some(trimmed));
    }

    // 偵測舊版 v2 `%LOCALAPPDATA%\Nexora\gemini.key` 並安全遷移（保留原檔）
    if legacy_key.exists() {
        let encrypted = fs::read(legacy_key).map_err(|e| format!("讀取舊版加密金鑰檔失敗：{e}"))?;
        let plain = dpapi_unprotect(&encrypted)?;
        let key = String::from_utf8(plain)
            .map_err(|_| "舊版解密後的金鑰不是有效的 UTF-8 字串".to_string())?;
        let trimmed = key.trim().to_string();
        if !trimmed.is_empty() {
            // 遷移寫入新版 secrets.bin，若寫入失敗仍回傳已讀到的金鑰
            let _ = save_gemini_api_key_at(target_secrets, &trimmed);
            return Ok(Some(trimmed));
        }
    }

    Ok(None)
}

/// 檢查目前是否已設定有效的 Gemini API Key（含舊版可遷移金鑰）。
pub fn has_gemini_api_key() -> bool {
    matches!(load_gemini_api_key(), Ok(Some(k)) if !k.is_empty())
}

/// 產生供 UI 顯示的遮罩字串，避免在介面或記錄中暴露完整金鑰。
pub fn mask_api_key(key: &str) -> String {
    let chars: Vec<char> = key.trim().chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••••{suffix}")
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 原子寫入位元組至檔案（先寫入同目錄暫存檔並同步落盤，再以 `ReplaceFileW` 或備份更名安全替換）。
/// 絕不在替換失敗前直接刪除原檔，並內建 3 次 30ms 短暫退避重試，防範防毒軟體短暫鎖檔造成設定或金鑰遺失。
pub(crate) fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("建立目錄失敗：{e}"))?;
        }
    }
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data");
    let tmp_path = path.with_file_name(format!("{file_name}.{pid}.{nanos}.tmp"));
    let bak_path = path.with_file_name(format!("{file_name}.{pid}.{nanos}.bak"));

    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp_path).map_err(|e| format!("建立暫存檔失敗：{e}"))?;
        f.write_all(bytes).map_err(|e| format!("寫入暫存檔失敗：{e}"))?;
        f.sync_all().map_err(|e| format!("同步暫存檔至磁碟失敗：{e}"))?;
    }

    let mut last_err = String::new();
    for attempt in 0..3 {
        if !path.exists() {
            match fs::rename(&tmp_path, path) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = e.to_string(),
            }
        } else {
            // 優先透過 Windows 原生 ReplaceFileW 原子替換目標檔，並保留備份檔直到替換成功
            let dst_w = to_wide_null(path);
            let tmp_w = to_wide_null(&tmp_path);
            let bak_w = to_wide_null(&bak_path);
            let replace_res = unsafe {
                ReplaceFileW(
                    PCWSTR::from_raw(dst_w.as_ptr()),
                    PCWSTR::from_raw(tmp_w.as_ptr()),
                    PCWSTR::from_raw(bak_w.as_ptr()),
                    REPLACEFILE_IGNORE_MERGE_ERRORS,
                    None,
                    None,
                )
            };
            if replace_res.is_ok() {
                let _ = fs::remove_file(&bak_path);
                return Ok(());
            }

            // 防禦 ReplaceFileW 部分失敗導致原檔暫留於備份路徑
            if !path.exists() && bak_path.exists() {
                let _ = fs::rename(&bak_path, path);
            }

            // 備援安全替換：先將原檔備份更名 path -> bak，再將 tmp -> path；失敗時立即還原 bak -> path
            let _ = fs::remove_file(&bak_path);
            match fs::rename(path, &bak_path) {
                Ok(()) => match fs::rename(&tmp_path, path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&bak_path);
                        return Ok(());
                    }
                    Err(e) => {
                        let _ = fs::rename(&bak_path, path);
                        last_err = e.to_string();
                    }
                },
                Err(e) => {
                    if !path.exists() && fs::rename(&tmp_path, path).is_ok() {
                        return Ok(());
                    }
                    last_err = format!(
                        "ReplaceFileW 失敗（{}），備份更名亦失敗（{}）",
                        replace_res
                            .err()
                            .map(|er| er.to_string())
                            .unwrap_or_default(),
                        e
                    );
                }
            }
        }

        if attempt < 2 {
            thread::sleep(Duration::from_millis(30));
        }
    }

    // 所有重試皆失敗：確保原檔完好無缺，再清理暫存檔
    if !path.exists() && bak_path.exists() {
        let _ = fs::rename(&bak_path, path);
    } else {
        let _ = fs::remove_file(&bak_path);
    }
    let _ = fs::remove_file(&tmp_path);
    Err(format!("替換目標檔案失敗：{last_err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("veyntic-sys-cfg-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_roundtrip_and_defaults() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("ext-settings.json");

        // 不存在時回傳乾淨預設值（無個人稱呼、無寫死路徑）
        let def = load_settings_from(&path);
        assert!(def.pill_lock_height_on_notify);
        assert!(!def.suppress_windows_toast_banners);
        assert!(def.music_lyrics_enabled);
        assert!(def.show_antigravity_quota);
        assert!(def.liquid_glass_enabled);
        assert_eq!(def.non_overlay_mode, NonOverlayMode::AutoHideSlideOut);
        assert!(def.transfer_device_name.is_empty());
        assert_eq!(def.translate_model, "models/gemini-4-live-translate");
        assert_eq!(def.translate_target_lang, "zh-TW");

        let mut custom = def;
        custom.non_overlay_rules = vec!["code.exe".to_string(), "excel.exe".to_string()];
        custom.non_overlay_mode = NonOverlayMode::BehindWindow;
        custom.power_protected_processes = vec!["myapp.exe".to_string()];
        custom.translate_overlay_pos = Some((320, 900));
        save_settings_to(&path, &custom).unwrap();

        let loaded = load_settings_from(&path);
        assert_eq!(loaded, custom);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_deserializes_legacy_mode_aliases() {
        let raw = r#"{"non_overlay_mode": "auto_hide_slide"}"#;
        let parsed: ExtSettings = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.non_overlay_mode, NonOverlayMode::AutoHideSlideOut);

        let raw2 = r#"{"non_overlay_mode": "send_behind"}"#;
        let parsed2: ExtSettings = serde_json::from_str(raw2).unwrap();
        assert_eq!(parsed2.non_overlay_mode, NonOverlayMode::BehindWindow);
    }

    #[test]
    fn dpapi_protect_unprotect_and_legacy_migration() {
        let dir = unique_temp_dir("dpapi");
        let secrets = dir.join("VeynticSmooth").join("secrets.bin");
        let legacy = dir.join("Nexora").join("gemini.key");

        // 測試假金鑰（刻意避免真實供應商前綴）
        let dummy_secret = "unit-test-gemini-placeholder-9876543210";

        // 模擬舊版 v2 寫入 DPAPI 加密檔
        let enc = dpapi_protect(dummy_secret.as_bytes()).unwrap();
        assert_ne!(enc, dummy_secret.as_bytes());
        atomic_write_bytes(&legacy, &enc).unwrap();

        // 首次讀取應自動自舊版遷移並保留舊檔
        let migrated = load_gemini_api_key_at(&secrets, &legacy).unwrap();
        assert_eq!(migrated.as_deref(), Some(dummy_secret));
        assert!(secrets.exists(), "遷移後應建立新版 secrets.bin");
        assert!(legacy.exists(), "遷移不可刪除舊版 gemini.key");

        // 清除金鑰應移除 secrets.bin
        save_gemini_api_key_at(&secrets, "   ").unwrap();
        assert!(!secrets.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mask_api_key_hides_middle() {
        assert_eq!(mask_api_key(""), "");
        assert_eq!(mask_api_key("short"), "••••••••");
        assert_eq!(mask_api_key("1234567890abcdef"), "1234••••••cdef");
    }
}
