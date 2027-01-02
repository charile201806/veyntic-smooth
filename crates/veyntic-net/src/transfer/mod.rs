//! 跨裝置快傳統一模組（Web Drop 手機掃碼免裝 App 雙向互傳 + LocalSend v2 區網互傳）
//! 嚴守「按需啟停」原則：關閉時零背景執行緒、零開啟網路連接埠。

pub mod clipboard_media;
pub mod image_convert;
pub mod image_tools;
pub mod localsend;
pub mod qrcode;
pub mod webdrop;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub use clipboard_media::{
    dib_to_rgba, encode_rgba_to_png, read_clipboard_file_paths, read_clipboard_image_png,
    read_clipboard_text,
};
pub use image_convert::{
    convert_image_to_jpg, is_heic_file, maybe_convert_incoming_heic_to_jpg,
};
pub use localsend::{
    LanPeer, LanReceivedItem, LocalSendService, PendingTransferRequest, LOCALSEND_DEFAULT_PORT,
    LOCALSEND_MULTICAST_IP,
};
pub use qrcode::{encode_qr, QrMatrix};
pub use webdrop::{
    detect_local_lan_ip, execute_remote_action, is_rfc1918_or_loopback,
    list_local_rfc1918_interfaces, sanitize_relative_path, WebDropReceivedEvent, WebDropServer,
    WebShareItem, WebShareKind, DEFAULT_WEBDROP_PORT,
};

/// #21 快傳雙向歷史紀錄項目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferHistoryEntry {
    pub timestamp: String,
    pub direction: String, // "傳送" / "接收"
    pub kind: String,      // "檔案" / "文字"
    pub label: String,
    pub target: String,    // 檔案路徑或純文字內容
}

/// #15 快傳即時進度快照。
#[derive(Debug, Clone, Default)]
pub struct TransferProgress {
    pub active: bool,
    pub file_name: String,
    pub sent_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub file_index: usize,
    pub file_count: usize,
}

use serde::{Deserialize, Serialize};

/// 取得跨裝置快傳預設顯示名稱：自動帶入本機電腦名稱 `Veyntic (<主機名稱>)`，避免多台電腦同時顯示相同名稱無法區分。
pub fn default_device_name() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    let trimmed = host.trim();
    if trimmed.is_empty() {
        "Veyntic PC".to_string()
    } else {
        format!("Veyntic ({})", trimmed)
    }
}

/// 跨裝置快傳啟動設定
#[derive(Debug, Clone)]
pub struct TransferConfig {
    /// 區網顯示的裝置名稱（絕不可寫死個人姓名，預設自動帶入系統主機名稱 `Veyntic (<電腦名稱>)`）
    pub device_name: String,
    /// 收檔資料夾路徑
    pub receive_dir: PathBuf,
    /// Web Drop 偏好的 TCP 埠（預設 45877，佔用自動退避）
    pub webdrop_port: u16,
    /// LocalSend 偏好的 TCP 埠（預設 53317，佔用自動退避）
    pub localsend_port: u16,
    /// 是否自動接受 LocalSend 傳入檔案（預設 false，交由待確認佇列讓使用者同意）
    pub localsend_auto_accept: bool,
    /// 收到手機 .heic / .heif 照片時是否自動轉成通用 .jpg（預設 true）
    pub convert_heic_to_jpg: bool,
    /// #31 收到檔案時依副檔名自動分類至 Images/Docs/Archives/Media 子資料夾
    pub auto_classify_by_ext: bool,
}

impl Default for TransferConfig {
    fn default() -> Self {
        let receive_dir = std::env::var("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Downloads").join("VeynticDrop"))
            .unwrap_or_else(|_| std::env::temp_dir().join("VeynticDrop"));
        Self {
            device_name: default_device_name(),
            receive_dir,
            webdrop_port: DEFAULT_WEBDROP_PORT,
            localsend_port: LOCALSEND_DEFAULT_PORT,
            localsend_auto_accept: false,
            convert_heic_to_jpg: true,
            auto_classify_by_ext: false,
        }
    }
}

/// #31 依副檔名決定收檔子資料夾（`enabled == false` 或未知副檔名則保留於根目錄）。
pub fn resolve_classified_dir(base: &Path, filename: &str, enabled: bool) -> PathBuf {
    if !enabled {
        return base.to_path_buf();
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let sub = match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "bmp" | "svg" | "ico" | "avif" => "Images",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv" | "rtf" | "json" | "xml" => "Docs",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" => "Archives",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" => "Media",
        _ => return base.to_path_buf(),
    };
    base.join(sub)
}

/// 供 `ui-shell` 主面板直接渲染的跨裝置快傳狀態快照
#[derive(Debug, Clone, Default)]
pub struct TransferSnapshot {
    pub active: bool,
    pub lan_ip: String,
    pub webdrop_port: u16,
    pub webdrop_url: String,
    pub pairing_code: String,
    pub qr_matrix: Option<QrMatrix>,
    pub receive_dir: PathBuf,
    pub share_items: Vec<WebShareItem>,
    pub web_received: Vec<WebDropReceivedEvent>,
    pub localsend_port: u16,
    pub peers: Vec<LanPeer>,
    pub pending_requests: Vec<PendingTransferRequest>,
    pub lan_received: Vec<LanReceivedItem>,
    pub history: Vec<TransferHistoryEntry>,
    pub available_ips: Vec<(String, String)>,
}

/// 跨裝置快傳統一管理器（整合 Web Drop 與 LocalSend v2，按需啟停）
pub struct TransferManager {
    config: TransferConfig,
    webdrop: Option<WebDropServer>,
    localsend: Option<Arc<LocalSendService>>,
    remote_enabled: bool,
    preferred_ip: Option<String>,
    history: Vec<TransferHistoryEntry>,
}

impl Default for TransferManager {
    fn default() -> Self {
        Self::new(TransferConfig::default())
    }
}

impl TransferManager {
    /// 建立尚未啟動的快傳管理器（零執行緒、零連接埠）
    pub fn new(config: TransferConfig) -> Self {
        Self {
            config,
            webdrop: None,
            localsend: None,
            remote_enabled: false,
            preferred_ip: None,
            history: Vec::new(),
        }
    }

    /// #18 設定是否啟用手機瀏覽器遠端遙控面板（Web Remote）
    pub fn set_remote_enabled(&mut self, enabled: bool) {
        self.remote_enabled = enabled;
        if let Some(ref wd) = self.webdrop {
            wd.set_remote_enabled(enabled);
        }
    }

    /// #20 輪替 Web Drop 顯示與 QR Code 使用的本機 RFC1918 網卡 IP，回傳 `(ip, label)`。
    pub fn cycle_webdrop_ip(&mut self) -> Option<(String, String)> {
        let list = list_local_rfc1918_interfaces();
        if list.is_empty() {
            return None;
        }
        let cur_ip = self.preferred_ip.as_deref().or_else(|| self.webdrop.as_ref().map(|w| w.lan_ip.as_str()));
        let cur_idx = cur_ip
            .and_then(|c| list.iter().position(|(ip, _)| ip.to_string() == c))
            .unwrap_or(0);
        let next_idx = (cur_idx + 1) % list.len();
        let (ip, label) = list[next_idx];
        let ip_s = ip.to_string();
        self.preferred_ip = Some(ip_s.clone());
        if let Some(ref mut wd) = self.webdrop {
            wd.set_lan_ip(ip_s.clone());
        }
        Some((ip_s, label.to_string()))
    }

    /// #20 指定偏好 IPv4 位址。
    pub fn set_preferred_ip(&mut self, ip: Option<String>) {
        self.preferred_ip = ip.clone();
        if let (Some(ref mut wd), Some(ref ip_s)) = (&mut self.webdrop, &ip) {
            if !ip_s.trim().is_empty() {
                wd.set_lan_ip(ip_s.clone());
            }
        }
    }

    /// #21 記錄一筆快傳雙向歷史（上限保留最新 30 筆）。
    pub fn record_history(&mut self, direction: &str, kind: &str, label: &str, target: &str) {
        let ts = {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let tod = secs % 86_400;
            // 簡易 UTC+8 顯示
            let h = ((tod / 3600) + 8) % 24;
            let m = (tod % 3600) / 60;
            format!("{h:02}:{m:02}")
        };
        self.history.insert(
            0,
            TransferHistoryEntry {
                timestamp: ts,
                direction: direction.to_string(),
                kind: kind.to_string(),
                label: label.to_string(),
                target: target.to_string(),
            },
        );
        self.history.truncate(30);
    }

    /// #21 讀取近期雙向歷史紀錄。
    pub fn history(&self) -> &[TransferHistoryEntry] {
        &self.history
    }

    /// #21 清空快傳歷史紀錄。
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// 是否正在運行
    pub fn is_running(&self) -> bool {
        self.webdrop.is_some() || self.localsend.is_some()
    }

    /// 取得 LocalSend 服務的共享控制碼（供外部在釋放外層鎖後於背景執行緒傳檔或傳文字）
    pub fn localsend_handle(&self) -> Option<Arc<LocalSendService>> {
        self.localsend.clone()
    }

    /// 啟動 Web Drop 與 LocalSend v2 服務
    pub fn start(&mut self) -> Result<TransferSnapshot, String> {
        if self.is_running() {
            return Ok(self.snapshot());
        }
        let mut wd = WebDropServer::start_with_options(
            self.config.webdrop_port,
            self.config.device_name.clone(),
            self.config.receive_dir.clone(),
            Vec::new(),
        )?;
        wd.set_convert_heic_to_jpg(self.config.convert_heic_to_jpg);
        wd.set_auto_classify_by_ext(self.config.auto_classify_by_ext);
        wd.set_remote_enabled(self.remote_enabled);
        if let Some(ref ip) = self.preferred_ip {
            if !ip.trim().is_empty() {
                wd.set_lan_ip(ip.clone());
            }
        }

        // LocalSend 啟動失敗不阻斷 Web Drop，僅記錄並降級運作
        let ls = LocalSendService::start(
            self.config.localsend_port,
            self.config.device_name.clone(),
            self.config.receive_dir.clone(),
            self.config.localsend_auto_accept,
            true,
        )
        .ok();
        if let Some(ref ls) = ls {
            ls.set_convert_heic_to_jpg(self.config.convert_heic_to_jpg);
            ls.set_auto_classify_by_ext(self.config.auto_classify_by_ext);
        }

        self.webdrop = Some(wd);
        self.localsend = ls.map(Arc::new);
        Ok(self.snapshot())
    }

    /// 立即停止所有快傳服務，釋放所有執行緒與網路連接埠
    pub fn stop(&mut self) {
        if let Some(mut wd) = self.webdrop.take() {
            wd.stop();
        }
        if let Some(ls) = self.localsend.take() {
            ls.stop();
        }
    }

    /// 更新設定（如收檔資料夾、裝置顯示名稱、自動接受與 HEIC 自動轉 JPG 選項）
    pub fn update_config(&mut self, config: TransferConfig) {
        if let Some(ref wd) = self.webdrop {
            wd.set_device_name(config.device_name.clone());
            wd.set_receive_dir(config.receive_dir.clone());
            wd.set_convert_heic_to_jpg(config.convert_heic_to_jpg);
            wd.set_auto_classify_by_ext(config.auto_classify_by_ext);
        }
        if let Some(ref ls) = self.localsend {
            ls.set_device_name(config.device_name.clone());
            ls.set_receive_dir(config.receive_dir.clone());
            ls.set_auto_accept(config.localsend_auto_accept);
            ls.set_convert_heic_to_jpg(config.convert_heic_to_jpg);
            ls.set_auto_classify_by_ext(config.auto_classify_by_ext);
        }
        self.config = config;
    }

    /// 取得最新狀態快照（供主面板與設定頁顯示）
    pub fn snapshot(&self) -> TransferSnapshot {
        let mut snap = TransferSnapshot {
            active: self.is_running(),
            receive_dir: self.config.receive_dir.clone(),
            history: self.history.clone(),
            available_ips: list_local_rfc1918_interfaces()
                .into_iter()
                .map(|(ip, lbl)| (ip.to_string(), lbl.to_string()))
                .collect(),
            ..Default::default()
        };
        if let Some(ref wd) = self.webdrop {
            snap.lan_ip = wd.lan_ip.clone();
            snap.webdrop_port = wd.port;
            snap.webdrop_url = wd.share_url();
            snap.pairing_code = wd.pairing_code.clone();
            snap.qr_matrix = wd.qr_matrix();
            snap.share_items = wd.share_items();
            snap.web_received = wd.recent_received();
        }
        if let Some(ref ls) = self.localsend {
            snap.localsend_port = ls.port;
            snap.peers = ls.peers();
            snap.pending_requests = ls.pending_requests();
            snap.lan_received = ls.recent_received();
        }
        snap
    }

    /// 取出尚未由 UI 處理過的新收件事件（Web Drop 與 LocalSend 雙軌）
    pub fn take_new_received(&self) -> (Vec<WebDropReceivedEvent>, Vec<LanReceivedItem>) {
        let web = self
            .webdrop
            .as_ref()
            .map(|wd| wd.take_new_received())
            .unwrap_or_default();
        let lan = self
            .localsend
            .as_ref()
            .map(|ls| ls.take_new_received())
            .unwrap_or_default();
        (web, lan)
    }

    /// 重新產生 Web Drop 6 位數配對碼
    pub fn regenerate_pairing_code(&mut self) -> Option<String> {
        self.webdrop.as_mut().map(|wd| wd.regenerate_pairing_code())
    }

    /// 推送本機檔案至手機 Web Drop 下載清單
    pub fn add_web_share_file(&self, path: &Path) -> Result<WebShareItem, String> {
        let wd = self
            .webdrop
            .as_ref()
            .ok_or_else(|| "請先啟動跨裝置快傳服務。".to_string())?;
        wd.add_share_file(path)
    }

    /// 推送文字或網址至手機 Web Drop 清單
    pub fn add_web_share_text(&self, text: &str) -> Result<WebShareItem, String> {
        let wd = self
            .webdrop
            .as_ref()
            .ok_or_else(|| "請先啟動跨裝置快傳服務。".to_string())?;
        wd.add_share_text(text)
    }

    /// 推送本機照片檔案至手機 Web Drop 清單（支援行動網頁內嵌縮圖預覽）
    pub fn add_web_share_photo_file(&self, path: &Path) -> Result<WebShareItem, String> {
        let wd = self
            .webdrop
            .as_ref()
            .ok_or_else(|| "請先啟動跨裝置快傳服務。".to_string())?;
        wd.add_share_photo_file(path)
    }

    /// 推送記憶體圖片位元組（例如剪貼簿截圖）至手機 Web Drop 清單，避免因暫存檔清除造成破圖 404
    pub fn add_web_share_image_bytes(&self, png_bytes: Vec<u8>, title: &str) -> Result<WebShareItem, String> {
        let wd = self
            .webdrop
            .as_ref()
            .ok_or_else(|| "請先啟動跨裝置快傳服務。".to_string())?;
        wd.add_share_image_bytes(png_bytes, title)
    }

    /// 移除指定 Web Drop 分享項目
    pub fn remove_web_share_item(&self, id: &str) {
        if let Some(ref wd) = self.webdrop {
            wd.remove_share_item(id);
        }
    }

    /// 同意或拒絕待確認的 LocalSend 傳入請求
    pub fn resolve_incoming_request(&self, request_id: &str, accept: bool) -> bool {
        self.localsend
            .as_ref()
            .map(|ls| ls.resolve_request(request_id, accept))
            .unwrap_or(false)
    }

    /// 透過 LocalSend 傳送檔案給指定線上裝置（依指紋尋找）
    pub fn send_files_to_peer(
        &self,
        peer_fingerprint: &str,
        file_paths: &[PathBuf],
    ) -> Result<String, String> {
        let ls = self
            .localsend
            .as_ref()
            .ok_or_else(|| "LocalSend 服務尚未啟動。".to_string())?;
        let peer = ls
            .peers()
            .into_iter()
            .find(|p| p.fingerprint == peer_fingerprint)
            .ok_or_else(|| "找不到指定的線上裝置，請確認對方仍在同一區網內。".to_string())?;
        ls.send_files_to_peer(&peer, file_paths)
    }

    /// 透過 LocalSend 傳送文字給指定線上裝置
    pub fn send_text_to_peer(&self, peer_fingerprint: &str, text: &str) -> Result<String, String> {
        let ls = self
            .localsend
            .as_ref()
            .ok_or_else(|| "LocalSend 服務尚未啟動。".to_string())?;
        let peer = ls
            .peers()
            .into_iter()
            .find(|p| p.fingerprint == peer_fingerprint)
            .ok_or_else(|| "找不到指定的線上裝置。".to_string())?;
        ls.send_text_to_peer(&peer, text)
    }

    /// 三合一分享：推送文字至 Web Drop（若指定 `peer_fingerprint` 則同步直傳 LocalSend）
    pub fn share_text(
        &self,
        text: &str,
        peer_fingerprint: Option<&str>,
    ) -> Result<String, String> {
        if text.trim().is_empty() {
            return Err("分享文字不可為空。".to_string());
        }
        let mut did_any = false;
        if let Some(ref wd) = self.webdrop {
            wd.add_share_text(text)?;
            did_any = true;
        }
        if let Some(fp) = peer_fingerprint {
            return self.send_text_to_peer(fp, text);
        }
        if did_any {
            Ok("已將文字加入手機掃碼快傳清單。".to_string())
        } else {
            Err("請先啟動跨裝置快傳服務。".to_string())
        }
    }

    /// 三合一分享：直接讀取系統剪貼簿文字並分享
    pub fn share_clipboard_text(&self, peer_fingerprint: Option<&str>) -> Result<String, String> {
        let text = read_clipboard_text()?;
        self.share_text(&text, peer_fingerprint)
    }

    /// 三合一分享：分享本機照片檔案（Web Drop 自動內嵌縮圖預覽；可選直傳 LocalSend）
    pub fn share_photo_file(
        &self,
        path: &Path,
        peer_fingerprint: Option<&str>,
    ) -> Result<String, String> {
        let mut did_any = false;
        if let Some(ref wd) = self.webdrop {
            wd.add_share_photo_file(path)?;
            did_any = true;
        }
        if let Some(fp) = peer_fingerprint {
            return self.send_files_to_peer(fp, &[path.to_path_buf()]);
        }
        if did_any {
            Ok("已將照片加入手機掃碼快傳清單（支援縮圖預覽）。".to_string())
        } else {
            Err("請先啟動跨裝置快傳服務。".to_string())
        }
    }

    /// 三合一分享：讀取系統剪貼簿圖片（轉為標準 PNG）並分享
    pub fn share_clipboard_image(&self, peer_fingerprint: Option<&str>) -> Result<String, String> {
        let png_bytes = read_clipboard_image_png()?;
        let mut did_any = false;
        if let Some(ref wd) = self.webdrop {
            wd.add_share_image_bytes(png_bytes.clone(), "剪貼簿截圖")?;
            did_any = true;
        }
        if let Some(fp) = peer_fingerprint {
            static CLIP_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = CLIP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let temp_png = std::env::temp_dir().join(format!(
                "veyntic_clip_{}_{}_{}.png",
                std::process::id(),
                ts,
                seq
            ));
            std::fs::write(&temp_png, &png_bytes)
                .map_err(|e| format!("建立暫存圖片失敗：{}", e))?;
            let res = self.send_files_to_peer(fp, &[temp_png.clone()]);
            let _ = std::fs::remove_file(&temp_png);
            return res;
        }
        if did_any {
            Ok("已將剪貼簿圖片加入手機掃碼快傳清單（支援縮圖預覽）。".to_string())
        } else {
            Err("請先啟動跨裝置快傳服務。".to_string())
        }
    }
}

impl Drop for TransferManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_device_name_includes_host_when_available() {
        let name = default_device_name();
        assert!(name.starts_with("Veyntic"));
        if let Ok(host) = std::env::var("COMPUTERNAME") {
            let trimmed = host.trim();
            if !trimmed.is_empty() {
                assert_eq!(name, format!("Veyntic ({})", trimmed));
            }
        }
    }

    #[test]
    fn localsend_updates_device_name_live() {
        let dir = std::env::temp_dir().join("veyntic_ls_rename_test");
        let ls = LocalSendService::start(0, String::new(), dir, false, false).unwrap();
        ls.set_device_name("工作用筆電".to_string());
        // 清空時應自動回復為系統電腦預設名稱
        ls.set_device_name("   ".to_string());
        ls.stop();
    }

    #[test]
    fn classifies_received_files_by_extension() {
        let base = PathBuf::from("C:\\Drop");
        assert_eq!(resolve_classified_dir(&base, "photo.HEIC", true), base.join("Images"));
        assert_eq!(resolve_classified_dir(&base, "report.pdf", true), base.join("Docs"));
        assert_eq!(resolve_classified_dir(&base, "pack.zip", true), base.join("Archives"));
        assert_eq!(resolve_classified_dir(&base, "clip.mp4", true), base.join("Media"));
        assert_eq!(resolve_classified_dir(&base, "data.bin", true), base);
        assert_eq!(resolve_classified_dir(&base, "photo.jpg", false), base);
    }
}
