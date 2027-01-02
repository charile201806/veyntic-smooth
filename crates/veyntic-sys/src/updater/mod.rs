//! 雙向相容自動更新模組
//! - 啟動延遲背景檢查 `update.json`（相容雙軌 `channels.v3_rust` / `channels.v2_stable` 與單軌格式）
//! - 目前版本號由 `CARGO_PKG_VERSION` 自動對齊（`3.6.0`）
//! - 純 Rust SHA-256 校驗（驗證失敗立即刪除暫存檔）
//! - 觸發優雅退出與 SmartPower 全還原後，交由 `veyntic-guard.exe`（或隱藏接力腳本）原地替換重啟
//! - 支援切回 `v2_stable` 救援（優先使用本機 `%LOCALAPPDATA%\Nexora\Backup\v2` 備份，無備份時自動下載 `channels.v2_stable`）

pub mod http;
pub mod sha256;

pub use sha256::{normalize_sha256, sha256_file, sha256_hex, verify_file_sha256};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

/// 目前主程式版本號（`3.6.0`）
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 預設公開 `update.json` 索引網址（同步相容 v2 動態島雙軌更新）
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/charile201806/Veyntic-releases/releases/latest/download/update.json";

/// v3 Rust 更新軌道鍵名
pub const CHANNEL_V3_RUST: &str = "v3_rust";
/// v2 穩定版救援軌道鍵名
pub const CHANNEL_V2_STABLE: &str = "v2_stable";

const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 遠端 `update.json` 更新清單結構（同時相容雙軌與單軌格式）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub changelog: String,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub channels: BTreeMap<String, UpdateChannel>,
}

/// 單一更新通道資訊（`v2_stable` / `v3_rust`）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateChannel {
    #[serde(default)]
    pub arch: String,
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub changelog: String,
    #[serde(default)]
    pub is_recommended: bool,
}

/// 解析選定軌道後的發佈資訊
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRelease {
    pub channel: String,
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub changelog: String,
}

/// 更新檢查結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current_version: String,
        latest_version: String,
    },
    Available {
        current_version: String,
        release: ResolvedRelease,
    },
    Error(String),
}

impl UpdateManifest {
    /// 解析指定更新軌道（`v3_rust` 或 `v2_stable`）；若為單軌 `update.json`（無 `channels`），
    /// 查詢 `v3_rust` 時自動退回頂層欄位以保持完全相容。
    pub fn resolve_channel(&self, channel_key: &str) -> Option<ResolvedRelease> {
        if let Some(ch) = self.channels.get(channel_key) {
            if !ch.version.trim().is_empty() && !ch.download_url.trim().is_empty() {
                return Some(ResolvedRelease {
                    channel: channel_key.to_string(),
                    version: normalize_version_text(&ch.version),
                    download_url: ch.download_url.trim().to_string(),
                    sha256: ch.sha256.trim().to_string(),
                    size_bytes: ch.size_bytes,
                    changelog: ch.changelog.clone(),
                });
            }
        }

        // 單軌相容：當 `channels` 為空且目標為 v3_rust，或請求 v2_stable 但僅提供頂層欄位
        if self.channels.is_empty() || channel_key.eq_ignore_ascii_case(CHANNEL_V2_STABLE) {
            if !self.version.trim().is_empty() && !self.download_url.trim().is_empty() {
                return Some(ResolvedRelease {
                    channel: channel_key.to_string(),
                    version: normalize_version_text(&self.version),
                    download_url: self.download_url.trim().to_string(),
                    sha256: self.sha256.trim().to_string(),
                    size_bytes: 0,
                    changelog: self.changelog.clone(),
                });
            }
        }
        None
    }
}

/// 解析 `update.json` 字串
pub fn parse_manifest(json: &str) -> Result<UpdateManifest, String> {
    serde_json::from_str::<UpdateManifest>(json)
        .map_err(|e| format!("解析 update.json 格式失敗：{e}"))
}

/// 去除版本字串前導 `v` / `V` 與空白
pub fn normalize_version_text(raw: &str) -> String {
    raw.trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim())
        .trim()
        .to_string()
}

/// 解析語意化版本 `(major, minor, patch)`
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let normalized = normalize_version_text(raw);
    let numeric: String = normalized
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let trimmed = numeric.trim_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

/// 比較遠端版本是否高於本機版本
pub fn is_newer_version(remote: &str, local: &str) -> bool {
    match (parse_semver(remote), parse_semver(local)) {
        (Some(r), Some(l)) => r > l,
        _ => false,
    }
}

/// 啟動延遲背景執行緒檢查更新（預設建議 `delay_secs = 8`），完成後透過回呼通知 UI。
pub fn spawn_delayed_check(
    delay_secs: u64,
    manifest_url: Option<String>,
    on_done: impl FnOnce(UpdateCheckResult) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if delay_secs > 0 {
            thread::sleep(Duration::from_secs(delay_secs));
        }
        let result = check_for_updates(manifest_url.as_deref(), CHANNEL_V3_RUST);
        on_done(result);
    })
}

/// 立即檢查遠端（或本機）`update.json` 是否存在新版本。
pub fn check_for_updates(manifest_url: Option<&str>, channel: &str) -> UpdateCheckResult {
    let url = resolve_manifest_url(manifest_url);
    let json = match http::fetch_text(&url, MAX_MANIFEST_BYTES) {
        Ok(s) => s,
        Err(e) => return UpdateCheckResult::Error(e),
    };
    let manifest = match parse_manifest(&json) {
        Ok(m) => m,
        Err(e) => return UpdateCheckResult::Error(e),
    };
    let Some(mut release) = manifest.resolve_channel(channel) else {
        return UpdateCheckResult::Error(format!("update.json 缺少 {channel} 更新通道資訊"));
    };

    // 若為本機 update.json 且 download_url 為相對檔名，自動補齊為同資料夾絕對路徑
    if let Some(local_manifest) = http::resolve_local_path(&url) {
        let dl_lower = release.download_url.to_ascii_lowercase();
        if !dl_lower.starts_with("http://")
            && !dl_lower.starts_with("https://")
            && !dl_lower.starts_with("file://")
            && !Path::new(&release.download_url).is_absolute()
        {
            if let Some(parent) = local_manifest.parent() {
                release.download_url = parent.join(&release.download_url).to_string_lossy().into_owned();
            }
        }
    }

    if is_newer_version(&release.version, CURRENT_VERSION) {
        UpdateCheckResult::Available {
            current_version: CURRENT_VERSION.to_string(),
            release,
        }
    } else {
        UpdateCheckResult::UpToDate {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: release.version,
        }
    }
}

/// 自下載 URL 安全擷取本地檔名：先剝除 `?` 與 `#` 之後的 query/fragment，再過濾 Windows 非法檔名字元。
fn extract_safe_download_filename(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or("");
    let raw_name = without_query.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let sanitized: String = raw_name
        .chars()
        .filter(|c| {
            !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()
        })
        .collect();
    let trimmed = sanitized.trim_matches([' ', '.']);
    if trimmed.is_empty() {
        "veyntic-update.zip".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 下載更新檔至暫存資料夾並嚴格驗證 SHA-256（驗證失敗自動刪除暫存檔）。
pub fn download_and_verify(
    release: &ResolvedRelease,
    staging_root: &Path,
    on_progress: impl FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let Some(expected_sha) = normalize_sha256(&release.sha256) else {
        return Err("更新清單缺少有效的 SHA-256 校驗碼，已基於安全拒絕套用".to_string());
    };
    fs::create_dir_all(staging_root).map_err(|e| format!("建立更新暫存目錄失敗：{e}"))?;

    let file_name = extract_safe_download_filename(&release.download_url);
    let download_path = staging_root.join(file_name);

    http::download_to_file(
        &release.download_url,
        &download_path,
        MAX_PACKAGE_BYTES,
        on_progress,
    )?;

    let ok = verify_file_sha256(&download_path, &expected_sha)?;
    if !ok {
        let _ = fs::remove_file(&download_path);
        return Err("SHA-256 雜湊校驗不符，已刪除暫存檔並取消更新".to_string());
    }
    Ok(download_path)
}

/// 下載、校驗並準備更新包，呼叫 `before_exit`（執行 SmartPower 全還原與狀態保存），
/// 啟動更新接力程序原地替換重啟，最後呼叫 `request_exit` 優雅退出目前程式。
pub fn prepare_and_launch_update(
    release: &ResolvedRelease,
    on_progress: impl FnMut(u64, u64),
    before_exit: impl FnOnce(),
    request_exit: impl FnOnce(),
) -> Result<(), String> {
    let staging_root = std::env::temp_dir().join("VeynticSmoothUpdate");
    let _ = fs::remove_dir_all(&staging_root);
    fs::create_dir_all(&staging_root).map_err(|e| format!("建立更新暫存目錄失敗：{e}"))?;

    let archive_path = download_and_verify(release, &staging_root, on_progress)?;
    let payload_dir = staging_root.join("payload");
    fs::create_dir_all(&payload_dir).map_err(|e| format!("建立解壓目錄失敗：{e}"))?;

    let lower_name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower_name.ends_with(".zip") {
        extract_zip_safely(&archive_path, &payload_dir)?;
    } else if lower_name.ends_with(".exe") {
        fs::copy(&archive_path, payload_dir.join("Veyntic.exe"))
            .map_err(|e| format!("準備更新執行檔失敗：{e}"))?;
    } else {
        let _ = fs::remove_dir_all(&staging_root);
        return Err("不支援的更新封裝格式（僅支援 .zip 或 .exe）".to_string());
    }

    let current_exe = std::env::current_exe().map_err(|e| format!("無法取得目前執行檔路徑：{e}"))?;
    let target_dir = current_exe
        .parent()
        .ok_or_else(|| "無法取得目前安裝目錄".to_string())?;
    let exe_name = current_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Veyntic.exe");

    // 觸發 SmartPower 全還原與設定存檔
    before_exit();

    // 優先使用 veyntic-guard.exe（payload 內或現行目錄）執行原子備份、替換與 Watchdog 重啟
    let guard_candidate = [
        payload_dir.join("veyntic-guard.exe"),
        target_dir.join("veyntic-guard.exe"),
    ]
    .into_iter()
    .find(|p| p.exists());

    let pid = std::process::id();
    let arch = if release.channel.eq_ignore_ascii_case(CHANNEL_V2_STABLE) {
        "v2"
    } else {
        "v3"
    };

    if let Some(guard_src) = guard_candidate {
        // 檔名加入目前 PID，避免前次 15 秒健康檢查守護行程尚未結束時發生重入鎖檔衝突
        let guard_run = std::env::temp_dir().join(format!("veyntic-guard-run-{pid}.exe"));
        fs::copy(&guard_src, &guard_run).map_err(|e| format!("複製更新守護程序失敗：{e}"))?;
        let data_root = nexora_data_root();
        // v3 升級 v3 使用獨立備份目錄 `Backup\v3-prev`，絕不污染專供 v2 救援用的 `Backup\v2`
        let backup_dir = data_root.join("Backup").join("v3-prev");

        Command::new(&guard_run)
            .arg("--mode=upgrade")
            .arg(format!("--pid={pid}"))
            .arg(format!("--staging={}", payload_dir.display()))
            .arg(format!("--target={}", target_dir.display()))
            .arg(format!("--backup={}", backup_dir.display()))
            .arg(format!("--data-root={}", data_root.display()))
            .arg(format!("--exe={exe_name}"))
            .arg(format!("--version={}", release.version))
            .arg(format!("--arch={arch}"))
            .arg("--health-secs=15")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("啟動更新守護程序失敗：{e}"))?;
    } else {
        launch_fallback_batch_updater(pid, &payload_dir, target_dir, exe_name, &staging_root)?;
    }

    request_exit();
    Ok(())
}

/// 切回 `v2_stable` 救援機制：
/// 1. 若 `%LOCALAPPDATA%\Nexora\Backup\v2` 已有完整備份且本機有 `veyntic-guard.exe`，立即透過 `--mode=rollback` 秒切回 v2；
/// 2. 否則從 `update.json` 解析 `channels.v2_stable`，下載並驗證 SHA-256 後安全覆蓋重啟回 v2。
pub fn switch_to_v2_stable(
    manifest_url: Option<&str>,
    on_progress: impl FnMut(u64, u64),
    before_exit: impl FnOnce(),
    request_exit: impl FnOnce(),
) -> Result<(), String> {
    let data_root = nexora_data_root();
    let backup_dir = data_root.join("Backup").join("v2");
    let current_exe = std::env::current_exe().map_err(|e| format!("無法取得目前執行檔路徑：{e}"))?;
    let target_dir = current_exe
        .parent()
        .ok_or_else(|| "無法取得目前安裝目錄".to_string())?;
    let guard_src = target_dir.join("veyntic-guard.exe");

    let has_local_backup = backup_dir.join("Veyntic.exe").exists()
        || backup_dir.join("Nexora.exe").exists();

    if has_local_backup && guard_src.exists() {
        before_exit();
        let pid = std::process::id();
        let guard_run = std::env::temp_dir().join(format!("veyntic-guard-run-{pid}.exe"));
        fs::copy(&guard_src, &guard_run).map_err(|e| format!("複製回退守護程序失敗：{e}"))?;
        let exe_name = if backup_dir.join("Veyntic.exe").exists() {
            "Veyntic.exe"
        } else {
            "Nexora.exe"
        };
        Command::new(&guard_run)
            .arg("--mode=rollback")
            .arg(format!("--pid={pid}"))
            .arg(format!("--target={}", target_dir.display()))
            .arg(format!("--backup={}", backup_dir.display()))
            .arg(format!("--data-root={}", data_root.display()))
            .arg(format!("--exe={exe_name}"))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("啟動 v2 回退守護程序失敗：{e}"))?;
        request_exit();
        return Ok(());
    }

    // 無本機備份時，改自遠端 update.json 下載 v2_stable 軌道
    let url = resolve_manifest_url(manifest_url);
    let json = http::fetch_text(&url, MAX_MANIFEST_BYTES)?;
    let manifest = parse_manifest(&json)?;
    let release = manifest
        .resolve_channel(CHANNEL_V2_STABLE)
        .ok_or_else(|| "update.json 未提供 v2_stable 救援軌道".to_string())?;
    prepare_and_launch_update(&release, on_progress, before_exit, request_exit)
}

/// 淨化並驗證 ZIP 內部相對路徑，嚴格防範 Zip-Slip 目錄穿越攻擊。
pub fn sanitize_extract_relative_path(raw_entry: &str) -> Result<PathBuf, String> {
    let normalized = raw_entry.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("壓縮檔項目路徑為空".to_string());
    }
    let mut safe = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => safe.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("偵測到不安全的壓縮檔路徑：{raw_entry}"));
            }
        }
    }
    if safe.as_os_str().is_empty() {
        return Err(format!("壓縮檔路徑無效：{raw_entry}"));
    }
    Ok(safe)
}

fn resolve_manifest_url(custom: Option<&str>) -> String {
    match custom.map(str::trim).filter(|s| !s.is_empty()) {
        Some(url) => url.to_string(),
        None => DEFAULT_UPDATE_MANIFEST_URL.to_string(),
    }
}

fn nexora_data_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Nexora")
}

/// 使用 Windows 內建 .NET `System.IO.Compression.ZipFile` 安全解壓：
/// - 透過環境變數 `VEYNTIC_ZIP` / `VEYNTIC_DEST` 傳遞路徑（防命令列參數注入與特殊字元失真）；
/// - 若所有檔案皆位於同一個頂層資料夾，自動比照 `AutoUpdater.cs` 攤平；
/// - 逐項驗證正規化路徑必落於目標資料夾內，嚴格阻擋 Zip-Slip。
fn extract_zip_safely(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let ps_script = r#"
$ErrorActionPreference = 'Stop'
$ZipPath = $env:VEYNTIC_ZIP
$DestDir = $env:VEYNTIC_DEST
if ([string]::IsNullOrWhiteSpace($ZipPath) -or [string]::IsNullOrWhiteSpace($DestDir)) {
    throw 'Missing VEYNTIC_ZIP or VEYNTIC_DEST environment variable.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$sep = [System.IO.Path]::DirectorySeparatorChar
$fullDest = [System.IO.Path]::GetFullPath($DestDir)
if (-not $fullDest.EndsWith($sep.ToString(), [System.StringComparison]::Ordinal)) {
    $fullDest += $sep
}
[System.IO.Directory]::CreateDirectory($fullDest) | Out-Null
$archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
try {
    $fileEntries = New-Object System.Collections.Generic.List[object]
    foreach ($entry in $archive.Entries) {
        $rawNorm = $entry.FullName.Replace('/', $sep)
        if ($rawNorm.StartsWith($sep.ToString()) -or $rawNorm.Contains(':')) {
            throw "Zip-Slip path detected: $($entry.FullName)"
        }
        foreach ($seg in $rawNorm.Split($sep)) {
            if ($seg -eq '..') {
                throw "Zip-Slip path detected: $($entry.FullName)"
            }
        }
        if (-not [string]::IsNullOrEmpty($entry.Name)) { $fileEntries.Add($entry) }
    }
    # 偵測是否所有檔案皆位於同一個頂層資料夾（比照 AutoUpdater.cs DetectSingleTopLevelFolder）
    $commonPrefix = ''
    if ($fileEntries.Count -gt 0) {
        $firstFolder = $null
        $allSame = $true
        foreach ($entry in $fileEntries) {
            $norm = $entry.FullName.Replace('/', $sep).TrimStart($sep)
            $idx = $norm.IndexOf($sep)
            if ($idx -le 0) { $allSame = $false; break }
            $folder = $norm.Substring(0, $idx + 1)
            if ($folder -eq ".$sep" -or $folder -eq "..$sep") { $allSame = $false; break }
            if ($null -eq $firstFolder) { $firstFolder = $folder }
            elseif (-not [string]::Equals($firstFolder, $folder, [System.StringComparison]::OrdinalIgnoreCase)) {
                $allSame = $false; break
            }
        }
        if ($allSame -and $null -ne $firstFolder) { $commonPrefix = $firstFolder }
    }
    foreach ($entry in $fileEntries) {
        $rel = $entry.FullName.Replace('/', $sep).TrimStart($sep)
        if (-not [string]::IsNullOrEmpty($commonPrefix) -and $rel.StartsWith($commonPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
            $rel = $rel.Substring($commonPrefix.Length)
        }
        if ([string]::IsNullOrWhiteSpace($rel)) { continue }
        $target = [System.IO.Path]::GetFullPath([System.IO.Path]::Combine($fullDest, $rel))
        if (-not $target.StartsWith($fullDest, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Zip-Slip path detected: $($entry.FullName)"
        }
        $parent = [System.IO.Path]::GetDirectoryName($target)
        if ($parent) { [System.IO.Directory]::CreateDirectory($parent) | Out-Null }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
    }
} finally {
    $archive.Dispose()
}
"#;
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps_script,
        ])
        .env("VEYNTIC_ZIP", zip_path)
        .env("VEYNTIC_DEST", dest_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("啟動解壓程序失敗：{e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("解壓更新包失敗：{}", stderr.trim()));
    }
    Ok(())
}

fn launch_fallback_batch_updater(
    pid: u32,
    payload_dir: &Path,
    target_dir: &Path,
    exe_name: &str,
    staging_root: &Path,
) -> Result<(), String> {
    let bat_path = staging_root.join("apply_update.bat");
    // 關閉 delayed expansion 以免路徑中的 `!` 遭誤展開，並僅跳脫 `%`
    let escape = |s: &str| s.replace('%', "%%");
    let script = format!(
        "@echo off\r\n\
setlocal disabledelayedexpansion\r\n\
chcp 65001 >nul\r\n\
set \"TARGET_PID={pid}\"\r\n\
set \"SRC_DIR={src}\"\r\n\
set \"DST_DIR={dst}\"\r\n\
set \"APP_EXE={exe}\"\r\n\
set \"TEMP_DIR={tmp}\"\r\n\
set /a WAIT_COUNT=0\r\n\
:wait_exit\r\n\
tasklist /FI \"PID eq %TARGET_PID%\" 2>nul | find /I \"%TARGET_PID%\" >nul\r\n\
if errorlevel 1 goto wait_settled\r\n\
set /a WAIT_COUNT+=1\r\n\
if %WAIT_COUNT% GEQ 40 goto do_copy\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
goto wait_exit\r\n\
:wait_settled\r\n\
ping -n 5 127.0.0.1 >nul\r\n\
set /a COPY_TRIES=0\r\n\
:do_copy\r\n\
xcopy \"%SRC_DIR%\\*\" \"%DST_DIR%\\\" /E /Y /I /Q >nul 2>&1\r\n\
if errorlevel 1 (\r\n\
    set /a COPY_TRIES+=1\r\n\
    if %COPY_TRIES% LSS 5 (\r\n\
        ping -n 2 127.0.0.1 >nul\r\n\
        goto do_copy\r\n\
    )\r\n\
)\r\n\
if not exist \"%SRC_DIR%\\%APP_EXE%\" if exist \"%SRC_DIR%\\Veyntic.exe\" copy /Y \"%SRC_DIR%\\Veyntic.exe\" \"%DST_DIR%\\%APP_EXE%\" >nul 2>&1\r\n\
if not exist \"%SRC_DIR%\\smooth.exe\" if exist \"%DST_DIR%\\smooth.exe\" if exist \"%SRC_DIR%\\Veyntic.exe\" copy /Y \"%SRC_DIR%\\Veyntic.exe\" \"%DST_DIR%\\smooth.exe\" >nul 2>&1\r\n\
if exist \"%DST_DIR%\\%APP_EXE%\" start \"\" \"%DST_DIR%\\%APP_EXE%\"\r\n\
start \"\" /b cmd /c ping -n 3 127.0.0.1 ^>nul ^& rmdir /s /q \"%TEMP_DIR%\" ^>nul 2^>^&1\r\n\
exit /b 0\r\n",
        src = escape(&payload_dir.display().to_string()),
        dst = escape(&target_dir.display().to_string()),
        exe = escape(exe_name),
        tmp = escape(&staging_root.display().to_string()),
    );
    fs::write(&bat_path, script.as_bytes()).map_err(|e| format!("寫入接力更新腳本失敗：{e}"))?;

    Command::new("cmd.exe")
        .raw_arg(format!("/c \"{}\"", bat_path.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("啟動接力更新腳本失敗：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dual_channel_and_single_channel_manifests() {
        let dual_json = r#"{
            "version": "2.2.2",
            "download_url": "https://example.com/v2.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "schema_version": 2,
            "channels": {
                "v2_stable": {
                    "arch": "wpf-net48",
                    "version": "2.2.2",
                    "download_url": "https://example.com/v2.zip",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "size_bytes": 1316981
                },
                "v3_rust": {
                    "arch": "rust-native-x64",
                    "version": "3.7.0",
                    "download_url": "https://example.com/v3.zip",
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "size_bytes": 4200000
                }
            }
        }"#;
        let m = parse_manifest(dual_json).unwrap();
        let v3 = m.resolve_channel(CHANNEL_V3_RUST).unwrap();
        assert_eq!(v3.version, "3.7.0");
        assert_eq!(v3.size_bytes, 4_200_000);
        let v2 = m.resolve_channel(CHANNEL_V2_STABLE).unwrap();
        assert_eq!(v2.version, "2.2.2");

        // 單軌相容
        let single_json = r#"{
            "version": "v3.8.1",
            "download_url": "https://example.com/single.zip",
            "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
        }"#;
        let m2 = parse_manifest(single_json).unwrap();
        let r = m2.resolve_channel(CHANNEL_V3_RUST).unwrap();
        assert_eq!(r.version, "3.8.1");
    }

    #[test]
    fn semver_comparison_works() {
        assert_eq!(CURRENT_VERSION, env!("CARGO_PKG_VERSION"));
        assert!(is_newer_version("3.7.1", "3.7.0"));
        assert!(is_newer_version("v3.8.0", "3.7.0"));
        assert!(!is_newer_version("3.7.0", "3.7.0"));
        assert!(!is_newer_version("3.6.9", "3.7.0"));
        assert!(!is_newer_version("2.2.2", "3.7.0"));
    }

    #[test]
    fn local_manifest_check_and_sha256_verification() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("veyntic-upd-{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let pkg_path = dir.join("Veyntic-win-v3.99.0-rust-x64.zip");
        fs::write(&pkg_path, b"fake-update-payload-bytes").unwrap();
        let actual_sha = sha256_file(&pkg_path).unwrap();

        let manifest_path = dir.join("update.json");
        let json = format!(
            r#"{{
                "version": "2.2.2",
                "download_url": "v2.zip",
                "sha256": "{actual_sha}",
                "channels": {{
                    "v3_rust": {{
                        "arch": "rust-native-x64",
                        "version": "3.99.0",
                        "download_url": "Veyntic-win-v3.99.0-rust-x64.zip",
                        "sha256": "{actual_sha}"
                    }}
                }}
            }}"#
        );
        fs::write(&manifest_path, json).unwrap();

        let res = check_for_updates(Some(&manifest_path.to_string_lossy()), CHANNEL_V3_RUST);
        let release = match res {
            UpdateCheckResult::Available { release, .. } => release,
            other => panic!("預期 Available，實際：{other:?}"),
        };

        let staging = dir.join("staging");
        let downloaded = download_and_verify(&release, &staging, |_, _| {}).unwrap();
        assert!(downloaded.exists());

        // 竄改 SHA-256 必須被拒絕並自動刪除暫存檔
        let mut bad = release;
        bad.sha256 = "0".repeat(64);
        let staging_bad = dir.join("staging-bad");
        assert!(download_and_verify(&bad, &staging_bad, |_, _| {}).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_extract_relative_path_blocks_zip_slip() {
        assert!(sanitize_extract_relative_path("../evil.exe").is_err());
        assert!(sanitize_extract_relative_path("a/../../evil.exe").is_err());
        assert!(sanitize_extract_relative_path("C:\\Windows\\system32\\a.dll").is_err());
        assert_eq!(
            sanitize_extract_relative_path("Veyntic.exe").unwrap(),
            PathBuf::from("Veyntic.exe")
        );
    }

    #[test]
    fn extract_safe_download_filename_strips_query_fragment_and_illegal_chars() {
        assert_eq!(
            extract_safe_download_filename(
                "https://cdn.example.com/releases/Veyntic-3.8.0.zip?token=abc&sig=1#latest"
            ),
            "Veyntic-3.8.0.zip"
        );
        assert_eq!(
            extract_safe_download_filename("https://cdn.example.com/dl/bad:name*.exe?v=2"),
            "badname.exe"
        );
        assert_eq!(
            extract_safe_download_filename("https://cdn.example.com/dl/?only=query"),
            "veyntic-update.zip"
        );
    }

    #[test]
    fn extract_zip_safely_unpacks_valid_and_blocks_zip_slip() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("veyntic-zip-test-{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let good_zip = dir.join("good.zip");
        let bad_zip = dir.join("bad.zip");
        let build_zips = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$z1 = [System.IO.Compression.ZipFile]::Open($env:GOOD_ZIP, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    $e1 = $z1.CreateEntry('topfolder/Veyntic.exe')
    $sw = New-Object System.IO.StreamWriter($e1.Open())
    $sw.Write('ok-binary')
    $sw.Dispose()
} finally { $z1.Dispose() }
$z2 = [System.IO.Compression.ZipFile]::Open($env:BAD_ZIP, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    $e2 = $z2.CreateEntry('../escaped.txt')
    $sw2 = New-Object System.IO.StreamWriter($e2.Open())
    $sw2.Write('evil')
    $sw2.Dispose()
} finally { $z2.Dispose() }
"#;
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", build_zips])
            .env("GOOD_ZIP", &good_zip)
            .env("BAD_ZIP", &bad_zip)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert!(status.success());

        let out_good = dir.join("out-good");
        extract_zip_safely(&good_zip, &out_good).unwrap();
        // 單一頂層資料夾應已自動攤平
        assert_eq!(fs::read_to_string(out_good.join("Veyntic.exe")).unwrap(), "ok-binary");

        let out_bad = dir.join("out-bad");
        assert!(extract_zip_safely(&bad_zip, &out_bad).is_err());
        assert!(!dir.join("escaped.txt").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
