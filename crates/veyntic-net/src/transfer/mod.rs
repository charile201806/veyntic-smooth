//! 跨裝置快傳統一模組（Web Drop 手機掃碼免裝 App 雙向互傳 + LocalSend v2 區網互傳）
//! 嚴守「按需啟停」原則：關閉時零背景執行緒、零開啟網路連接埠。

pub mod clipboard_media;
pub mod image_convert;
pub mod localsend;
pub mod qrcode;
pub mod webdrop;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub use clipboard_media::{
    dib_to_rgba, encode_rgba_to_png, read_clipboard_image_png, read_clipboard_text,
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
    detect_local_lan_ip, is_rfc1918_or_loopback, sanitize_relative_path, WebDropReceivedEvent,
    WebDropServer, WebShareItem, WebShareKind, DEFAULT_WEBDROP_PORT,
};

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
        }
    }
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
}

/// 跨裝置快傳統一管理器（整合 Web Drop 與 LocalSend v2，按需啟停）
pub struct TransferManager {
    config: TransferConfig,
    webdrop: Option<WebDropServer>,
    localsend: Option<Arc<LocalSendService>>,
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
        }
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
        let wd = WebDropServer::start_with_options(
            self.config.webdrop_port,
            self.config.device_name.clone(),
            self.config.receive_dir.clone(),
            Vec::new(),
        )?;
        wd.set_convert_heic_to_jpg(self.config.convert_heic_to_jpg);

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
        }
        if let Some(ref ls) = self.localsend {
            ls.set_device_name(config.device_name.clone());
            ls.set_receive_dir(config.receive_dir.clone());
            ls.set_auto_accept(config.localsend_auto_accept);
            ls.set_convert_heic_to_jpg(config.convert_heic_to_jpg);
        }
        self.config = config;
    }

    /// 取得最新狀態快照（供主面板與設定頁顯示）
    pub fn snapshot(&self) -> TransferSnapshot {
        let mut snap = TransferSnapshot {
            active: self.is_running(),
            receive_dir: self.config.receive_dir.clone(),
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
}
